//! La vraie fenêtre : messages de Windows, bord sans barre de titre, instance unique.
//! Tout le reste est dans `app`, qui ne connaît pas la fenêtre.

use crate::app::{App, Request};
use crate::cmd::Place;
use crate::disk;
use crate::gfx::{Gfx, Rect};
use crate::input::{Button, Hold};
use crate::settings::Settings;
use crate::shell;
use crate::ui::{Act, Cursor, union};
use crate::wake::{WM_WAKE, Waker};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::DataExchange::{AddClipboardFormatListener, COPYDATASTRUCT, GetClipboardOwner};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{IDropTarget, OleInitialize, RegisterDragDrop, RevokeDragDrop};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, Result, w};

/// Essais : hors de l'écran, sans bouton dans la barre des tâches ni prise du clavier, et
/// sans jamais parler à l'explorateur ouvert par l'utilisateur.
pub fn quiet() -> bool {
    cfg!(debug_assertions) && (std::env::var_os("EXPLORATEUR_ESSAI").is_some() || crate::integration::store().is_some_and(|name| name.contains("Essai")))
}

fn class() -> PCWSTR {
    if quiet() { w!("ExplorateurEssai") } else { w!("ExplorateurFenetre") }
}

/// Marque des messages envoyés par une autre instance.
const OPEN: usize = 0x4558_504C;
const TICK: usize = 1;
/// Taille de départ et taille minimale, en unités logiques.
const SIZE: (f32, f32) = (1240.0, 780.0);
const LEAST: (f32, f32) = (480.0, 340.0);

struct Clicks {
    button: Button,
    at: (i32, i32),
    when: Instant,
    count: u32,
}

pub struct Host {
    pub app: App,
    h: HWND,
    g: Option<Gfx>,
    clicks: Clicks,
    /// Windows préviendra quand la souris sortira.
    tracking: bool,
    /// La touche a servi : le caractère qui la suit est à ignorer.
    swallow: bool,
    /// La dernière image en appelle une autre : attendre le rafraîchissement de l'écran.
    moving: bool,
    title: String,
    /// Place et style avant le plein écran.
    before: Option<(WINDOWPLACEMENT, i32)>,
    /// Fermée pendant une copie : elle finit son travail sans se montrer.
    closing: bool,
    taskbar: Option<ITaskbarList3>,
    progress: Option<u64>,
    places_at: Instant,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    /// Un message est arrivé pendant que l'application travaillait.
    static MISSED: Cell<bool> = const { Cell::new(false) };
}

/// Passe la main à l'application, puis fait ce qu'elle a demandé.
/// `None` si elle est déjà occupée : Windows peut rappeler la fenêtre à tout moment.
pub fn event<T>(f: impl FnOnce(&mut Host) -> T) -> Option<T> {
    let (h, out, wanted) = HOST.with(|cell| {
        let Ok(mut host) = cell.try_borrow_mut() else {
            MISSED.set(true);
            return None;
        };
        let host = host.as_mut()?;
        let out = f(host);
        Some((host.h, out, host.settle()))
    })?;
    for r in wanted {
        obey(h, r);
    }
    Some(out)
}

fn pixels(r: Rect, s: f32) -> RECT {
    RECT {
        left: (r.x * s).floor() as i32,
        top: (r.y * s).floor() as i32,
        right: (r.right() * s).ceil() as i32,
        bottom: (r.bottom() * s).ceil() as i32,
    }
}

pub fn point(l: LPARAM) -> (i32, i32) {
    (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
}

pub fn held(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

impl Host {
    fn new(h: HWND, app: App) -> Host {
        Host {
            app,
            h,
            g: None,
            clicks: Clicks { button: Button::Right, at: (0, 0), when: Instant::now(), count: 0 },
            tracking: false,
            swallow: false,
            moving: false,
            title: String::new(),
            before: None,
            closing: false,
            taskbar: None,
            progress: None,
            places_at: Instant::now(),
        }
    }

    /// Après chaque événement : ce qui est à repeindre, la prochaine échéance, le titre.
    fn settle(&mut self) -> Vec<Request> {
        if MISSED.take() {
            self.app.woken();
            self.app.tick();
            self.app.redraw();
        }
        unsafe {
            // Réduite, elle ne dessine rien : redemander une image tournerait sans fin.
            if let Some(r) = self.app.ui.dirty().filter(|_| !IsIconic(self.h).as_bool()) {
                let _ = InvalidateRect(Some(self.h), Some(&pixels(r, self.app.scale)), false);
            }
            match self.app.next_tick() {
                Some(s) => {
                    SetTimer(Some(self.h), TICK, (s * 1000.0).ceil().clamp(10.0, 1e8) as u32, None);
                }
                None => {
                    let _ = KillTimer(Some(self.h), TICK);
                }
            }
            let title = self.app.title_of(&self.app.pane().place);
            if title != self.title {
                let _ = SetWindowTextW(self.h, &HSTRING::from(&title));
                self.title = title;
            }
        }
        self.show_progress();
        if self.closing && self.app.jobs.is_empty() {
            self.closing = false;
            let failed = self.app.toasts.iter().any(|t| t.bad);
            unsafe {
                if failed {
                    let _ = ShowWindow(self.h, SW_SHOW);
                } else {
                    let _ = PostMessageW(Some(self.h), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        std::mem::take(&mut self.app.requests)
    }

    /// Avancement des copies sur l'icône de la barre des tâches.
    fn show_progress(&mut self) {
        let jobs = &self.app.jobs;
        let ratio = (!jobs.is_empty()).then(|| (jobs.iter().map(|j| j.progress.ratio()).sum::<f32>() / jobs.len() as f32 * 100.0) as u64);
        if ratio == self.progress {
            return;
        }
        self.progress = ratio;
        unsafe {
            if self.taskbar.is_none() {
                self.taskbar = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok();
            }
            let Some(t) = &self.taskbar else { return };
            let _ = match ratio {
                Some(r) => t.SetProgressValue(self.h, r.max(1), 100),
                None => t.SetProgressState(self.h, TBPF_NOPROGRESS),
            };
        }
    }

    /// Reprend la taille réelle de la fenêtre.
    fn fit(&mut self) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.h, &mut r);
        }
        if r.right <= 0 || r.bottom <= 0 {
            return;
        }
        if let Some(g) = &mut self.g {
            g.resize(r.right as u32, r.bottom as u32);
        }
        self.app.size = (r.right as f32 / self.app.scale, r.bottom as f32 / self.app.scale);
        self.app.redraw();
    }

    fn paint(&mut self) {
        let (h, scale) = (self.h, self.app.scale);
        let mut r = RECT::default();
        unsafe {
            let _ = GetUpdateRect(h, Some(&mut r), false);
            let _ = ValidateRect(Some(h), None);
            if IsIconic(h).as_bool() {
                return;
            }
            if std::mem::take(&mut self.moving) {
                let _ = DwmFlush();
            }
        }
        let asked = Rect::new(r.left as f32 / scale, r.top as f32 / scale, (r.right - r.left) as f32 / scale, (r.bottom - r.top) as f32 / scale);
        let all = Rect::new(0.0, 0.0, self.app.size.0, self.app.size.1);
        let mut clip = union(asked, self.app.ui.dirty().unwrap_or_default());
        if self.g.is_none() {
            let (w, hh) = ((all.w * scale).round() as u32, (all.h * scale).round() as u32);
            match Gfx::for_window(h, w, hh, scale) {
                Ok(g) => {
                    self.g = Some(g);
                    self.app.lost_graphics();
                    clip = all;
                }
                Err(e) => return crate::log(&format!("dessin impossible : {e}")),
            }
        }
        // Des pixels entiers : une bande à moitié repeinte laisserait une trace.
        let p = pixels(clip, scale);
        let whole = Rect::new(p.left as f32 / scale, p.top as f32 / scale, (p.right - p.left) as f32 / scale, (p.bottom - p.top) as f32 / scale);
        let clip = whole.clip(&all);
        if clip.w <= 0.0 || clip.h <= 0.0 {
            return;
        }
        let Some(g) = &mut self.g else { return };
        if self.app.paint(g, clip) {
            self.moving = self.app.ui.dirty().is_some();
        } else {
            self.g = None;
            self.app.redraw();
        }
    }

    fn mods(&mut self) {
        self.app.mods = crate::field::Mods { ctrl: held(VK_CONTROL), shift: held(VK_SHIFT), alt: held(VK_MENU) };
    }

    fn dip(&self, x: i32, y: i32) -> (f32, f32) {
        (x as f32 / self.app.scale, y as f32 / self.app.scale)
    }

    /// Point de l'écran, en unités de la fenêtre.
    pub fn from_screen(&self, x: i32, y: i32) -> (f32, f32) {
        let mut p = POINT { x, y };
        unsafe {
            let _ = ScreenToClient(self.h, &mut p);
        }
        self.dip(p.x, p.y)
    }

    fn mouse_move(&mut self, x: f32, y: f32, outside: TRACKMOUSEEVENT_FLAGS) {
        self.mods();
        if !std::mem::replace(&mut self.tracking, true) {
            let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | outside, hwndTrack: self.h, dwHoverTime: 0 };
            unsafe {
                let _ = TrackMouseEvent(&mut t);
            }
        }
        // Le bouton a pu être relâché ailleurs, sans que la fenêtre le sache.
        if !held(VK_LBUTTON) {
            self.let_go();
        }
        if let Some(g) = &mut self.g {
            self.app.mouse_move(g, x, y);
        }
    }

    fn let_go(&mut self) {
        if self.app.hold != Hold::None || self.app.ui.pressed.is_some() {
            self.app.hold = Hold::None;
            self.app.ui.pressed = None;
            self.app.redraw();
        }
    }

    fn mouse_down(&mut self, button: Button, px: (i32, i32)) {
        self.mods();
        let near = |a: i32, b: i32, m| unsafe { (a - b).abs() <= GetSystemMetrics(m) };
        let c = &self.clicks;
        let again = c.button == button
            && c.when.elapsed().as_millis() < unsafe { GetDoubleClickTime() } as u128
            && near(c.at.0, px.0, SM_CXDOUBLECLK)
            && near(c.at.1, px.1, SM_CYDOUBLECLK);
        self.clicks = Clicks { button, at: px, when: Instant::now(), count: if again { c.count + 1 } else { 1 } };
        let (x, y) = self.dip(px.0, px.1);
        if let Some(g) = &mut self.g {
            self.app.mouse_down(g, button, x, y, self.clicks.count);
        }
    }

    /// Note la place de la fenêtre et enregistre les réglages.
    fn save(&mut self) {
        let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let known = match &self.before {
            Some(b) => {
                p = b.0;
                true
            }
            None => unsafe { GetWindowPlacement(self.h, &mut p).is_ok() },
        };
        if known {
            let r = p.rcNormalPosition;
            self.app.s.window = Some([r.left, r.top, r.right - r.left, r.bottom - r.top]);
            self.app.s.maximized = p.showCmd == SW_SHOWMAXIMIZED.0 as u32 || p.flags.contains(WPF_RESTORETOMAXIMIZED);
        }
        self.app.save();
    }
}

/// Entre en plein écran ou en sort.
unsafe fn full_screen(h: HWND) {
    unsafe {
        if let Some((place, style)) = event(|host| host.before.take()).flatten() {
            event(|host| host.app.full_screen = false);
            SetWindowLongW(h, GWL_STYLE, style);
            let _ = SetWindowPlacement(h, &place);
            let _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
            return;
        }
        let mut place = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetWindowPlacement(h, &mut place).is_err() || !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() {
            return;
        }
        let style = GetWindowLongW(h, GWL_STYLE);
        event(|host| {
            host.before = Some((place, style));
            host.app.full_screen = true;
        });
        SetWindowLongW(h, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW.0 as i32));
        let r = m.rcMonitor;
        let _ = SetWindowPos(h, Some(HWND_TOP), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
    }
}

/// Barre des tâches, menus et bord assortis au thème.
pub fn apply_theme(h: HWND, dark: bool) {
    let on = BOOL::from(dark);
    unsafe {
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const on).cast(), size_of::<BOOL>() as u32);
    }
}

pub fn cloak(h: HWND, on: bool) {
    let on = BOOL::from(on);
    unsafe {
        let _ = DwmSetWindowAttribute(h, DWMWA_CLOAK, (&raw const on).cast(), size_of::<BOOL>() as u32);
    }
}

/// Exécute une demande de l'application, sans la tenir empruntée : la plupart de ces
/// appels font revenir des messages à la fenêtre.
fn obey(h: HWND, r: Request) {
    unsafe {
        match r {
            Request::Minimize => {
                let _ = ShowWindow(h, SW_MINIMIZE);
            }
            Request::Maximize if event(|host| host.before.is_some()) == Some(true) => full_screen(h),
            Request::Maximize => {
                let _ = ShowWindow(h, if IsZoomed(h).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
            }
            Request::Close => {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            Request::FullScreen => full_screen(h),
            Request::Theme => {
                event(|host| apply_theme(host.h, host.app.ui.t.dark));
            }
            Request::DragFiles(files) => {
                let _ = ReleaseCapture();
                shell::drag_out(h, &files);
            }
            Request::NewWindow(dir) => {
                let mut c = std::process::Command::new(std::env::current_exe().unwrap_or_default());
                c.arg("--fenetre").args(dir);
                if let Err(e) = c.spawn() {
                    crate::log(&format!("nouvelle fenêtre : {e}"));
                }
            }
            Request::NativeMenu(paths, background) => {
                let (mut p, mut r) = (POINT::default(), RECT::default());
                let _ = GetCursorPos(&mut p);
                let _ = GetWindowRect(h, &mut r);
                if !PtInRect(&r, p).as_bool() {
                    // Demandé au clavier : près de l'élément choisi.
                    let (x, y) = event(|host| {
                        let (x, y) = host.app.menu_corner();
                        (x * host.app.scale, y * host.app.scale)
                    })
                    .unwrap_or_default();
                    p = POINT { x: x as i32, y: y as i32 };
                    let _ = ClientToScreen(h, &mut p);
                }
                if let Err(e) = shell::native_menu(p.x, p.y, &paths, background) {
                    crate::log(&format!("menu de Windows : {e}"));
                }
            }
        }
    }
}

// ---------------------------------------------------------------- messages

/// Épaisseur du bord que Windows ajoute hors de l'écran quand la fenêtre est agrandie.
fn frame_width(h: HWND) -> i32 {
    unsafe {
        let dpi = GetDpiForWindow(h);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// Une barre des tâches qui se masque a besoin d'un pixel libre pour revenir.
fn leave_room_for_taskbar(h: HWND, r: &mut RECT) {
    unsafe {
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() {
            return;
        }
        for edge in [ABE_LEFT, ABE_TOP, ABE_RIGHT, ABE_BOTTOM] {
            let mut bar = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, uEdge: edge, rc: m.rcMonitor, ..Default::default() };
            if SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut bar) != 0 {
                match edge {
                    ABE_LEFT => r.left += 2,
                    ABE_TOP => r.top += 2,
                    ABE_RIGHT => r.right -= 2,
                    _ => r.bottom -= 2,
                }
            }
        }
    }
}

/// Garde les bords de Windows (ombre, redimensionnement) mais retire la barre de titre.
unsafe fn client_area(h: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        // Premier rectangle dans les deux formes de ce message.
        let r = &mut *(lp.0 as *mut RECT);
        let top = r.top;
        let out = DefWindowProcW(h, WM_NCCALCSIZE, wp, lp);
        if out.0 != 0 {
            return out;
        }
        r.top = top;
        let bordered = GetWindowLongW(h, GWL_STYLE) & WS_THICKFRAME.0 as i32 != 0;
        if IsZoomed(h).as_bool() && bordered {
            r.top += frame_width(h);
            leave_room_for_taskbar(h, r);
        }
        LRESULT(0)
    }
}

/// Ce que la souris a sous elle : bord, barre de titre, bouton d'agrandissement ou contenu.
unsafe fn hit_test(h: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let hit = unsafe { DefWindowProcW(h, WM_NCHITTEST, wp, lp) };
    if hit.0 != HTCLIENT as isize {
        return hit;
    }
    let code = HOST.with(|cell| {
        let host = cell.try_borrow().ok()?;
        let host = host.as_ref()?;
        let (x, y) = point(lp);
        let (x, y) = host.from_screen(x, y);
        let app = &host.app;
        if !app.maximized && !app.full_screen && y < 5.0 {
            return Some(if x < 12.0 {
                HTTOPLEFT
            } else if x > app.size.0 - 12.0 {
                HTTOPRIGHT
            } else {
                HTTOP
            });
        }
        // Ce code fait apparaître les dispositions d'ancrage de Windows 11.
        if app.ui.at(x, y).is_some_and(|(_, z)| z.act == Act::Maximize) {
            return Some(HTMAXBUTTON);
        }
        app.is_caption(x, y).then_some(HTCAPTION)
    });
    LRESULT(code.unwrap_or(HTCLIENT) as isize)
}

fn mouse_button(m: u32, wp: WPARAM) -> Option<Button> {
    Some(match m {
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_NCLBUTTONDOWN | WM_NCLBUTTONUP | WM_NCLBUTTONDBLCLK => Button::Left,
        WM_RBUTTONDOWN => Button::Right,
        WM_MBUTTONDOWN => Button::Middle,
        WM_XBUTTONDOWN if wp.0 >> 16 & 1 != 0 => Button::Back,
        WM_XBUTTONDOWN => Button::Forward,
        _ => return None,
    })
}

/// Fichier ou dossier demandé par une autre instance.
unsafe fn received(lp: LPARAM) -> Option<Option<PathBuf>> {
    unsafe {
        let c = (lp.0 as *const COPYDATASTRUCT).as_ref().filter(|c| c.dwData == OPEN)?;
        if c.cbData < 2 || c.lpData.is_null() {
            return Some(None);
        }
        let bytes = std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize);
        let wide: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_ne_bytes([b[0], b[1]])).collect();
        Some(Some(disk::from_wide(&wide)))
    }
}

/// Traite un message. `None` : laisser faire Windows.
unsafe fn handle(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    const DONE: Option<LRESULT> = Some(LRESULT(0));
    unsafe {
        match m {
            WM_NCCALCSIZE => Some(client_area(h, wp, lp)),
            WM_NCHITTEST => Some(hit_test(h, wp, lp)),
            // Sans barre de titre, il n'y a rien à redessiner autour.
            WM_NCACTIVATE => Some(DefWindowProcW(h, m, wp, LPARAM(-1))),
            WM_ERASEBKGND => Some(LRESULT(1)),
            WM_PAINT => event(|host| host.paint()).and(DONE),
            WM_WAKE => {
                event(|host| host.app.woken());
                DONE
            }
            WM_TIMER if wp.0 == TICK => {
                event(|host| host.app.tick());
                DONE
            }

            WM_MOUSEMOVE => {
                let (x, y) = point(lp);
                event(|host| {
                    let (x, y) = host.dip(x, y);
                    host.mouse_move(x, y, TRACKMOUSEEVENT_FLAGS(0));
                });
                DONE
            }
            WM_NCMOUSEMOVE if wp.0 == HTMAXBUTTON as usize => {
                let (x, y) = point(lp);
                event(|host| {
                    let (x, y) = host.from_screen(x, y);
                    host.mouse_move(x, y, TME_NONCLIENT);
                });
                DONE
            }
            WM_MOUSELEAVE | WM_NCMOUSELEAVE => {
                event(|host| {
                    host.tracking = false;
                    if host.app.hold == Hold::None {
                        host.app.mouse_leave();
                    }
                });
                DONE
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                let button = mouse_button(m, wp)?;
                if button == Button::Left {
                    SetCapture(h);
                }
                event(|host| host.mouse_down(button, point(lp)));
                Some(LRESULT((m == WM_XBUTTONDOWN) as isize))
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wp.0 == HTMAXBUTTON as usize => {
                let mut p = POINT { x: point(lp).0, y: point(lp).1 };
                let _ = ScreenToClient(h, &mut p);
                event(|host| host.mouse_down(Button::Left, (p.x, p.y)));
                DONE
            }
            WM_LBUTTONUP | WM_NCLBUTTONUP => {
                if m == WM_NCLBUTTONUP && wp.0 != HTMAXBUTTON as usize {
                    return None;
                }
                let (x, y) = point(lp);
                event(|host| {
                    host.mods();
                    let (x, y) = if m == WM_LBUTTONUP { host.dip(x, y) } else { host.from_screen(x, y) };
                    host.app.mouse_up(Button::Left, x, y);
                });
                if m == WM_LBUTTONUP {
                    let _ = ReleaseCapture();
                }
                DONE
            }
            WM_CAPTURECHANGED => {
                event(Host::let_go);
                DONE
            }
            WM_MOUSEWHEEL => {
                let mut lines = 3u32;
                let _ = SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, Some((&raw mut lines).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
                let notches = (wp.0 >> 16) as i16 as f32 / WHEEL_DELTA as f32;
                let (x, y) = point(lp);
                event(|host| {
                    host.mods();
                    let (x, y) = host.from_screen(x, y);
                    // Avec Ctrl, la molette change la taille : un cran reste un cran.
                    let pace = if host.app.mods.ctrl { 1.0 } else { lines.clamp(1, 12) as f32 / 3.0 };
                    host.app.wheel(notches * pace, x, y);
                });
                DONE
            }
            WM_SETCURSOR if lp.0 as u16 as u32 == HTCLIENT => {
                let shape = HOST.with(|c| c.try_borrow().ok()?.as_ref().map(|host| host.app.ui.cursor()))?;
                let id = match shape {
                    Cursor::Arrow => IDC_ARROW,
                    Cursor::Hand => IDC_HAND,
                    Cursor::Text => IDC_IBEAM,
                    Cursor::Width => IDC_SIZEWE,
                };
                SetCursor(LoadCursorW(None, id).ok());
                Some(LRESULT(1))
            }
            WM_NCRBUTTONUP if wp.0 == HTCAPTION as usize => {
                system_menu(h, point(lp));
                DONE
            }

            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let used = event(|host| {
                    host.mods();
                    host.swallow = host.app.key(wp.0 as u16);
                    host.swallow
                });
                (used == Some(true)).then_some(LRESULT(0))
            }
            WM_CHAR => {
                event(|host| {
                    if !host.swallow {
                        host.mods();
                        host.app.char(wp.0 as u16);
                    }
                });
                DONE
            }
            // Alt+lettre ne sert à rien de plus, et ferait sonner Windows.
            WM_SYSCHAR if wp.0 != ' ' as usize => DONE,
            WM_SYSCOMMAND if wp.0 & 0xFFF0 == SC_KEYMENU as usize && lp.0 == 0 => DONE,

            WM_SIZE => {
                if wp.0 == SIZE_MINIMIZED as usize {
                    event(|host| {
                        host.app.images.trim(0);
                        if let Some(g) = &mut host.g {
                            g.forget_text();
                        }
                    });
                    // Réduite, elle rend sa mémoire à Windows.
                    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
                    return DONE;
                }
                event(|host| {
                    host.app.maximized = wp.0 == SIZE_MAXIMIZED as usize;
                    host.fit();
                });
                // Repeindre sans attendre, pour suivre la souris.
                let _ = UpdateWindow(h);
                DONE
            }
            WM_GETMINMAXINFO => {
                let s = GetDpiForWindow(h).max(96) as f32 / 96.0;
                let info = &mut *(lp.0 as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT { x: (LEAST.0 * s) as i32, y: (LEAST.1 * s) as i32 };
                DONE
            }
            WM_DPICHANGED => {
                let r = *(lp.0 as *const RECT);
                event(|host| {
                    host.app.scale = (wp.0 & 0xFFFF) as f32 / 96.0;
                    if let Some(g) = &mut host.g {
                        g.set_scale(host.app.scale);
                    }
                    host.fit();
                });
                let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                DONE
            }
            WM_ACTIVATE => {
                let on = wp.0 & 0xFFFF != 0;
                event(|host| {
                    host.app.active_window = on;
                    host.app.mods = Default::default();
                    if !on {
                        host.app.close_menus();
                    } else {
                        host.app.catch_up();
                        // La place libre a pu changer pendant ce temps.
                        if host.places_at.elapsed().as_secs() >= 5 {
                            host.places_at = Instant::now();
                            host.app.refresh_places();
                        }
                    }
                    host.app.redraw();
                });
                None
            }
            WM_SETTINGCHANGE => {
                let what = PCWSTR(lp.0 as *const u16);
                let colors = !what.is_null() && what.to_string().is_ok_and(|s| s == "ImmersiveColorSet");
                if colors || wp.0 == SPI_SETDESKWALLPAPER.0 as usize {
                    event(|host| host.app.restyle());
                }
                None
            }
            // Clé USB branchée, disque retiré.
            WM_DEVICECHANGE => {
                event(|host| host.app.refresh_places());
                None
            }
            WM_CLIPBOARDUPDATE => {
                let ours = GetClipboardOwner().is_ok_and(|o| o == h);
                if !ours {
                    event(|host| {
                        if !host.app.cut.is_empty() {
                            host.app.cut.clear();
                            host.app.redraw();
                        }
                    });
                }
                DONE
            }
            WM_COPYDATA => {
                let path = received(lp)?;
                event(|host| {
                    host.closing = false;
                    host.app.open_from_outside(path)
                });
                let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
                let _ = SetForegroundWindow(h);
                Some(LRESULT(1))
            }

            WM_CLOSE => {
                let busy = event(|host| {
                    host.save();
                    host.closing = !host.app.jobs.is_empty();
                    host.closing
                })?;
                if busy {
                    let _ = ShowWindow(h, SW_HIDE);
                } else {
                    let _ = DestroyWindow(h);
                }
                DONE
            }
            WM_ENDSESSION if wp.0 != 0 => {
                event(Host::save);
                DONE
            }
            WM_DESTROY => {
                let _ = RevokeDragDrop(h);
                PostQuitMessage(0);
                DONE
            }
            _ => None,
        }
    }
}

/// Menu de la fenêtre (déplacer, réduire, fermer), au clic droit sur le haut.
unsafe fn system_menu(h: HWND, at: (i32, i32)) {
    unsafe {
        let menu = GetSystemMenu(h, false);
        let zoomed = IsZoomed(h).as_bool();
        let allow = |id: u32, yes: bool| {
            let _ = EnableMenuItem(menu, id, MF_BYCOMMAND | if yes { MF_ENABLED } else { MF_GRAYED });
        };
        allow(SC_RESTORE, zoomed);
        allow(SC_MAXIMIZE, !zoomed);
        allow(SC_MOVE, !zoomed);
        allow(SC_SIZE, !zoomed);
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.0, at.1, None, h, None).0;
        if id != 0 {
            let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(id as usize), LPARAM(0));
        }
    }
}

unsafe extern "system" fn procedure(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Une erreur dans une action ne doit pas emporter la fenêtre : elle est notée, on continue.
    let done = std::panic::catch_unwind(|| unsafe { handle(h, m, wp, lp) });
    match done {
        Ok(Some(r)) => r,
        Ok(None) => unsafe { DefWindowProcW(h, m, wp, lp) },
        Err(_) => {
            event(|host| {
                host.app.over = None;
                host.app.menus.clear();
            });
            LRESULT(0)
        }
    }
}

// ---------------------------------------------------------------- instance unique

/// Un seul démarrage à la fois : dix dossiers ouverts d'un coup donnent dix onglets, pas dix fenêtres.
pub struct Turn(HANDLE);

impl Turn {
    pub fn take() -> Turn {
        unsafe {
            let m = CreateMutexW(None, false, w!("ExplorateurDemarrage")).unwrap_or_default();
            WaitForSingleObject(m, 4000);
            Turn(m)
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

/// Fenêtre déjà ouverte sur le bureau virtuel actuel.
fn other_window() -> Option<HWND> {
    let mut last = None;
    loop {
        unsafe {
            let h = FindWindowExW(None, last, class(), None).ok()?;
            let mut hidden = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut hidden).cast(), 4);
            // Les fenêtres des autres bureaux virtuels sont masquées par Windows.
            if hidden & DWM_CLOAKED_SHELL == 0 {
                return Some(h);
            }
            last = Some(h);
        }
    }
}

/// Confie le chemin à la fenêtre déjà ouverte. `false` s'il n'y en a pas, ou si elle ne répond plus.
pub fn hand_over(path: Option<&Path>) -> bool {
    let Some(h) = other_window() else { return false };
    let wide: Vec<u16> = path.map(|p| p.as_os_str().encode_wide().collect()).unwrap_or_default();
    let data = COPYDATASTRUCT { dwData: OPEN, cbData: (wide.len() * 2) as u32, lpData: wide.as_ptr() as *mut c_void };
    let mut answer = 0;
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), LPARAM(&raw const data as isize), SMTO_ABORTIFHUNG, 3000, Some(&mut answer));
    }
    answer == 1
}

/// Ferme toutes les fenêtres d'Explorateur et attend qu'elles aient fini, au plus `limit`.
/// Une copie en cours se termine d'abord : la fenêtre se cache et finit son travail.
pub fn close_all(limit: Duration) -> bool {
    let end = Instant::now() + limit;
    let find = |after| unsafe { FindWindowExW(None, after, class(), None).ok() };
    let mut last = None;
    while let Some(h) = find(last) {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        last = Some(h);
    }
    while find(None).is_some() {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

// ---------------------------------------------------------------- démarrage

/// Place de départ : centrée sur l'écran où se trouve la souris.
fn first_place() -> [i32; 4] {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let screen = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(screen, &mut m);
        let (mut dpi, mut other) = (96, 96);
        let _ = GetDpiForMonitor(screen, MDT_EFFECTIVE_DPI, &mut dpi, &mut other);
        let (s, r) = (dpi as f32 / 96.0, m.rcWork);
        let (rw, rh) = (r.right - r.left, r.bottom - r.top);
        let w = ((SIZE.0 * s) as i32).min(rw * 92 / 100);
        let h = ((SIZE.1 * s) as i32).min(rh * 92 / 100);
        [r.left + (rw - w) / 2, r.top + (rh - h) / 2, w, h]
    }
}

pub fn icon(px: i32) -> HICON {
    unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        // 1 : l'icône rangée dans le programme par `build.rs`.
        LoadImageW(Some(module.into()), PCWSTR(1 as *const u16), IMAGE_ICON, px, px, LR_DEFAULTCOLOR).map_or(HICON::default(), |i| HICON(i.0))
    }
}

/// Ouvre la fenêtre et la fait vivre jusqu'à sa fermeture.
/// `extra` : fenêtre supplémentaire, décalée, qui ne reprend pas les onglets.
pub fn run(start: Option<Place>, select: Option<PathBuf>, extra: bool, turn: Turn) -> Result<()> {
    // Préparer le moteur de dessin prend 50 ms : le faire pendant que le reste démarre.
    let (ready, wait) = channel::<()>();
    std::thread::spawn(move || {
        crate::images::start_com();
        let _engine = Gfx::offscreen(8, 8, 1.0);
        let _ = wait.recv();
    });
    unsafe {
        OleInitialize(None)?;
        shell::dark_menus();
        let s = Settings::load();
        let module = GetModuleHandleW(None)?;
        let look = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: module.into(),
            hIcon: icon(GetSystemMetrics(SM_CXICON)),
            hIconSm: icon(GetSystemMetrics(SM_CXSMICON)),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class(),
            ..Default::default()
        };
        if RegisterClassExW(&look) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let known = s.window.filter(|w| w[2] >= 300 && w[3] >= 200);
        let mut at = known.unwrap_or_else(first_place);
        if extra {
            at[0] += 36;
            at[1] += 36;
        }
        let quiet = quiet();
        if quiet {
            (at[0], at[1]) = (-9000, -9000);
        }
        let look = if quiet { WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE } else { WINDOW_EX_STYLE(0) };
        let h = CreateWindowExW(look, class(), w!("Explorateur"), WS_OVERLAPPEDWINDOW, at[0], at[1], at[2], at[3], None, None, Some(module.into()), None)?;
        // Dès maintenant, les autres démarrages trouvent cette fenêtre.
        drop(turn);

        let mut animated = BOOL::from(true);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut animated).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let maximized = s.maximized;
        let wake = Waker::default();
        let mut app = App::new(s, start.or(extra.then_some(Place::Home)), wake.clone(), !animated.as_bool());
        app.window = h;
        app.scale = GetDpiForWindow(h).max(96) as f32 / 96.0;
        if let Some(file) = select {
            app.show_file(&file);
        }
        apply_theme(h, app.ui.t.dark);
        let mut host = Host::new(h, app);
        host.fit();
        HOST.set(Some(host));
        wake.attach(h);

        // Masquée jusqu'à la première image complète : jamais de rectangle blanc.
        cloak(h, true);
        let show = if maximized && !extra { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL };
        let place = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: show.0 as u32,
            rcNormalPosition: RECT { left: at[0], top: at[1], right: at[0] + at[2], bottom: at[1] + at[3] },
            ..Default::default()
        };
        // Windows ramène ici une fenêtre dont l'écran a été débranché.
        if quiet {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        } else if known.is_none() || SetWindowPlacement(h, &place).is_err() {
            let _ = ShowWindow(h, show);
        }
        let _ = UpdateWindow(h);
        cloak(h, false);
        drop(ready);
        if !quiet {
            let _ = SetForegroundWindow(h);
        }

        let target: IDropTarget = crate::drops::Target::new(h).into();
        if let Err(e) = RegisterDragDrop(h, &target) {
            crate::log(&format!("glisser-déposer indisponible : {e}"));
        }
        let _ = AddClipboardFormatListener(h);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // Libère les objets de Windows avant la fin du fil.
        HOST.set(None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE};
    use windows::Win32::System::SystemServices::{MK_CONTROL, MK_LBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS};

    /// Attend la fin des copies en cours.
    fn finish() {
        let end = Instant::now() + Duration::from_secs(15);
        while event(|host| {
            host.app.woken();
            host.app.tick();
            !host.app.jobs.is_empty() || host.app.pane().loading.is_some()
        }) == Some(true)
        {
            assert!(Instant::now() < end, "copie trop longue");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Glisse un fichier sur l'élément `at` (ou sur le vide), touches enfoncées comprises.
    unsafe fn drag(target: &IDropTarget, file: &Path, on: Option<usize>, keys: MODIFIERKEYS_FLAGS, allowed: DROPEFFECT) -> (DROPEFFECT, DROPEFFECT) {
        unsafe {
            // Les zones sensibles sont déclarées en dessinant.
            let mut g = Gfx::offscreen(1240, 780, 1.0).unwrap();
            let at = event(|host| {
                let all = Rect::new(0.0, 0.0, host.app.size.0, host.app.size.1);
                host.app.paint(&mut g, all);
                let body = host.app.body(0, 0);
                let r = on.map_or(Rect::new(body.w * 0.5, body.h - 60.0, 2.0, 2.0), |i| host.app.pane().layout.rect(i));
                (body.x + r.x + 30.0f32.min(r.w / 2.0), body.y + r.cy())
            })
            .unwrap();
            let mut p = POINT { x: at.0 as i32, y: at.1 as i32 };
            let _ = ClientToScreen(event(|host| host.h).unwrap(), &mut p);
            let at = POINTL { x: p.x, y: p.y };
            let data = shell::data_object(&[file.to_path_buf()]).unwrap();
            let mut effect = allowed;
            target.DragEnter(&data, keys, at, &mut effect).unwrap();
            effect = allowed;
            target.DragOver(keys, at, &mut effect).unwrap();
            let shown = effect;
            effect = allowed;
            target.Drop(&data, keys, at, &mut effect).unwrap();
            finish();
            (shown, effect)
        }
    }

    #[test]
    fn files_dropped_on_the_window() {
        let base = std::env::temp_dir().join(format!("explorateur-depot-{}", std::process::id()));
        let (here, inside, outside) = (base.join("ici"), base.join(r"ici\cible"), base.join("ailleurs"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let write = |p: &Path| std::fs::write(p, "x").unwrap();
        write(&here.join("a.txt"));
        write(&outside.join("b.txt"));
        write(&outside.join("c.txt"));
        unsafe {
            std::env::set_var("EXPLORATEUR_DONNEES", base.join("donnees"));
            OleInitialize(None).unwrap();
            // Jamais montrée.
            let h = CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!("essai"), WS_POPUP, -9000, -9000, 1240, 780, None, None, None, None).unwrap();
            let app = App::new(Settings::default(), Some(Place::Dir(here.clone())), Waker::default(), true);
            HOST.set(Some(Host::new(h, app)));
            event(|host| host.fit());
            finish();
            let target: IDropTarget = crate::drops::Target::new(h).into();
            let any = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);

            // Ctrl : copie dans le dossier visé (le premier de la liste).
            assert_eq!(drag(&target, &here.join("a.txt"), Some(0), MK_LBUTTON | MK_CONTROL, any), (DROPEFFECT_COPY, DROPEFFECT_COPY));
            assert!(here.join("a.txt").is_file() && inside.join("a.txt").is_file());

            // Même disque : déplacement, et le logiciel d'origine n'a rien à effacer.
            assert_eq!(drag(&target, &outside.join("b.txt"), Some(0), MK_LBUTTON, any), (DROPEFFECT_MOVE, DROPEFFECT_NONE));
            assert!(!outside.join("b.txt").exists() && inside.join("b.txt").is_file());

            // Dans le vide : le dossier affiché. Un logiciel qui n'autorise que la copie est respecté.
            assert_eq!(drag(&target, &outside.join("c.txt"), None, MK_LBUTTON | MK_SHIFT, DROPEFFECT_COPY), (DROPEFFECT_COPY, DROPEFFECT_COPY));
            assert!(outside.join("c.txt").is_file() && here.join("c.txt").is_file());

            // Déjà là, ou dans lui-même : rien.
            assert_eq!(drag(&target, &here.join("a.txt"), None, MK_LBUTTON, any).0, DROPEFFECT_NONE);
            assert_eq!(drag(&target, &inside, Some(0), MK_LBUTTON, any).0, DROPEFFECT_NONE);

            HOST.set(None);
            let _ = DestroyWindow(h);
        }
        std::fs::remove_dir_all(&base).unwrap();
    }
}
