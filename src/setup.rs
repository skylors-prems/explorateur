//! Page d'installation et de désinstallation. Comme `app`, elle ne connaît pas la fenêtre :
//! elle se dessine aussi en mémoire.

use crate::gfx::{Align, Color, Font, Gfx, Rect, Shade, rgb, rgba};
use crate::integration::{Choices, Spot, VERSION};
use crate::settings::Settings;
use crate::theme::{self, ACCENTS, Mode, Theme};
use crate::ui::{Act, Area, Cursor, Tone, Ui};
use crate::wake::Waker;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub const SIZE: (f32, f32) = (780.0, 540.0);
const LEFT: f32 = 268.0;

#[derive(Clone, PartialEq, Debug)]
pub enum Page {
    Choose,
    Working,
    Done,
    Remove,
    Removed,
    Failed(String),
}

/// Ce que la fenêtre doit faire.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ask {
    Close,
    Minimize,
    /// Ouvrir le programme installé.
    Launch,
    /// Ouvrir ce fichier-ci, sans rien installer.
    Try,
    Theme,
}

enum Step {
    At(f32, String),
    End(Result<(), String>),
}

const MAIN: u8 = 1;
const OTHER: u8 = 2;
const REPLACE: u8 = 10;
const DESKTOP: u8 = 11;
const CLAUDE: u8 = 12;
const FORGET: u8 = 13;
const MODES: u8 = 20;

pub struct Setup {
    pub ui: Ui,
    pub page: Page,
    pub choices: Choices,
    pub claude: bool,
    pub mode: Mode,
    /// À la désinstallation, effacer aussi les réglages.
    forget: bool,
    update: bool,
    removing: bool,
    at: (f32, String),
    pub asks: Vec<Ask>,
    /// Éléments atteignables avec Tab, dans l'ordre de la page.
    stops: Vec<(Act, Rect)>,
    focus: Option<usize>,
    tx: Sender<Step>,
    rx: Receiver<Step>,
    wake: Waker,
    started: Instant,
}

/// Le fichier téléchargé s'appelle « Explorateur-Setup.exe » : lancé seul, il propose l'installation.
pub fn is_wanted() -> bool {
    std::env::args_os().len() < 2
        && std::env::current_exe().is_ok_and(|p| p.file_stem().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("setup")))
}

impl Setup {
    pub fn new(removing: bool, wake: Waker, still: bool) -> Setup {
        let spot = Spot::here();
        let settings = Settings::load();
        let (tx, rx) = channel();
        let mut ui = Ui::new(Theme::new(true, ACCENTS[0].1));
        ui.still = still;
        let mut s = Setup {
            ui,
            page: if removing { Page::Remove } else { Page::Choose },
            choices: spot.choices(),
            claude: settings.claude,
            mode: settings.mode,
            forget: false,
            update: spot.is_installed(),
            removing,
            at: (0.0, String::new()),
            asks: Vec::new(),
            stops: Vec::new(),
            focus: None,
            tx,
            rx,
            wake,
            started: Instant::now(),
        };
        s.restyle();
        s
    }

    pub fn restyle(&mut self) {
        let dark = match self.mode {
            Mode::Auto => theme::system_is_dark(),
            Mode::Dark => true,
            Mode::Light => false,
        };
        self.ui.t = Theme::new(dark, ACCENTS[0].1);
        self.asks.push(Ask::Theme);
        self.redraw();
    }

    pub fn redraw(&mut self) {
        self.ui.touch(Rect::new(0.0, 0.0, SIZE.0, SIZE.1));
    }

    fn show(&mut self, page: Page) {
        self.page = page;
        self.focus = None;
        self.redraw();
    }

    // ------------------------------------------------ travail

    /// Lance l'installation ou la désinstallation sur un fil à part.
    fn start(&mut self) {
        self.at = (0.0, "Préparation".into());
        self.show(Page::Working);
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        let (choices, claude, mode, forget, removing) = (self.choices, self.claude, self.mode, self.forget, self.removing);
        std::thread::spawn(move || {
            crate::images::start_com();
            let send = |s: Step| {
                let _ = tx.send(s);
                wake.wake();
            };
            // La version ouverte enregistre ses réglages en se fermant : l'attendre avant d'écrire.
            crate::window::close_all(Duration::from_secs(5));
            let spot = Spot::here();
            let done = if removing {
                spot.uninstall(forget)
            } else {
                let mut step = |r: f32, t: &str| send(Step::At(r, t.into()));
                spot.install(choices, &mut step).and_then(|()| {
                    let mut s = Settings::load();
                    (s.claude, s.mode) = (claude, mode);
                    s.save()
                })
            };
            send(Step::End(done.map_err(|e| {
                let text = e.to_string();
                text.split(" (os error").next().unwrap_or(&text).to_owned()
            })));
        });
    }

    /// Avance avec les nouvelles du fil d'installation.
    pub fn woken(&mut self) {
        self.wake.take();
        while let Ok(step) = self.rx.try_recv() {
            match step {
                Step::At(r, text) => {
                    self.at = (r, text);
                    self.redraw();
                }
                Step::End(Ok(())) => self.show(if self.removing { Page::Removed } else { Page::Done }),
                Step::End(Err(e)) => {
                    crate::log(&format!("installation : {e}"));
                    self.show(Page::Failed(e));
                }
            }
        }
    }

    // ------------------------------------------------ souris et clavier

    pub fn press(&mut self, act: &Act) {
        match act {
            Act::Close => self.asks.push(Ask::Close),
            Act::Minimize => self.asks.push(Ask::Minimize),
            Act::Button(n) => self.button(*n),
            _ => {}
        }
        self.redraw();
    }

    fn button(&mut self, n: u8) {
        match (n, &self.page) {
            (MAIN, Page::Choose | Page::Remove | Page::Failed(_)) => self.start(),
            (MAIN, Page::Done) => self.asks.push(Ask::Launch),
            (OTHER, Page::Choose) => self.asks.push(Ask::Try),
            (MAIN | OTHER, _) => self.asks.push(Ask::Close),
            (REPLACE, _) => self.choices.replace = !self.choices.replace,
            (DESKTOP, _) => self.choices.desktop = !self.choices.desktop,
            (CLAUDE, _) => self.claude = !self.claude,
            (FORGET, _) => self.forget = !self.forget,
            (MODES..=22, _) => {
                self.mode = [Mode::Auto, Mode::Light, Mode::Dark][(n - MODES) as usize];
                self.restyle();
            }
            _ => {}
        }
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) {
        self.ui.point(x, y);
    }

    pub fn mouse_down(&mut self, x: f32, y: f32) {
        self.ui.point(x, y);
        self.ui.pressed = self.ui.hot.clone();
        self.focus = None;
        self.redraw();
    }

    pub fn mouse_up(&mut self, x: f32, y: f32) {
        self.ui.point(x, y);
        let pressed = self.ui.pressed.take();
        if let Some(act) = pressed.filter(|a| self.ui.is_hot(a)) {
            self.press(&act);
        }
        self.redraw();
    }

    pub fn key(&mut self, vk: u16, shift: bool) -> bool {
        let n = self.stops.len();
        match VIRTUAL_KEY(vk) {
            VK_TAB if n > 0 => {
                self.focus = Some(match self.focus {
                    None if shift => n - 1,
                    None => 0,
                    Some(i) => (i + if shift { n - 1 } else { 1 }) % n,
                });
            }
            VK_SPACE | VK_RETURN if self.focus.is_some() => {
                if let Some((act, _)) = self.focus.and_then(|i| self.stops.get(i)).cloned() {
                    self.press(&act);
                }
            }
            VK_RETURN => self.press(&Act::Button(MAIN)),
            VK_ESCAPE if self.page != Page::Working => self.asks.push(Ask::Close),
            _ => return false,
        }
        self.redraw();
        true
    }

    /// Endroit par lequel on déplace la fenêtre.
    pub fn is_caption(&self, x: f32, y: f32) -> bool {
        (y < 46.0 || x < LEFT) && self.ui.at(x, y).is_none()
    }

    // ------------------------------------------------ dessin

    pub fn paint(&mut self, g: &mut Gfx) -> bool {
        let all = Rect::new(0.0, 0.0, SIZE.0, SIZE.1);
        self.ui.begin(self.started.elapsed().as_secs_f64(), all);
        self.stops.clear();
        self.ui.enter(Area::Title, all);
        g.begin();
        g.fill(all, self.ui.t.base);
        self.paint_left(g);
        let mut r = all;
        r.take_left(LEFT);
        self.paint_caption(g, r);
        let mut r = r.inset(34.0, 0.0);
        r.take_top(50.0);
        r.take_bottom(28.0);
        match self.page.clone() {
            Page::Choose => self.paint_choose(g, r),
            Page::Working => self.paint_working(g, r),
            Page::Done => self.paint_done(g, r),
            Page::Remove => self.paint_remove(g, r),
            Page::Removed => self.paint_end(g, r, '\u{E73E}', self.ui.t.good, "Explorateur est désinstallé", "L'Explorateur Windows a repris sa place. Tes fichiers n'ont pas bougé.", "Fermer"),
            Page::Failed(e) => self.paint_end(g, r, '\u{E783}', self.ui.t.danger, "Ça n'a pas marché", &e, "Réessayer"),
        }
        if let Some((_, r)) = self.focus.and_then(|i| self.stops.get(i)) {
            g.outline(r.inset(-3.0, -3.0), 11.0, 2.0, self.ui.t.text.alpha(0.85));
        }
        let (x, y) = self.ui.mouse;
        self.ui.point(x, y);
        g.end()
    }

    /// Bandeau : le logo, puis ce que l'explorateur a de mieux, mesuré.
    fn paint_left(&mut self, g: &mut Gfx) {
        let r = Rect::new(0.0, 0.0, LEFT, SIZE.1);
        let white = rgb(0xffffff);
        g.gradient(r, 0.0, rgb(0x5F4BE8), rgb(0x2B78F2), true);
        g.push_clip(r);
        g.circle(LEFT - 6.0, 30.0, 120.0, rgba(0xffffff, 0.05));
        g.circle(24.0, SIZE.1 - 60.0, 150.0, rgba(0x000000, 0.05));
        g.pop_clip();
        let logo = Rect::new(30.0, 34.0, 74.0, 74.0);
        g.folder(logo, 0xE4E8FF, 1.0);
        g.icon('\u{E945}', logo.cx() + 1.0, logo.cy() + 7.0, Font::IconBig, rgb(0x5B52EC));
        g.text("Explorateur", Rect::new(30.0, 122.0, LEFT - 40.0, 42.0), Font::Huge, white, Align::Left);
        g.text(&format!("Version {VERSION}"), Rect::new(31.0, 164.0, 200.0, 20.0), Font::Small, white.alpha(0.75), Align::Left);
        if self.removing {
            return;
        }
        let facts = [("20×", "plus rapide pour copier", "1 000 petits fichiers"), ("15×", "plus rapide pour", "décompresser un .zip"), ("0,2 s", "pour s'ouvrir", "")];
        let mut y = 234.0;
        for (big, a, b) in facts {
            g.text(big, Rect::new(30.0, y, 84.0, 40.0), Font::Big, white, Align::Left);
            let (x, w) = (116.0, LEFT - 122.0);
            if b.is_empty() {
                g.text(a, Rect::new(x, y, w, 40.0), Font::Small, white.alpha(0.9), Align::Left);
            } else {
                g.text(a, Rect::new(x, y + 2.0, w, 18.0), Font::Small, white.alpha(0.9), Align::Left);
                g.text(b, Rect::new(x, y + 19.0, w, 18.0), Font::Small, white.alpha(0.9), Align::Left);
            }
            y += 62.0;
        }
        g.text("Mesuré face à l'Explorateur de", Rect::new(30.0, SIZE.1 - 58.0, LEFT - 40.0, 16.0), Font::Caption, white.alpha(0.65), Align::Left);
        g.text("Windows 11. Détails sur le site.", Rect::new(30.0, SIZE.1 - 42.0, LEFT - 40.0, 16.0), Font::Caption, white.alpha(0.65), Align::Left);
    }

    fn paint_caption(&mut self, g: &mut Gfx, area: Rect) {
        let t = self.ui.t;
        for (i, (glyph, act)) in [('\u{E8BB}', Act::Close), ('\u{E921}', Act::Minimize)].into_iter().enumerate() {
            if act == Act::Close && self.page == Page::Working {
                continue;
            }
            let r = Rect::new(area.right() - 46.0 * (i + 1) as f32, 0.0, 46.0, 34.0);
            self.ui.zone(r, act.clone());
            let glow = self.ui.glow(&act, r);
            let (back, front) = if act == Act::Close { (rgb(0xe81123), t.soft.mix(rgb(0xffffff), glow)) } else { (t.press, t.soft.mix(t.text, glow)) };
            g.fill(r, back.alpha(glow));
            g.icon(glyph, r.cx(), r.cy(), Font::IconTiny, front);
        }
    }

    fn stop(&mut self, act: Act, r: Rect) {
        self.stops.push((act, r));
    }

    fn row(&mut self, g: &mut Gfx, area: &mut Rect, label: &str, detail: &str, id: u8, on: bool) {
        let t = self.ui.t;
        let r = area.take_top(62.0);
        g.hline(r.x, r.y, r.w, t.line);
        let text = Rect { w: r.w - 60.0, ..r };
        g.text(label, Rect { y: r.y + 11.0, h: 20.0, ..text }, Font::Strong, t.text, Align::Left);
        g.text(detail, Rect { y: r.y + 32.0, h: 18.0, ..text }, Font::Caption, t.soft, Align::Left);
        let s = Rect::new(r.right() - 42.0, r.cy() - 11.0, 42.0, 22.0);
        // Toute la ligne répond, pas seulement l'interrupteur.
        self.ui.zone_as(r, Act::Button(id), Cursor::Hand);
        self.ui.switch(g, s, Act::Button(id), on);
        self.stop(Act::Button(id), s);
    }

    fn title(&mut self, g: &mut Gfx, r: &mut Rect, title: &str, detail: &str) {
        let t = self.ui.t;
        g.text(title, r.take_top(34.0), Font::Big, t.text, Align::Left);
        g.text(detail, r.take_top(24.0), Font::Small, t.soft, Align::Left);
        r.take_top(16.0);
    }

    /// Bouton principal à droite, secondaire à sa gauche.
    fn buttons(&mut self, g: &mut Gfx, area: Rect, main: (&str, Tone), other: Option<&str>) {
        let mut r = area;
        let w = self.ui.button_width(g, None, main.0).max(132.0);
        let b = r.take_right(w);
        if let Some(label) = other {
            r.take_right(10.0);
            let w = self.ui.button_width(g, None, label).max(100.0);
            let b = r.take_right(w);
            self.ui.button(g, b, None, label, Act::Button(OTHER), Tone::Plain);
            self.stop(Act::Button(OTHER), b);
        }
        self.ui.button(g, b, None, main.0, Act::Button(MAIN), main.1);
        self.stop(Act::Button(MAIN), b);
    }

    fn paint_choose(&mut self, g: &mut Gfx, mut r: Rect) {
        let t = self.ui.t;
        let (title, main) = if self.update { ("Mettre à jour Explorateur", "Mettre à jour") } else { ("Installer Explorateur", "Installer") };
        let low = r.take_bottom(38.0);
        self.title(g, &mut r, title, "Pour toi seulement, sans droits d'administrateur.");
        let c = self.choices;
        self.row(g, &mut r, "Remplacer l'Explorateur Windows", "Les dossiers et Windows+E s'ouvrent ici. L'original reste, un clic le remet.", REPLACE, c.replace);
        self.row(g, &mut r, "Dossiers Claude", "Seulement si tu utilises Claude Code : tes projets à portée de main.", CLAUDE, self.claude);
        self.row(g, &mut r, "Raccourci sur le Bureau", "Il est toujours dans le menu Démarrer.", DESKTOP, c.desktop);
        let line = r.take_top(62.0);
        g.hline(line.x, line.y, line.w, t.line);
        g.text("Thème", line, Font::Strong, t.text, Align::Left);
        let mut x = line.right();
        for (i, label, mode) in [(2u8, "Sombre", Mode::Dark), (1, "Clair", Mode::Light), (0, "Automatique", Mode::Auto)] {
            let w = Ui::chip_width(g, label, false);
            x -= w;
            let act = Act::Button(MODES + i);
            self.ui.chip(g, x, line.cy() - 13.0, label, None, act.clone(), self.mode == mode);
            self.stop(act, Rect::new(x, line.cy() - 13.0, w, 27.0));
            x -= 7.0;
        }
        g.hline(r.x, r.y, r.w, t.line);
        g.text("Tout se change ensuite dans les réglages, et se désinstalle en un clic.", Rect { y: r.y + 10.0, h: 18.0, ..r }, Font::Caption, t.faint, Align::Left);
        self.buttons(g, low, (main, Tone::Accent), (!self.update).then_some("Essayer sans installer"));
    }

    fn paint_working(&mut self, g: &mut Gfx, r: Rect) {
        let t = self.ui.t;
        let y = r.cy() - 44.0;
        g.text(if self.removing { "Désinstallation…" } else { "Installation…" }, Rect::new(r.x, y, r.w, 34.0), Font::Big, t.text, Align::Left);
        let bar = Rect::new(r.x, y + 52.0, r.w, 8.0);
        let v = self.ui.ease("installation", 0.0, self.at.0, 9.0, bar.inset(-2.0, -2.0));
        self.ui.meter(g, bar, v, t.accent, t.accent.mix(rgb(0x57d3ff), 0.5));
        g.text(&self.at.1.clone(), Rect::new(r.x, y + 70.0, r.w, 20.0), Font::Small, t.soft, Align::Left);
    }

    fn paint_done(&mut self, g: &mut Gfx, mut r: Rect) {
        let t = self.ui.t;
        let low = r.take_bottom(38.0);
        let badge = Rect::new(r.x, r.y + 4.0, 44.0, 44.0);
        g.circle(badge.cx(), badge.cy(), 22.0, t.good.alpha(0.18));
        g.icon('\u{E73E}', badge.cx(), badge.cy(), Font::IconBig, t.good);
        r.take_top(62.0);
        self.title(g, &mut r, if self.update { "C'est à jour" } else { "C'est installé" }, "Trois raccourcis à connaître :");
        for (keys, label, detail) in [
            ("Ctrl+K", "Aller partout", "Tape un nom de dossier, de fichier ou d'action."),
            ("Espace", "Voir sans ouvrir", "Photo, texte, .zip : un aperçu immédiat."),
            ("Ctrl+E", "Analyser l'espace", "Ce qui remplit ton disque, en un coup d'œil."),
        ] {
            let line = r.take_top(60.0);
            g.hline(line.x, line.y, line.w, t.line);
            let k = Rect::new(line.x, line.cy() - 14.0, 74.0, 28.0);
            g.round(k, 7.0, t.field);
            g.outline(k, 7.0, 1.0, t.line);
            g.text(keys, k, Font::SmallStrong, t.accent, Align::Center);
            let x = line.x + 92.0;
            g.text(label, Rect::new(x, line.y + 10.0, line.w - 92.0, 20.0), Font::Strong, t.text, Align::Left);
            g.text(detail, Rect::new(x, line.y + 31.0, line.w - 92.0, 18.0), Font::Caption, t.soft, Align::Left);
        }
        g.hline(r.x, r.y, r.w, t.line);
        self.buttons(g, low, ("Ouvrir Explorateur", Tone::Accent), Some("Fermer"));
    }

    fn paint_remove(&mut self, g: &mut Gfx, mut r: Rect) {
        let t = self.ui.t;
        let low = r.take_bottom(38.0);
        self.title(g, &mut r, "Désinstaller Explorateur ?", "Tes fichiers ne sont pas touchés.");
        self.row(g, &mut r, "Effacer aussi mes réglages", "Thème, dossiers épinglés, couleurs, onglets ouverts.", FORGET, self.forget);
        g.hline(r.x, r.y, r.w, t.line);
        g.text("L'Explorateur Windows reprend sa place dans tous les cas.", Rect { y: r.y + 12.0, h: 18.0, ..r }, Font::Caption, t.faint, Align::Left);
        self.buttons(g, low, ("Désinstaller", Tone::Danger), Some("Annuler"));
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_end(&mut self, g: &mut Gfx, mut r: Rect, glyph: char, color: Color, title: &str, detail: &str, main: &str) {
        let t = self.ui.t;
        let low = r.take_bottom(38.0);
        r.take_top(r.h / 2.0 - 90.0);
        let badge = r.take_top(56.0);
        g.circle(badge.x + 28.0, badge.cy(), 28.0, color.alpha(0.18));
        g.icon(glyph, badge.x + 28.0, badge.cy(), Font::IconBig, color);
        r.take_top(18.0);
        g.text(title, r.take_top(34.0), Font::Big, t.text, Align::Left);
        r.take_top(4.0);
        let text: Vec<u16> = detail.encode_utf16().collect();
        g.paragraph(&text, r, Font::Body, t.soft, Align::Left);
        let other = matches!(self.page, Page::Failed(_)).then_some("Fermer");
        self.buttons(g, low, (main, Tone::Accent), other);
    }
}
