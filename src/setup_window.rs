//! Fenêtre de l'installation : taille fixe, sans barre de titre.

use crate::gfx::Gfx;
use crate::integration::Spot;
use crate::setup::{Ask, SIZE, Setup};
use crate::ui::Cursor;
use crate::wake::{WM_WAKE, Waker};
use crate::window::{apply_theme, cloak, held, icon, point};
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Result, w};

struct Host {
    setup: Setup,
    g: Option<Gfx>,
    scale: f32,
    tracking: bool,
}

thread_local!(static HOST: RefCell<Option<Host>> = const { RefCell::new(None) });

/// Passe un événement à la page, repeint si besoin, puis fait ce qu'elle a demandé.
fn event<T>(h: HWND, f: impl FnOnce(&mut Host) -> T) -> Option<T> {
    let (out, asks, dark) = HOST.with(|cell| {
        let mut host = cell.try_borrow_mut().ok()?;
        let host = host.as_mut()?;
        let out = f(host);
        if host.setup.ui.dirty().is_some() {
            unsafe {
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
        Some((out, std::mem::take(&mut host.setup.asks), host.setup.ui.t.dark))
    })?;
    for ask in asks {
        unsafe {
            match ask {
                Ask::Close => {
                    let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                Ask::Minimize => {
                    let _ = ShowWindow(h, SW_MINIMIZE);
                }
                Ask::Launch => open(h, &Spot::here().exe(), None),
                Ask::Try => open(h, &std::env::current_exe().unwrap_or_default(), Some("--sans-installer")),
                Ask::Theme => apply_theme(h, dark),
            }
        }
    }
    Some(out)
}

/// Ouvre l'explorateur, puis ferme cette fenêtre.
fn open(h: HWND, exe: &std::path::Path, arg: Option<&str>) {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if let Err(e) = std::process::Command::new(exe).args(arg).spawn() {
            crate::log(&format!("ouverture : {e}"));
        }
        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

impl Host {
    fn paint(&mut self, h: HWND) {
        unsafe {
            let _ = ValidateRect(Some(h), None);
            if IsIconic(h).as_bool() {
                return;
            }
        }
        if self.g.is_none() {
            let px = |v: f32| (v * self.scale).round() as u32;
            match Gfx::for_window(h, px(SIZE.0), px(SIZE.1), self.scale) {
                Ok(g) => self.g = Some(g),
                Err(e) => return crate::log(&format!("dessin impossible : {e}")),
            }
        }
        if self.g.as_mut().is_some_and(|g| !self.setup.paint(g)) {
            self.g = None;
            self.setup.redraw();
        }
        if self.setup.ui.dirty().is_some() {
            // Une animation est en cours : attendre le rafraîchissement de l'écran.
            unsafe {
                let _ = DwmFlush();
            }
        }
    }

    fn at(&self, l: LPARAM) -> (f32, f32) {
        let (x, y) = point(l);
        (x as f32 / self.scale, y as f32 / self.scale)
    }
}

/// Essais : hors de l'écran, sans bouton dans la barre des tâches ni prise du clavier.
fn quiet() -> bool {
    cfg!(debug_assertions) && std::env::var_os("EXPLORATEUR_ESSAI").is_some()
}

fn place(h: HWND, scale: f32) {
    unsafe {
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m);
        let (r, w, hh) = (m.rcWork, (SIZE.0 * scale).round() as i32, (SIZE.1 * scale).round() as i32);
        let (x, y) = if quiet() { (-9000, -9000) } else { (r.left + (r.right - r.left - w) / 2, r.top + (r.bottom - r.top - hh) / 2) };
        let _ = SetWindowPos(h, None, x, y, w, hh, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

unsafe extern "system" fn procedure(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    const DONE: LRESULT = LRESULT(0);
    unsafe {
        match m {
            // Toute la fenêtre est à nous : ni barre de titre, ni bord.
            WM_NCCALCSIZE if wp.0 != 0 => DONE,
            WM_NCACTIVATE => DefWindowProcW(h, m, wp, LPARAM(-1)),
            WM_NCHITTEST => {
                let (x, y) = point(lp);
                let mut p = POINT { x, y };
                let _ = ScreenToClient(h, &mut p);
                let caption = HOST.with(|c| c.try_borrow().ok()?.as_ref().map(|host| host.setup.is_caption(p.x as f32 / host.scale, p.y as f32 / host.scale)));
                LRESULT(if caption == Some(true) { HTCAPTION } else { HTCLIENT } as isize)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                event(h, |host| host.paint(h));
                DONE
            }
            WM_WAKE => {
                event(h, |host| host.setup.woken());
                DONE
            }
            WM_MOUSEMOVE => {
                event(h, |host| {
                    if !std::mem::replace(&mut host.tracking, true) {
                        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                        let _ = TrackMouseEvent(&mut t);
                    }
                    let (x, y) = host.at(lp);
                    host.setup.mouse_move(x, y);
                });
                DONE
            }
            WM_MOUSELEAVE => {
                event(h, |host| {
                    host.tracking = false;
                    host.setup.mouse_move(-1.0, -1.0);
                });
                DONE
            }
            WM_LBUTTONDOWN => {
                SetCapture(h);
                event(h, |host| {
                    let (x, y) = host.at(lp);
                    host.setup.mouse_down(x, y);
                });
                DONE
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                event(h, |host| {
                    let (x, y) = host.at(lp);
                    host.setup.mouse_up(x, y);
                });
                DONE
            }
            WM_SETCURSOR if lp.0 as u16 as u32 == HTCLIENT => {
                let hand = HOST.with(|c| c.try_borrow().ok().and_then(|h| Some(h.as_ref()?.setup.ui.cursor() == Cursor::Hand)));
                SetCursor(LoadCursorW(None, if hand == Some(true) { IDC_HAND } else { IDC_ARROW }).ok());
                LRESULT(1)
            }
            WM_KEYDOWN => {
                event(h, |host| host.setup.key(wp.0 as u16, held(VK_SHIFT)));
                DONE
            }
            WM_SETTINGCHANGE => {
                event(h, |host| host.setup.restyle());
                DefWindowProcW(h, m, wp, lp)
            }
            WM_DPICHANGED => {
                let scale = (wp.0 & 0xFFFF) as f32 / 96.0;
                event(h, |host| {
                    host.scale = scale;
                    host.g = None;
                    host.setup.redraw();
                });
                let r = *(lp.0 as *const RECT);
                let _ = SetWindowPos(h, None, r.left, r.top, (SIZE.0 * scale).round() as i32, (SIZE.1 * scale).round() as i32, SWP_NOZORDER | SWP_NOACTIVATE);
                DONE
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                DONE
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }
}

/// Montre la page d'installation, ou de désinstallation, jusqu'à sa fermeture.
pub fn run(removing: bool) -> Result<()> {
    unsafe {
        crate::images::start_com();
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: module.into(),
            hIcon: icon(GetSystemMetrics(SM_CXICON)),
            hIconSm: icon(GetSystemMetrics(SM_CXSMICON)),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("ExplorateurInstallation"),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let title = if removing { w!("Désinstaller Explorateur") } else { w!("Installer Explorateur") };
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let look = if quiet() { WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE } else { WS_EX_APPWINDOW };
        let h = CreateWindowExW(look, class.lpszClassName, title, style, CW_USEDEFAULT, CW_USEDEFAULT, 100, 100, None, None, Some(module.into()), None)?;
        // Ombre et coins arrondis de Windows.
        let _ = DwmExtendFrameIntoClientArea(h, &MARGINS { cxLeftWidth: 1, cxRightWidth: 1, cyTopHeight: 1, cyBottomHeight: 1 });
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), 4);

        let mut animated = BOOL::from(true);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut animated).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let wake = Waker::default();
        let setup = Setup::new(removing, wake.clone(), !animated.as_bool());
        let scale = GetDpiForWindow(h).max(96) as f32 / 96.0;
        HOST.set(Some(Host { setup, g: None, scale, tracking: false }));
        wake.attach(h);
        place(h, scale);
        cloak(h, true);
        let _ = ShowWindow(h, if quiet() { SW_SHOWNOACTIVATE } else { SW_SHOWNORMAL });
        event(h, |_| ());
        let _ = UpdateWindow(h);
        cloak(h, false);
        if !quiet() {
            let _ = SetForegroundWindow(h);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        HOST.set(None);
    }
    Ok(())
}
