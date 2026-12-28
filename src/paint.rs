//! Dessin de la fenêtre : onglets, barre d'outils, volet des emplacements, état,
//! cartes flottantes. Le contenu des dossiers est dans `views`.

use crate::app::{App, Focus};
use crate::cmd::{Cmd, Place};
use crate::format;
use crate::gfx::{Align, Color, Font, Gfx, Image, Rect, Shade, rgb, rgba};
use crate::images::{Images, Key};
use crate::input::Hold;
use crate::kind;
use crate::listing::{Item, Since};
use crate::kind::Kind;
use crate::ops;
use crate::places::{Drive, DriveKind, Known, same};
use crate::settings::View;
use crate::theme;
use crate::ui::{Act, Area, Cursor, Scroller, Ui};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

pub const TITLE: f32 = 44.0;
pub const BAR: f32 = 48.0;
const STATUS: f32 = 30.0;
const CAPTION: f32 = 46.0;
pub const HEADER: f32 = 34.0;
/// Hauteur d'une rangée de filtres de recherche.
const CHIPS: f32 = 33.0;
const TRASH_BAR: f32 = 52.0;

#[derive(Clone, Copy, Default)]
pub struct Frame {
    pub title: Rect,
    pub bar: Rect,
    pub side: Rect,
    pub main: Rect,
    pub preview: Rect,
    pub status: Rect,
}

/// Couleurs d'une barre de remplissage selon la place restante.
pub fn fill_colors(ui: &Ui, used: f32) -> (Color, Color) {
    if used > 0.92 {
        (ui.t.danger, ui.t.danger.mix(rgb(0xff9a62), 0.55))
    } else if used > 0.80 {
        (ui.t.warn, ui.t.warn.mix(rgb(0xff8a50), 0.5))
    } else {
        (ui.t.accent, ui.t.accent.mix(rgb(0x57d3ff), 0.5))
    }
}

pub const VAULT: u32 = 0x2EC4B6;
const CLOUD: u32 = 0x4AA8F0;

/// Icône, nature et couleur d'un emplacement en ligne.
pub fn online_look(d: &Drive) -> (char, &'static str, u32) {
    if d.kind == DriveKind::Vault { ('\u{E72E}', "Coffre chiffré", VAULT) } else { ('\u{E753}', "Dossier en ligne", CLOUD) }
}

/// Icône d'un disque ou d'un coffre.
pub fn drive_icon(ui: &Ui, g: &mut Gfx, images: &mut Images, d: &Drive, r: Rect) {
    if let Some(exe) = &d.icon {
        let px = g.px(r.w);
        if let Some((img, _)) = images.get(Key::File(exe.clone(), px), exe, ui.now) {
            let img = img[0].clone();
            return g.draw(&img, r, 1.0);
        }
    }
    drive_art(ui, g, d, r);
}

/// Disque dessiné, donc net à toute taille.
fn drive_art(ui: &Ui, g: &mut Gfx, d: &Drive, r: Rect) {
    let s = r.w;
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::new(r.x + x * s, r.y + y * s, w * s, h * s);
    let (light, mid, deep) = if ui.t.dark { (rgb(0xd5dcec), rgb(0x9aa6c0), rgb(0x59647f)) } else { (rgb(0xb6c0d4), rgb(0x8591ab), rgb(0x55607a)) };
    match d.kind {
        DriveKind::Vault | DriveKind::Cloud => {
            let (glyph, _, color) = online_look(d);
            g.gradient(at(0.08, 0.08, 0.84, 0.84), 0.22 * s, rgb(color).mix(rgb(0xffffff), 0.18), rgb(color).mix(rgb(0), 0.22), true);
            g.icon(glyph, r.cx(), r.cy(), if s > 30.0 { Font::IconBig } else { Font::IconSmall }, rgb(0xffffff));
        }
        DriveKind::Usb => {
            g.round(at(0.34, 0.06, 0.32, 0.26), 0.05 * s, mid);
            g.gradient(at(0.22, 0.26, 0.56, 0.68), 0.14 * s, ui.t.accent.mix(rgb(0xffffff), 0.2), ui.t.accent.mix(rgb(0), 0.2), true);
            g.round(at(0.42, 0.72, 0.16, 0.06), 0.03 * s, rgba(0xffffff, 0.8));
        }
        DriveKind::Disc => {
            g.circle(r.cx(), r.cy(), 0.44 * s, mid);
            g.ring(r.cx(), r.cy(), 0.30 * s, 0.03 * s, light);
            g.circle(r.cx(), r.cy(), 0.13 * s, deep);
            g.circle(r.cx(), r.cy(), 0.06 * s, light);
        }
        DriveKind::Fixed | DriveKind::Network => {
            // Un capot clair posé sur un socle plus sombre, avec son voyant.
            g.gradient(at(0.10, 0.17, 0.80, 0.52), 0.13 * s, light, mid, true);
            g.round(at(0.04, 0.53, 0.92, 0.31), 0.10 * s, deep);
            g.circle(r.x + 0.82 * s, r.y + 0.685 * s, 0.05 * s, if d.used() > 0.92 { ui.t.danger } else { rgb(0x5be49b) });
            g.round(at(0.14, 0.655, 0.34, 0.06), 0.03 * s, rgba(0xffffff, 0.28));
            if d.kind == DriveKind::Network {
                g.round(at(0.47, 0.84, 0.06, 0.12), 0.0, ui.t.accent);
                g.round(at(0.20, 0.91, 0.60, 0.06), 0.03 * s, ui.t.accent);
            } else if d.is_system() {
                let (q, gap) = (0.115, 0.022);
                for (x, y) in [(0.0, 0.0), (q + gap, 0.0), (0.0, q + gap), (q + gap, q + gap)] {
                    g.fill(at(0.5 - q - gap / 2.0 + x, 0.23 + y, q, q), rgb(0x1f7fe0));
                }
            }
        }
    }
}

/// Icône ou vignette d'un élément.
pub struct Look<'a> {
    pub item: &'a Item,
    pub path: &'a Path,
    pub color: u32,
    pub claude: bool,
    pub opacity: f32,
}

pub fn item_icon(ui: &mut Ui, g: &mut Gfx, images: &mut Images, look: &Look, r: Rect) {
    let r = g.snap_rect(r);
    if look.item.is_dir() {
        g.folder(r, look.color, look.opacity);
        if look.claude {
            let k = r.w / 22.0;
            g.spark(r.x + 15.0 * k, r.y + 13.2 * k, 3.1 * k, rgba(0xffffff, 0.95 * look.opacity));
        }
        return;
    }
    let (ext, px) = (look.item.ext, g.px(r.w));
    let now = ui.now;
    let visual = look.item.kind.is_visual() && !look.item.remote();
    if visual {
        let key = Key::Thumb(look.path.into(), look.item.modified, px.next_multiple_of(16));
        if let Some((img, a)) = images.get(key.clone(), look.path, now) {
            let img = img[0].clone();
            if a < 1.0 {
                ui.touch(r);
            }
            return g.draw_round(&img, r, 4.0, a * look.opacity);
        }
        if !images.is_missing(&key) {
            return g.round(r, 4.0, ui.t.tint(look.item.kind.color()).alpha(0.18));
        }
    }
    let key = if kind::extension(&[]) != ext && crate::images::has_own_icon(ext) && !look.item.remote() {
        Key::File(look.path.into(), px)
    } else {
        Key::Type(ext, px)
    };
    match images.get(key, look.path, now) {
        Some((img, a)) => {
            let img = img[0].clone();
            if a < 1.0 {
                ui.touch(r);
            }
            g.draw(&img, r, a * look.opacity);
        }
        None => {
            let c = ui.t.tint(look.item.kind.color()).alpha(0.22 * look.opacity);
            g.round(r.inset(r.w * 0.16, r.w * 0.06), r.w * 0.12, c);
        }
    }
}

/// Dessine `img` entière dans `r`, sans la déformer. Retourne la place occupée.
pub fn draw_fit(g: &Gfx, img: &Image, r: Rect, radius: f32, opacity: f32) -> Rect {
    let (w, h) = (img.w as f32 / g.scale, img.h as f32 / g.scale);
    let s = (r.w / w).min(r.h / h).min(1.0);
    let place = r.centered(w * s, h * s);
    g.draw_round(img, place, radius, opacity);
    place
}

impl App {
    // ------------------------------------------------ géométrie

    pub fn frame(&self) -> Frame {
        let (w, h) = self.size;
        let mut all = Rect::new(0.0, 0.0, w, h);
        let title = all.take_top(TITLE);
        let bar = all.take_top(BAR);
        let side = if w >= 700.0 { all.take_left(self.s.side) } else { all.take_left(8.0) };
        let status = all.take_bottom(STATUS);
        all.take_right(8.0);
        let preview = if self.s.preview && all.w > 420.0 + self.s.preview_width { all.take_right(self.s.preview_width) } else { Rect::default() };
        if preview.w > 0.0 {
            all.take_right(8.0);
        }
        Frame { title, bar, side, main: all, preview, status }
    }

    pub fn pane_rect(&self, p: usize) -> Rect {
        let main = self.frame().main;
        let tab = self.tab();
        if tab.panes.len() < 2 {
            return main;
        }
        let left = (main.w * tab.split).round();
        if p == 0 { Rect { w: left - 4.0, ..main } } else { Rect::new(main.x + left + 4.0, main.y, main.w - left - 4.0, main.h) }
    }

    /// (filtres de recherche, titres des colonnes, contenu)
    pub fn parts(&self, t: usize, p: usize) -> (Rect, Rect, Rect) {
        let mut r = self.pane_rect(p.min(self.tab().panes.len() - 1));
        let Some(pane) = self.tabs.get(t).and_then(|t| t.panes.get(p)) else { return Default::default() };
        let chips = if pane.search.is_some() {
            r.take_top(9.0 + CHIPS * self.chip_rows.max(1) as f32)
        } else if pane.place == Place::Trash && !pane.list.is_empty() {
            r.take_top(TRASH_BAR)
        } else {
            Rect::default()
        };
        let details = pane.is_list() && self.view_of(p, t) == View::Details && pane.error.is_none();
        let header = if details { r.take_top(HEADER) } else { Rect::default() };
        (chips, header, r)
    }

    pub fn body(&self, t: usize, p: usize) -> Rect {
        self.parts(t, p).2
    }

    /// Affichage réel : une recherche ou la corbeille montre les emplacements, donc des lignes.
    pub fn view_of(&self, p: usize, t: usize) -> View {
        let pane = &self.tabs[t].panes[p];
        if pane.scattered() && pane.look.view == View::List { View::Details } else { pane.look.view }
    }

    pub fn tabs_left(&self) -> f32 {
        46.0
    }

    pub fn tab_width(&self) -> f32 {
        let room = self.size.0 - self.tabs_left() - 3.0 * CAPTION - 76.0;
        (room / self.tabs.len() as f32).clamp(44.0, 216.0)
    }

    pub fn zoom_rect(&self) -> Rect {
        let s = self.frame().status;
        Rect::new(s.right() - 148.0 - 112.0, s.cy() - 9.0, 96.0, 18.0)
    }

    /// Zone par laquelle on déplace la fenêtre.
    pub fn is_caption(&self, x: f32, y: f32) -> bool {
        y < TITLE && self.ui.at(x, y).is_none() && self.over.is_none() && self.menus.is_empty()
    }

    // ------------------------------------------------ image complète

    /// Repeint `clip`. Retourne `false` si la surface de dessin est perdue.
    pub fn paint(&mut self, g: &mut Gfx, clip: Rect) -> bool {
        let now = self.now();
        self.paint_at(g, clip, now)
    }

    pub fn paint_at(&mut self, g: &mut Gfx, clip: Rect, now: f64) -> bool {
        let more = self.images.poll(g, now);
        self.ui.begin(now, clip);
        if more {
            self.redraw();
        }
        g.begin();
        g.push_clip(clip);
        let f = self.frame();
        self.paint_back(g, clip);
        if self.ui.enter(Area::Title, f.title) {
            self.paint_title(g, f.title);
        }
        if self.ui.enter(Area::Bar, f.bar) {
            self.paint_bar(g, f.bar);
        }
        if self.ui.enter(Area::Side, f.side) && f.side.w > 20.0 {
            self.paint_side(g, f.side);
        }
        let two = self.tab().panes.len() > 1;
        if self.ui.enter(Area::Left, self.pane_rect(0)) {
            self.paint_pane(g, 0);
        }
        if two {
            let gap = Rect::new(self.pane_rect(0).right(), f.main.y, 8.0, f.main.h);
            if self.ui.enter(Area::Right, self.pane_rect(1)) {
                self.paint_pane(g, 1);
                self.ui.zone_as(gap, Act::SplitEdge, Cursor::Width);
            }
        } else {
            self.ui.leave(Area::Right);
        }
        if f.preview.w > 0.0 {
            if self.ui.enter(Area::Preview, f.preview) {
                self.paint_preview(g, f.preview);
            }
        } else {
            self.ui.leave(Area::Preview);
        }
        if self.ui.enter(Area::Status, f.status) {
            self.paint_status(g, f.status);
        }
        if self.ui.enter(Area::Float, f.main) {
            self.paint_floating(g, f.main);
        }
        let all = Rect::new(0.0, 0.0, self.size.0, self.size.1);
        if self.over.is_some() || !self.menus.is_empty() {
            if self.ui.enter(Area::Over, all) {
                self.paint_over(g, all);
            }
        } else {
            self.ui.leave(Area::Over);
        }
        if self.tip_shown {
            self.paint_tip(g);
        }
        g.pop_clip();
        // Une zone a pu apparaître ou bouger sous le curseur.
        let (x, y) = self.ui.mouse;
        if self.hold == Hold::None && self.drop_on.is_none() {
            self.ui.point(x, y);
        }
        g.end()
    }

    fn paint_back(&mut self, g: &mut Gfx, clip: Rect) {
        g.fill(clip, self.ui.t.base);
        if self.backdrop_image.is_none()
            && let Some(p) = &self.backdrop
        {
            self.backdrop_image = g.image(p);
        }
        if let Some(img) = &self.backdrop_image {
            let (w, h) = self.size;
            let k = (img.w as f32 / w, img.h as f32 / h);
            let src = Rect::new(clip.x * k.0, clip.y * k.1, clip.w * k.0, clip.h * k.1);
            g.draw_part(img, clip, src, 1.0);
        }
        if !self.active_window {
            g.fill(clip, self.ui.t.base.alpha(0.35));
        }
    }

    // ------------------------------------------------ onglets

    fn place_icon(&mut self, g: &mut Gfx, place: &Place, r: Rect) {
        let t = self.ui.t;
        let glyph = |g: &mut Gfx, c: char, color: Color| g.icon(c, r.cx(), r.cy(), if r.w > 30.0 { Font::IconBig } else { Font::Icon }, color);
        match place {
            Place::Home => glyph(g, '\u{E80F}', t.accent),
            Place::Pc => glyph(g, '\u{E977}', t.accent),
            Place::Trash => glyph(g, '\u{E74D}', t.soft),
            Place::Space(_) => glyph(g, '\u{EB05}', t.accent),
            Place::Dir(p) => {
                if let Some(d) = self.drives.iter().find(|d| same(&d.path, p)) {
                    return drive_icon(&self.ui, g, &mut self.images, d, r);
                }
                if let Some((k, _)) = self.known.iter().find(|(_, k)| same(k, p))
                    && self.s.color_of(p).is_none()
                {
                    return glyph(g, k.glyph(), t.tint(k.color()));
                }
                g.folder(r, self.folder_color(p), 1.0);
                if self.claude.contains(p) {
                    let k = r.w / 22.0;
                    g.spark(r.x + 15.0 * k, r.y + 13.2 * k, 3.1 * k, rgba(0xffffff, 0.95));
                }
            }
        }
    }

    fn paint_title(&mut self, g: &mut Gfx, area: Rect) {
        let t = self.ui.t;
        // Logo : le dossier et son éclair.
        g.folder(Rect::new(14.0, 11.0, 23.0, 23.0), 0x7C8CFF, 1.0);
        g.icon('\u{E945}', 25.8, 25.2, Font::IconTiny, rgb(0xffffff));
        let (left, width) = (self.tabs_left(), self.tab_width());
        for i in 0..self.tabs.len() {
            let mut r = Rect::new(left + i as f32 * width, 6.0, width - 4.0, 33.0);
            let id = self.tabs[i].id;
            if !matches!(self.hold, Hold::Tab { moved: true, .. }) {
                // Les onglets glissent vers leur nouvelle place.
                r.x = self.ui.ease(("onglet", id), r.x, r.x, 20.0, area);
            } else {
                r.x = self.ui.ease(("onglet", id), r.x, r.x, 26.0, area);
            }
            let act = Act::Tab(i);
            self.ui.zone(r, act.clone());
            let on = i == self.tab;
            let glow = self.ui.glow(&act, r);
            if on {
                g.round(r, 9.0, rgba(0xffffff, if t.dark { 0.11 } else { 0.85 }));
                g.outline(r, 9.0, 1.0, t.line);
            } else if glow > 0.0 {
                g.round(r, 9.0, t.hover.alpha(glow));
            }
            self.paint_drop(g, r, 9.0);
            let mut inner = r.inset(9.0, 0.0);
            let icon = inner.take_left(20.0);
            let tab = &self.tabs[i];
            let place = tab.panes[tab.active].place.clone();
            let searching = tab.panes[tab.active].search.as_ref().map(|s| s.field.string());
            self.place_icon(g, &place, Rect::new(icon.x, r.cy() - 9.0, 18.0, 18.0));
            inner.take_left(6.0);
            let show_close = width > 90.0 || on;
            if show_close {
                let c = inner.take_right(20.0);
                let close = Act::CloseTab(i);
                let hot = self.ui.is_hot(&act) || self.ui.is_hot(&close) || on;
                if hot {
                    let b = Rect::new(c.x + 1.0, r.cy() - 9.5, 19.0, 19.0);
                    self.ui.zone(b, close.clone());
                    let glow = self.ui.glow(&close, b);
                    g.round(b, 5.0, t.press.alpha(glow));
                    g.icon('\u{E711}', b.cx(), b.cy(), Font::IconTiny, t.soft.mix(t.text, glow));
                }
            }
            let title = match searching {
                Some(q) if !q.is_empty() => format!("« {q} »"),
                Some(_) => "Recherche".into(),
                None => self.title_of(&place),
            };
            let (font, c) = if on { (Font::SmallStrong, t.text) } else { (Font::Small, t.soft.mix(t.text, glow)) };
            g.text(&title, inner, font, c, Align::Left);
        }
        let plus = Rect::new(left + self.tabs.len() as f32 * width + 2.0, 8.0, 30.0, 30.0);
        self.ui.icon_button(g, plus, '\u{E710}', Act::Cmd(Cmd::NewTab), true, false);
        let mut x = area.right() - 3.0 * CAPTION;
        let max = if self.maximized { '\u{E923}' } else { '\u{E922}' };
        for (glyph, act) in [('\u{E921}', Act::Minimize), (max, Act::Maximize), ('\u{E8BB}', Act::Close)] {
            let r = Rect::new(x, 0.0, CAPTION, 32.0);
            self.ui.zone(r, act.clone());
            let glow = self.ui.glow(&act, r);
            let close = act == Act::Close;
            if glow > 0.0 {
                g.fill(r, if close { rgba(0xe5343f, glow) } else { t.press.alpha(glow) });
            }
            let c = if close { t.soft.mix(rgb(0xffffff), glow) } else { t.soft.mix(t.text, glow) };
            g.icon(glyph, r.cx(), r.cy(), Font::IconTiny, c);
            x += CAPTION;
        }
    }

    /// Entoure la cible d'un dépôt.
    pub fn paint_drop(&mut self, g: &mut Gfx, r: Rect, radius: f32) {
        if let Some((_, on, _)) = &self.drop_on
            && (on.x - r.x).abs() < 1.0
            && (on.y - r.y).abs() < 1.0
        {
            g.round(r, radius, self.ui.t.accent.alpha(0.18));
            g.outline(r, radius, 2.0, self.ui.t.accent);
        }
    }

    // ------------------------------------------------ barre d'outils

    /// Chemin découpé, à partir du disque, du coffre ou du dossier connu qui le contient.
    pub fn crumbs(&self) -> Vec<(String, Place)> {
        let pane = self.pane();
        let path = match &pane.place {
            Place::Dir(p) | Place::Space(p) => p,
            other => return vec![(self.title_of(other), other.clone())],
        };
        let holds = |base: &Path| same(base, path) || ops::into_itself(&[base.to_path_buf()], path);
        let mut base: Option<PathBuf> = self.drive_of(path).map(|d| d.path.clone());
        for (_, k) in &self.known {
            if holds(k) && base.as_ref().is_none_or(|b| k.as_os_str().len() > b.as_os_str().len()) {
                base = Some(k.clone());
            }
        }
        let base = base.unwrap_or_else(|| path.ancestors().last().unwrap_or(path).to_path_buf());
        let mut crumbs = vec![(self.title_of(&Place::Dir(base.clone())), Place::Dir(base.clone()))];
        let mut at = base.clone();
        for part in path.components().skip(base.components().count()) {
            at.push(part);
            crumbs.push((part.as_os_str().to_string_lossy().into_owned(), Place::Dir(at.clone())));
        }
        crumbs
    }

    fn paint_bar(&mut self, g: &mut Gfx, area: Rect) {
        let t = self.ui.t;
        let mut r = Rect::new(area.x + 10.0, area.y + 5.0, area.w - 20.0, 34.0);
        for (cmd, glyph) in [(Cmd::Back, '\u{E72B}'), (Cmd::Forward, '\u{E72A}'), (Cmd::Up, '\u{E74A}'), (Cmd::Refresh, '\u{E72C}')] {
            let b = r.take_left(34.0);
            let on = self.can(cmd);
            self.ui.icon_button(g, b, glyph, Act::Cmd(cmd), on, false);
            r.take_left(2.0);
        }
        r.take_left(6.0);
        for (glyph, act, on) in [
            ('\u{E712}', Act::Button(BAR_MORE), false),
            ('\u{E8A0}', Act::Cmd(Cmd::Preview), self.s.preview),
            ('\u{E89F}', Act::Cmd(Cmd::Split), self.tab().panes.len() > 1),
            (self.pane().look.view.glyph(), Act::Button(BAR_VIEW), false),
        ] {
            let b = r.take_right(34.0);
            self.ui.icon_button(g, b, glyph, act, true, on);
            r.take_right(2.0);
        }
        r.take_right(4.0);
        let wide = r.w > 560.0;
        let new = r.take_right(if wide { 104.0 } else { 34.0 });
        if wide {
            self.ui.button(g, new, Some('\u{E710}'), "Nouveau", Act::Button(BAR_NEW), crate::ui::Tone::Accent);
        } else {
            self.ui.icon_button(g, new, '\u{E710}', Act::Button(BAR_NEW), true, false);
        }
        r.take_right(8.0);
        // Trop étroit pour deux champs : la recherche se réduit à sa loupe.
        if r.w < 300.0 && self.pane().search.is_none() {
            let b = r.take_right(34.0);
            self.ui.icon_button(g, b, '\u{E721}', Act::SearchBar, true, false);
            r.take_right(4.0);
        } else {
            let search = r.take_right((r.w * 0.30).clamp(130.0f32.min(r.w * 0.6), 270.0));
            r.take_right(8.0);
            self.paint_search_box(g, search);
        }
        self.paint_address(g, r);
        // Chargement en cours : un filet qui court sous la barre.
        let pane = self.pane();
        let busy = pane.loading.is_some_and(|since| self.ui.now - since > 0.18) || pane.search.as_ref().is_some_and(|s| s.running);
        if busy && !self.ui.still {
            let p = (self.ui.now * 0.9).fract() as f32;
            let w = area.w * 0.25;
            let x = -w + (area.w + 2.0 * w) * p;
            g.push_clip(Rect::new(area.x, area.bottom() - 4.0, area.w, 2.0));
            g.gradient(Rect::new(x, area.bottom() - 4.0, w, 2.0), 0.0, t.accent.alpha(0.0), t.accent, false);
            g.pop_clip();
            self.ui.touch(Rect::new(area.x, area.bottom() - 4.0, area.w, 2.0));
        }
    }

    fn paint_address(&mut self, g: &mut Gfx, r: Rect) {
        let t = self.ui.t;
        let act = Act::AddressBar;
        self.ui.zone_as(r, act.clone(), Cursor::Text);
        let editing = self.focus == Focus::Address;
        let glow = self.ui.glow(&act, r);
        g.round(r, 9.0, t.field.mix(t.press, glow * 0.5));
        g.outline(r, 9.0, if editing { 1.6 } else { 1.0 }, if editing { t.accent } else { t.line });
        let place = self.pane().place.clone();
        self.place_icon(g, &place, Rect::new(r.x + 10.0, r.cy() - 9.0, 18.0, 18.0));
        let mut inner = r.inset(8.0, 0.0);
        inner.take_left(26.0);
        if editing {
            self.text_rects[0] = inner;
            let now = self.ui.now;
            self.address.draw(g, &t, inner, Font::Body, true, "Écris ou colle un chemin", now);
            return;
        }
        let crumbs = self.crumbs();
        let last = crumbs.len() - 1;
        let widths: Vec<f32> =
            crumbs.iter().enumerate().map(|(i, c)| g.width(&c.0, if i == last { Font::Strong } else { Font::Body }) + 14.0).collect();
        let chevron = 18.0;
        // Trop long : garder la fin du chemin, la plus utile.
        let mut first = 0;
        let total = |first: usize| widths[first..].iter().sum::<f32>() + (last - first + 1) as f32 * chevron + if first > 0 { 26.0 } else { 0.0 };
        while first < last && total(first) > inner.w {
            first += 1;
        }
        let mut x = inner.x;
        if first > 0 {
            let dots = Rect::new(x, r.y + 4.0, 26.0, r.h - 8.0);
            self.ui.icon_button(g, dots, '\u{E712}', Act::Crumb(first - 1), true, false);
            x += 26.0;
        }
        for i in first..=last {
            let w = widths[i].min(inner.right() - x);
            let c = Rect::new(x, r.y + 4.0, w, r.h - 8.0);
            let act = Act::Crumb(i);
            self.ui.zone(c, act.clone());
            let glow = self.ui.glow(&act, c);
            g.round(c, 6.0, t.press.alpha(glow));
            self.paint_drop(g, c, 6.0);
            let (font, color) = if i == last { (Font::Strong, t.text) } else { (Font::Body, t.soft.mix(t.text, glow)) };
            g.text(&crumbs[i].0, c.inset(7.0, 0.0), font, color, Align::Left);
            x += w;
            if x + chevron > inner.right() || crumbs[i].1.dir().is_none() {
                break;
            }
            let c = Rect::new(x, r.y + 4.0, chevron, r.h - 8.0);
            let act = Act::CrumbMenu(i);
            self.ui.zone(c, act.clone());
            let glow = self.ui.glow(&act, c);
            g.round(c, 6.0, t.press.alpha(glow));
            g.icon('\u{E76C}', c.cx(), c.cy(), Font::IconTiny, t.faint.mix(t.text, glow));
            x += chevron;
        }
    }

    fn paint_search_box(&mut self, g: &mut Gfx, r: Rect) {
        let t = self.ui.t;
        let act = Act::SearchBar;
        self.ui.zone_as(r, act.clone(), Cursor::Text);
        let typing = self.focus == Focus::Search;
        let glow = self.ui.glow(&act, r);
        g.round(r, 9.0, t.field.mix(t.press, glow * 0.5));
        g.outline(r, 9.0, if typing { 1.6 } else { 1.0 }, if typing { t.accent } else { t.line });
        g.icon('\u{E721}', r.x + 18.0, r.cy(), Font::IconSmall, if typing { t.accent } else { t.soft });
        let mut inner = r.inset(10.0, 0.0);
        inner.take_left(22.0);
        let hint = if self.pane().dir().is_some() { "Rechercher ici" } else { "Rechercher partout" };
        let now = self.ui.now;
        let tab = &mut self.tabs[self.tab];
        match &mut tab.panes[tab.active].search {
            Some(s) => {
                let clear = inner.take_right(22.0);
                self.text_rects[1] = inner;
                s.field.draw(g, &t, inner, Font::Body, typing, hint, now);
                let b = Rect::new(clear.x, r.cy() - 11.0, 22.0, 22.0);
                self.ui.icon_button(g, b, '\u{E711}', Act::ClearSearch, true, false);
            }
            None => {
                if inner.w > 170.0 {
                    let keys = inner.take_right(44.0);
                    g.text("Ctrl+F", keys, Font::Caption, t.faint, Align::Right);
                }
                g.text(hint, inner, Font::Body, t.faint, Align::Left);
            }
        }
    }

    // ------------------------------------------------ emplacements

    fn paint_side(&mut self, g: &mut Gfx, area: Rect) {
        let t = self.ui.t;
        let edge = Rect::new(area.right() - 5.0, area.y, 5.0, area.h);
        g.push_clip(area);
        let here = self.pane().place.clone();
        let mut y = area.y + 4.0 - self.side_scroll;
        let x = area.x + 8.0;
        let w = area.w - 16.0;
        let row = if self.s.compact { 28.0 } else { 32.0 };
        let heading = |g: &mut Gfx, y: &mut f32, text: &str| {
            *y += 12.0;
            g.text(text, Rect::new(x + 10.0, *y, w - 20.0, 20.0), Font::SmallStrong, t.faint, Align::Left);
            *y += 24.0;
        };
        for place in [Place::Home, Place::Pc] {
            let label = self.title_of(&place);
            self.side_row(g, Rect::new(x, y, w, row), &place, &label, &here);
            y += row + 2.0;
        }
        heading(g, &mut y, "Dossiers");
        let mut folders: Vec<PathBuf> = self.known.iter().filter(|k| k.0 != Known::Home).map(|k| k.1.clone()).collect();
        folders.extend(self.s.pins.iter().cloned());
        for p in folders {
            let place = Place::Dir(p);
            let label = self.title_of(&place);
            self.side_row(g, Rect::new(x, y, w, row), &place, &label, &here);
            y += row + 2.0;
        }
        let drives = self.drives.clone();
        heading(g, &mut y, "Disques");
        for d in &drives {
            let online = d.online();
            let r = Rect::new(x, y, w, if self.s.compact { 42.0 } else { 48.0 });
            let place = Place::Dir(d.path.clone());
            let act = Act::Drive(place.clone());
            self.ui.zone(r, act.clone());
            if self.ui.shows(r) {
                let glow = self.ui.glow(&act, r);
                let on = here == place;
                if online {
                    let c = t.tint(online_look(d).2);
                    g.gradient(r, 9.0, c.alpha(if on { 0.34 } else { 0.20 + 0.08 * glow }), c.alpha(0.06), false);
                    g.outline(r, 9.0, 1.0, c.alpha(0.55));
                } else if on {
                    g.round(r, 9.0, t.select);
                } else if glow > 0.0 {
                    g.round(r, 9.0, t.hover.alpha(glow));
                }
                self.paint_drop(g, r, 9.0);
                drive_icon(&self.ui, g, &mut self.images, d, Rect::new(r.x + 9.0, r.cy() - 11.0, 22.0, 22.0));
                let mut inner = r.inset(10.0, 0.0);
                inner.take_left(30.0);
                let top = Rect::new(inner.x, r.y + r.h / 2.0 - 19.0, inner.w, 20.0);
                g.text(&d.title(), top, Font::SmallStrong, t.text, Align::Left);
                let low = Rect::new(inner.x, r.y + r.h / 2.0 + 1.0, inner.w, 16.0);
                if online {
                    let (glyph, what, color) = online_look(d);
                    g.icon(glyph, low.x + 5.0, low.cy(), Font::IconTiny, t.tint(color));
                    g.text(what, Rect { x: low.x + 14.0, ..low }, Font::Caption, t.soft, Align::Left);
                } else if d.total > 0 {
                    let free = format!("{} libres", format::size(d.free));
                    let used = d.used();
                    let bar = Rect::new(low.x, low.cy() + 2.0, low.w, 4.0);
                    let grown = self.ui.ease(("disque", d.letter), 0.0, used, 5.0, bar.inset(-2.0, -2.0));
                    let (a, b) = fill_colors(&self.ui, used);
                    g.text(&free, Rect { w: top.w, ..top }, Font::Caption, t.faint, Align::Right);
                    self.ui.meter(g, bar, grown, a, b);
                }
            }
            y += r.h + 4.0;
        }
        if !self.claude.roots.is_empty() || !self.claude.projects.is_empty() {
            heading(g, &mut y, "Claude");
            let mut some: Vec<PathBuf> = self.claude.roots.iter().take(6).cloned().collect();
            some.extend(self.claude.projects.iter().take(8usize.saturating_sub(some.len())).cloned());
            for p in some {
                let place = Place::Dir(p);
                let label = self.title_of(&place);
                self.side_row(g, Rect::new(x, y, w, row), &place, &label, &here);
                y += row + 2.0;
            }
        }
        y += 10.0;
        for place in [Place::Trash] {
            self.side_row(g, Rect::new(x, y, w, row), &place, "Corbeille", &here);
            y += row + 2.0;
        }
        g.pop_clip();
        self.side_height = y + 10.0 + self.side_scroll - area.y;
        self.side_scroll = self.side_scroll.clamp(0.0, (self.side_height - area.h).max(0.0));
        if self.side_hot || matches!(self.hold, Hold::Scroll { id: Scroller::Side, .. }) {
            self.ui.scrollbar(g, Rect { w: area.w - 2.0, ..area }, self.side_scroll, self.side_height, Scroller::Side);
        }
        self.ui.zone_as(edge, Act::SideEdge, Cursor::Width);
        if self.ui.is_hot(&Act::SideEdge) || self.hold == Hold::Side {
            g.round(Rect::new(area.right() - 3.0, area.y + 8.0, 2.0, area.h - 16.0), 1.0, t.accent.alpha(0.7));
        }
    }

    fn side_row(&mut self, g: &mut Gfx, r: Rect, place: &Place, label: &str, here: &Place) {
        let act = Act::Go(place.clone());
        self.ui.zone(r, act.clone());
        if !self.ui.shows(r) {
            return;
        }
        let t = self.ui.t;
        let on = here == place;
        let glow = self.ui.glow(&act, r);
        let v = self.ui.ease(("ici", &act), on as u8 as f32, on as u8 as f32, 22.0, r);
        if v > 0.0 {
            g.round(r, 8.0, t.select.alpha(v));
            let h = 16.0 * v;
            g.round(Rect::new(r.x, r.cy() - h / 2.0, 3.0, h), 1.5, t.accent);
        }
        if glow > 0.0 {
            g.round(r, 8.0, t.hover.alpha(glow));
        }
        self.paint_drop(g, r, 8.0);
        self.place_icon(g, place, Rect::new(r.x + 10.0, r.cy() - 9.0, 18.0, 18.0));
        let mut inner = r.inset(10.0, 0.0);
        inner.take_left(28.0);
        g.text(label, inner, if on { Font::Strong } else { Font::Body }, t.text.alpha(if on { 1.0 } else { 0.88 }), Align::Left);
    }

    // ------------------------------------------------ état

    fn paint_status(&mut self, g: &mut Gfx, area: Rect) {
        let t = self.ui.t;
        let mut r = area;
        r.take_right(10.0);
        let pane = self.pane();
        let list = pane.is_list();
        if list {
            let view = pane.look.view;
            for v in View::ALL.iter().rev() {
                let b = r.take_right(30.0);
                let b = b.centered(26.0, 24.0);
                self.ui.icon_button(g, b, v.glyph(), Act::Cmd(Cmd::View(*v)), true, view == *v);
            }
            if matches!(view, View::Grid | View::Gallery) {
                let z = self.zoom_rect();
                self.ui.zone(z.inset(-8.0, -2.0), Act::Zoom);
                let v = (self.s.zoom - 90.0) / 310.0;
                g.round(Rect::new(z.x, z.cy() - 1.5, z.w, 3.0), 1.5, t.press);
                g.round(Rect::new(z.x, z.cy() - 1.5, z.w * v, 3.0), 1.5, t.accent);
                let grow = self.ui.glow(&Act::Zoom, z.inset(-8.0, -2.0));
                g.circle(z.x + z.w * v, z.cy(), 6.0 + grow, t.accent);
                g.circle(z.x + z.w * v, z.cy(), 2.4, t.on_accent);
                r.take_right(126.0);
            }
        }
        r.take_left(8.0);
        let pane = self.pane();
        let n = pane.order.len();
        let mut text = match (&pane.place, &pane.search) {
            (_, Some(s)) if s.is_blank() => "Écris un nom, ou *.png, >100mo, <2ko…".into(),
            (_, Some(s)) => {
                let seen = s.hunt.as_ref().map_or(0, |h| h.seen.load(Ordering::Relaxed));
                format!("{} · {} examinés", format::plural(n, "résultat", "résultats"), format::count(seen))
            }
            (Place::Dir(_) | Place::Trash, _) if !pane.sieve.is_empty() => {
                let hidden = self.s.hidden || pane.place == Place::Trash;
                let all = pane.list.items.iter().filter(|i| hidden || !i.hidden()).count();
                format!("{} sur {}", format::count(n as u64), format::items(all))
            }
            (Place::Dir(_) | Place::Trash, _) => format::items(n),
            (Place::Space(_), _) => match pane.space.as_ref().and_then(|s| s.survey.as_ref().filter(|_| !s.finished)) {
                Some(s) => format!("Analyse… {} · {} fichiers", format::size(s.bytes.load(Ordering::Relaxed)), format::count(s.files.load(Ordering::Relaxed))),
                None => "Clique sur un bloc pour l'agrandir".into(),
            },
            _ => format::plural(self.drives.len(), "emplacement", "emplacements"),
        };
        if pane.count > 0 {
            text += &format!("   ·   {} sélectionné{}", format::count(pane.count as u64), if pane.count > 1 { "s" } else { "" });
            // Un dossier pas encore pesé n'a pas de taille à annoncer.
            if let Some(size) = Some(pane.selected_size(&self.weights)).filter(|s| *s > 0) {
                text += &format!(" ({})", format::size(size));
            }
        }
        let w = g.width(&text, Font::Small) + 20.0;
        let left = r.take_left(w.min(r.w));
        g.text(&text, left, Font::Small, t.soft, Align::Left);
        // Un filtre oublié ferait croire que des fichiers ont disparu : toujours le dire.
        if !pane.sieve.is_empty() {
            let b = r.take_left(crate::ui::Ui::chip_width(g, "Enlever le filtre", true) + 8.0);
            self.ui.chip(g, b.x, b.cy() - 13.5, "Enlever le filtre", Some(t.accent), Act::Cmd(Cmd::Unfilter), true);
        }
        let pane = self.pane();
        if let Some(d) = pane.dir().and_then(|p| self.drive_of(&p).cloned()).filter(|d| d.total > 0 && r.w > 150.0) {
            g.text(&format!("{} libres sur {}", format::size(d.free), d.name), Rect { w: r.w - 12.0, ..r }, Font::Small, t.faint, Align::Right);
        }
    }

    /// Filtres proposés sous la barre pendant une recherche.
    pub fn paint_chips(&mut self, g: &mut Gfx, p: usize, r: Rect) {
        let t = self.ui.t;
        let pane = &self.tab().panes[p];
        let in_dir = pane.dir().is_some();
        let Some(s) = &pane.search else { return };
        // (texte, pastille, numéro, actif, début de groupe)
        let mut chips: Vec<(&str, Option<Color>, u8, bool, bool)> = Vec::new();
        if in_dir {
            chips.push(("Ici", None, 0, !s.everywhere, false));
            chips.push(("Partout", None, 2, s.everywhere, false));
        }
        chips.push(("Dans le texte", None, 1, s.inside, in_dir));
        for (i, k) in Kind::ALL.into_iter().enumerate().filter(|k| k.1 != Kind::Other) {
            chips.push((k.plural(), Some(t.tint(k.color())), 10 + i as u8, s.kind == Some(k), i == 0));
        }
        for (i, (v, label)) in Since::ALL.into_iter().enumerate() {
            chips.push((label, None, 30 + i as u8, s.since == Some(v), i == 0));
        }
        let (left, mut x, mut row) = (r.x + 14.0, r.x + 14.0, 0u8);
        g.push_clip(r);
        for (label, dot, id, on, group) in chips {
            let w = crate::ui::Ui::chip_width(g, label, dot.is_some());
            x += if group && x > left { 9.0 } else { 0.0 };
            if x + w > r.right() - 12.0 && x > left {
                x = left;
                row += 1;
            }
            self.ui.chip(g, x, r.y + 8.0 + row as f32 * CHIPS, label, dot, Act::Chip(id), on);
            x += w + 6.0;
        }
        g.pop_clip();
        // Le nombre de rangées dépend de la largeur : réserver la bonne place.
        if self.chip_rows != row + 1 {
            self.chip_rows = row + 1;
            self.redraw();
        }
    }

    /// Bandeau de la corbeille : ce qu'elle pèse, tout restaurer, vider.
    pub fn paint_trash_bar(&mut self, g: &mut Gfx, p: usize, r: Rect) {
        let t = self.ui.t;
        let pane = &self.tab().panes[p];
        let size: u64 = pane.trash.iter().map(|i| i.size).sum();
        let text = format!("{} · {}", format::plural(pane.trash.len(), "élément jeté", "éléments jetés"), format::size(size));
        let mut inner = r.inset(16.0, 9.0);
        for (cmd, label, tone) in [(Cmd::EmptyTrash, "Vider", crate::ui::Tone::Danger), (Cmd::RestoreAll, "Tout restaurer", crate::ui::Tone::Plain)] {
            let w = self.ui.button_width(g, Some(' '), label);
            let b = inner.take_right(w);
            self.ui.button(g, b, Some(cmd.info().glyph), label, Act::Cmd(cmd), tone);
            inner.take_right(8.0);
        }
        g.text(&text, inner, Font::Body, t.soft, Align::Left);
    }

    pub fn press_chip(&mut self, n: u8) {
        let Some(s) = &mut self.pane_mut().search else { return };
        match n {
            0 | 2 => s.everywhere = n == 2,
            1 => s.inside = !s.inside,
            30.. => {
                let v = Since::ALL[(n - 30) as usize].0;
                s.since = if s.since == Some(v) { None } else { Some(v) };
            }
            _ => {
                let k = Kind::ALL[(n - 10) as usize];
                s.kind = if s.kind == Some(k) { None } else { Some(k) };
            }
        }
        self.search_changed(0.0);
        self.tick();
    }

    // ------------------------------------------------ cartes flottantes

    fn paint_floating(&mut self, g: &mut Gfx, area: Rect) {
        let t = self.ui.t;
        let bar = self.paint_actions(g);
        let now = self.now();
        let w = 336f32.min(area.w - 24.0);
        let x = area.right() - w - 14.0;
        // Sans la place d'être côte à côte, les cartes se posent au-dessus de la barre d'actions.
        let lift = if bar.is_some_and(|b| b.right() > x - 8.0) { 56.0 } else { 0.0 };
        let lift = if self.jobs.is_empty() && self.toasts.is_empty() {
            0.0
        } else {
            self.ui.ease("cartes", lift, lift, 18.0, Rect::new(area.x, area.bottom() - 420.0, area.w, 420.0).clip(&area))
        };
        let mut y = area.bottom() - 14.0 - lift;
        for i in (0..self.jobs.len()).rev() {
            let (id, p, since) = (self.jobs[i].id, self.jobs[i].progress.clone(), self.jobs[i].since);
            // Une opération éclair ne mérite pas de carte.
            if now - since < 0.35 {
                continue;
            }
            let r = Rect::new(x, y - 98.0, w, 98.0);
            y -= 108.0;
            self.ui.zone(r, Act::Wall);
            g.shadow(r, 12.0, 16.0, 0.42 * self.ui.t.shade);
            g.round(r, 12.0, t.raised);
            g.outline(r, 12.0, 1.0, t.line);
            let mut inner = r.inset(16.0, 12.0);
            let mut head = inner.take_top(24.0);
            let stop = head.take_right(26.0);
            self.ui.icon_button(g, stop.centered(26.0, 26.0), '\u{E711}', Act::Cancel(id), true, false);
            let pause = head.take_right(28.0);
            let paused = p.is_paused();
            self.ui.icon_button(g, pause.centered(26.0, 26.0), if paused { '\u{E768}' } else { '\u{E769}' }, Act::Pause(id), true, paused);
            let ratio = p.ratio();
            let known = p.total.load(Ordering::Relaxed) > 0;
            let (item, items) = (p.items.load(Ordering::Relaxed), p.items_total.load(Ordering::Relaxed));
            let title = if known || items > 0 { format!("{} · {} %", p.title, (ratio * 100.0) as u32) } else { p.title.to_owned() };
            g.text(&title, head, Font::Strong, t.text, Align::Left);
            g.text(&p.current(), inner.take_top(18.0), Font::Small, t.soft, Align::Left);
            inner.take_top(6.0);
            let bar = inner.take_top(6.0);
            let shown = self.ui.ease(("copie", id), 0.0, ratio, 8.0, r);
            self.ui.meter(g, bar, shown, t.accent, t.accent.mix(rgb(0x57d3ff), 0.6));
            inner.take_top(4.0);
            let (done, total) = (p.done.load(Ordering::Relaxed), p.total.load(Ordering::Relaxed));
            let spent = p.started.elapsed().as_secs_f64();
            let detail = if paused {
                "En pause".into()
            } else if known && spent > 0.3 && done > 0 {
                let speed = done as f64 / spent;
                format!("{}/s · {}", format::size(speed as u64), format::remaining((total - done.min(total)) as f64 / speed))
            } else if !known && items > 1 {
                format!("{} sur {}", format::count(item.min(items)), format::count(items))
            } else {
                "Préparation…".into()
            };
            g.text(&detail, inner, Font::Caption, t.faint, Align::Left);
        }
        for i in (0..self.toasts.len()).rev() {
            let toast = &self.toasts[i];
            let (id, bad, undo, glyph) = (toast.id, toast.bad, toast.undo, toast.glyph);
            let text: Vec<u16> = toast.text.encode_utf16().collect();
            let wide = g.width16(&text, Font::Body);
            let button = if undo { 86.0 } else { 0.0 };
            let tw = (wide + 58.0 + button).clamp(160.0, w.max(300.0));
            let lines = (wide / (tw - 56.0 - button)).ceil().clamp(1.0, 4.0);
            let h = 26.0 + lines * 19.0;
            let shown = self.ui.ease(("message", id), 0.0, 1.0, 14.0, Rect::new(area.x, y - h - 30.0, area.w, h + 60.0));
            let r = Rect::new(area.right() - tw - 14.0, y - h + (1.0 - shown) * 18.0, tw, h);
            y -= h + 10.0;
            g.fade = shown;
            self.ui.zone(r, Act::Toast);
            g.shadow(r, 11.0, 14.0, 0.36 * self.ui.t.shade);
            g.round(r, 11.0, t.raised);
            let c = if bad { t.danger } else { t.accent };
            g.outline(r, 11.0, 1.0, if bad { c.alpha(0.6) } else { t.line });
            g.icon(glyph, r.x + 23.0, r.cy(), Font::Icon, c);
            let mut inner = r.inset(14.0, 13.0);
            inner.take_left(28.0);
            if undo {
                let b = inner.take_right(button - 6.0);
                self.ui.button(g, b.centered(78.0, 28.0), None, "Annuler", Act::Cmd(Cmd::Undo), crate::ui::Tone::Plain);
                inner.take_right(6.0);
            }
            if lines <= 1.0 {
                g.text16(&text, inner, Font::Body, t.text, Align::Left);
            } else {
                g.paragraph(&text, inner, Font::Body, t.text, Align::Left);
            }
            g.fade = 1.0;
        }
    }

    /// Barre d'actions qui apparaît sous la sélection. Retourne sa place.
    fn paint_actions(&mut self, g: &mut Gfx) -> Option<Rect> {
        let t = self.ui.t;
        let active = self.tab().active;
        let area = self.pane_rect(active);
        let count = self.pane().count;
        let show = count > 0 && self.pane().is_list() && matches!(self.hold, Hold::None | Hold::Item { .. }) && area.w > 330.0;
        let band = Rect::new(area.x, area.bottom() - 78.0, area.w, 78.0);
        let v = self.ui.ease("actions", 0.0, show as u8 as f32, 20.0, band);
        if v < 0.02 {
            return None;
        }
        let trash = self.pane().place == Place::Trash && self.pane().search.is_none();
        let one = count == 1;
        let archive = one && self.pane().focus.and_then(|f| self.pane().item(f)).is_some_and(crate::tasks::is_archive);
        let mut cmds: Vec<Cmd> = if trash {
            vec![Cmd::Restore, Cmd::Erase]
        } else {
            vec![Cmd::Copy, Cmd::Cut, Cmd::Rename, if archive { Cmd::Extract } else { Cmd::Compress }, Cmd::Recycle]
        };
        if self.pane().search.is_some() {
            cmds.insert(0, Cmd::ShowInFolder);
        }
        let label = format!("{}", format::count(count.max(1) as u64));
        let lw = (g.width(&label, Font::Strong) + 24.0).max(34.0);
        let w = lw + cmds.len() as f32 * 40.0 + 40.0 + 14.0;
        let r = Rect::new(area.cx() - w / 2.0, area.bottom() - 58.0 + (1.0 - v) * 22.0, w, 44.0);
        g.fade = v;
        self.ui.zone(r, Act::Wall);
        g.shadow(r, 22.0, 14.0, 0.40 * self.ui.t.shade);
        g.round(r, 22.0, t.raised);
        g.outline(r, 22.0, 1.0, t.line);
        let mut inner = r.inset(7.0, 5.0);
        let badge = inner.take_left(lw - 6.0);
        g.round(badge.inset(0.0, 3.0), 14.0, t.accent);
        g.text(&label, badge, Font::Strong, t.on_accent, Align::Center);
        inner.take_left(6.0);
        for c in cmds {
            let b = inner.take_left(40.0).centered(36.0, 34.0);
            self.ui.icon_button(g, b, c.info().glyph, Act::Cmd(c), show, false);
        }
        g.vline(inner.x + 1.0, r.y + 12.0, r.h - 24.0, t.line);
        inner.take_left(4.0);
        self.ui.icon_button(g, inner.take_left(36.0).centered(36.0, 34.0), '\u{E712}', Act::Button(BAR_ITEM), show, false);
        g.fade = 1.0;
        show.then_some(r)
    }

    // ------------------------------------------------ bulle d'aide

    pub fn has_tip(&self, act: &Act) -> bool {
        self.tip(act).is_some()
    }

    fn tip(&self, act: &Act) -> Option<String> {
        let keys = |c: Cmd| {
            let i = c.info();
            if i.keys.is_empty() { i.label.to_owned() } else { format!("{}   {}", i.label, i.keys) }
        };
        Some(match act {
            Act::Cmd(c) if self.over.is_none() => keys(*c),
            Act::Button(BAR_VIEW) => "Affichage et tri".into(),
            Act::Button(BAR_NEW) => "Créer un dossier ou un fichier".into(),
            Act::Button(BAR_MORE) => "Plus : réglages, palette, raccourcis".into(),
            Act::Button(BAR_ITEM) => "Toutes les actions".into(),
            Act::Go(Place::Dir(p)) => p.display().to_string(),
            Act::Drive(Place::Dir(p)) => {
                let d = self.drives.iter().find(|d| same(&d.path, p))?;
                if d.total == 0 { p.display().to_string() } else { format!("{} utilisés sur {}", format::size(d.total - d.free), format::size(d.total)) }
            }
            Act::Tab(i) => match &self.tabs.get(*i)?.panes[0].place {
                Place::Dir(p) => p.display().to_string(),
                _ => return None,
            },
            Act::Recent(p) => p.display().to_string(),
            Act::Item(p, at) => {
                let pane = self.tab().panes.get(*p)?;
                let it = pane.item(*at)?;
                let mut text = String::from_utf16_lossy(pane.name(*at));
                if it.is_dir() {
                    if let Some(w) = self.weights.get(&pane.path(*at)?) {
                        text += &if w.files + w.dirs == 0 { "\nDossier vide".into() } else { format!("\n{} · {}", format::size(w.bytes), holds(w)) };
                    }
                } else {
                    text += &format!("\n{}", format::size(it.size));
                }
                text + &format!("\nModifié {}", format::ago(it.modified, format::now()))
            }
            Act::Block(i) => {
                let m = &self.pane().space.as_ref()?.map;
                let n = m.nodes.get(*i as usize)?;
                let part = n.size as f64 * 100.0 / m.nodes[0].size.max(1) as f64;
                let name = if m.is_group(*i) { format!("{} petits fichiers", format::count(n.files as u64)) } else { m.path(*i).display().to_string() };
                format!("{name}\n{} · {} %", format::size(n.size), format!("{part:.1}").replace('.', ","))
            }
            _ => return None,
        })
    }

    fn paint_tip(&mut self, g: &mut Gfx) {
        let t = self.ui.t;
        let Some(text) = self.ui.hot.clone().and_then(|a| self.tip(&a)) else { return };
        let (mx, my) = self.ui.mouse;
        let lines: Vec<&str> = text.lines().collect();
        let w = lines.iter().map(|l| g.width(l, Font::Small)).fold(0.0, f32::max).min(460.0) + 22.0;
        let h = lines.len() as f32 * 18.0 + 12.0;
        let mut r = Rect::new((mx + 12.0).min(self.size.0 - w - 8.0).max(6.0), my + 20.0, w, h);
        if r.bottom() > self.size.1 - 6.0 {
            r.y = my - h - 8.0;
        }
        g.shadow(r, 8.0, 8.0, 0.30 * self.ui.t.shade);
        g.round(r, 8.0, t.raised);
        g.outline(r, 8.0, 1.0, t.line);
        let mut inner = r.inset(11.0, 6.0);
        for (i, l) in lines.iter().enumerate() {
            g.text(l, inner.take_top(18.0), Font::Small, if i == 0 { t.text } else { t.soft }, Align::Left);
        }
    }
}

/// « 12 fichiers, 3 dossiers ».
pub fn holds(w: &crate::tasks::Weight) -> String {
    let files = format::plural(w.files as usize, "fichier", "fichiers");
    if w.dirs == 0 { files } else { format!("{files}, {}", format::plural(w.dirs as usize, "dossier", "dossiers")) }
}

pub const BAR_NEW: u8 = 200;
pub const BAR_VIEW: u8 = 201;
pub const BAR_MORE: u8 = 202;
pub const BAR_ITEM: u8 = 203;

/// Pointe une couleur vers une teinte stable, dérivée d'un nom.
pub fn hue(i: usize) -> u32 {
    theme::FOLDERS[[5, 4, 6, 1, 7, 3, 0, 2][i % 8]].1
}
