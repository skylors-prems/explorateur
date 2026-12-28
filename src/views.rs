//! Dessin du contenu d'un volet : lignes, vignettes, galerie, et volet d'aperçu.

use crate::app::{App, Focus};
use crate::cmd::{Cmd, Place};
use crate::format;
use crate::gfx::{Align, Color, Font, Gfx, Rect, Shade, rgb, rgba};
use crate::images::Key;
use crate::kind;
use crate::listing::{Item, Sort, fold_wide};
use crate::paint::{Look, draw_fit, item_icon};
use crate::preview::{Body, Tone};
use crate::settings::View;
use crate::theme;
use crate::ui::{Act, Cursor, Scroller, Tone as ButtonTone};
use std::path::PathBuf;

/// Largeurs des colonnes affichées, de droite à gauche.
struct Columns {
    size: f32,
    kind: f32,
    date: f32,
    folder: f32,
}

/// Un nom sans son extension, si l'utilisateur les a masquées.
fn shown_name<'a>(name: &'a [u16], item: &Item, extensions: bool) -> &'a [u16] {
    if extensions || item.is_dir() || item.ext == 0 {
        return name;
    }
    match name.iter().rposition(|&c| c == b'.' as u16) {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

struct Cell {
    at: usize,
    r: Rect,
    item: Item,
    path: PathBuf,
    name: Vec<u16>,
    chosen: bool,
    focused: bool,
    opacity: f32,
}

impl App {
    pub fn paint_pane(&mut self, g: &mut Gfx, p: usize) {
        let t = self.ui.t;
        let whole = self.pane_rect(p);
        let two = self.tab().panes.len() > 1;
        let active = self.tab().active == p;
        g.round(whole, 11.0, t.card);
        g.outline(whole, 11.0, 1.0, if two && active { t.accent.alpha(0.55) } else { t.line });
        // Tout le volet accepte un clic dans le vide.
        self.ui.zone(whole, Act::Empty(p));
        let (chips, header, body) = self.parts(self.tab, p);
        if chips.h > 0.0 {
            if self.tab().panes[p].search.is_some() { self.paint_chips(g, p, chips) } else { self.paint_trash_bar(g, p, chips) }
        }
        let s = &self.s;
        let pane = &mut self.tabs[self.tab].panes[p];
        let is_list = pane.is_list();
        if is_list {
            pane.lay(body.w, s);
        }
        if let Some(at) = pane.reveal_later.take() {
            pane.reveal(at, body.h);
            if pane.loading.is_none() && (pane.goal - pane.scroll).abs() > body.h {
                pane.scroll = pane.goal;
            }
        }
        pane.clamp(body.h);
        // Défilement fluide vers la position voulue.
        let (goal, scroll) = (pane.goal, pane.scroll);
        let far = (goal - scroll).abs() > body.h * 3.0;
        if far || self.ui.still {
            pane.scroll = goal;
        } else if (goal - scroll).abs() > 0.4 {
            pane.scroll += (goal - scroll) * (1.0 - (-self.ui.step() * 20.0).exp());
            self.ui.touch(whole);
        } else {
            pane.scroll = goal;
        }
        // Le contenu arrive en fondu, avec un léger glissement.
        let age = ((self.ui.now - pane.born) / 0.16).clamp(0.0, 1.0) as f32;
        let age = if self.ui.still { 1.0 } else { age };
        if age < 1.0 {
            self.ui.touch(whole);
        }
        let ease = 1.0 - (1.0 - age) * (1.0 - age);
        g.push_clip(whole.inset(1.0, 1.0));
        g.fade = 0.25 + 0.75 * ease;
        if header.h > 0.0 {
            self.paint_header(g, p, header);
        }
        g.push_clip(body);
        let lift = body.shift(0.0, (1.0 - ease) * 7.0);
        if is_list {
            self.paint_items(g, p, lift);
        } else {
            match self.tab().panes[p].place.clone() {
                Place::Home => self.paint_home(g, p, lift),
                Place::Pc => self.paint_pc(g, p, lift),
                Place::Space(_) => self.paint_space(g, p, body),
                _ => {}
            }
        }
        g.fade = 1.0;
        g.pop_clip();
        g.pop_clip();
        let pane = &self.tab().panes[p];
        let (scroll, height) = (pane.scroll, pane.layout.height);
        self.ui.scrollbar(g, body, scroll, height, Scroller::Pane(p));
        if let Some(b) = self.band(p) {
            let b = b.shift(body.x, body.y - scroll).clip(&body);
            g.fill(b, t.accent.alpha(0.14));
            g.outline(b, 0.0, 1.0, t.accent.alpha(0.8));
        }
        self.paint_drop(g, whole, 11.0);
    }

    fn columns(&self, p: usize, w: f32) -> Columns {
        let [date, kind, size] = self.s.columns;
        let far = self.tab().panes[p].scattered();
        let mut c = Columns { size, kind, date, folder: if far { (w * 0.30).clamp(120.0, 460.0) } else { 0.0 } };
        // Dans un volet étroit, garder la place du nom.
        let used = |c: &Columns| c.size + c.kind + c.date + c.folder;
        for drop in [|c: &mut Columns| c.kind = 0.0, |c: &mut Columns| c.date = 0.0, |c: &mut Columns| c.folder = 0.0] {
            if w - used(&c) < 210.0 {
                drop(&mut c);
            }
        }
        c
    }

    fn paint_header(&mut self, g: &mut Gfx, p: usize, r: Rect) {
        let t = self.ui.t;
        let c = self.columns(p, r.w);
        let look = self.tab().panes[p].look;
        let trash = self.tab().panes[p].place == Place::Trash;
        g.hline(r.x + 1.0, r.bottom() - 1.0, r.w - 2.0, t.line);
        let mut left = r.inset(8.0, 0.0);
        let column = |app: &mut App, g: &mut Gfx, area: Rect, label: &str, sort: Option<Sort>, edge: Option<usize>, right: bool| {
            let on = sort == Some(look.sort);
            let c = if on { t.text } else { t.soft };
            let mut inner = area.inset(10.0, 0.0);
            if let Some(s) = sort {
                let act = Act::Header(p, s);
                app.ui.zone(area, act.clone());
                let glow = app.ui.glow(&act, area);
                // Le bouton de filtre apparaît au survol, et reste si le filtre sert.
                let x = if right { area.x + 6.0 } else { area.right() - 30.0 };
                let b = Rect::new(x, area.cy() - 11.0, 24.0, 22.0);
                let (filter, active) = (Act::Filter(p, s), app.tab().panes[p].sieve.on(s));
                app.ui.zone(b, filter.clone());
                let near = app.ui.glow(&filter, b);
                g.round(area.inset(1.0, 4.0), 6.0, t.hover.alpha(glow.max(near)));
                g.round(b, 6.0, t.press.alpha(near));
                if active {
                    g.icon('\u{E71C}', b.cx(), b.cy(), Font::IconSmall, t.accent);
                } else if glow.max(near) > 0.0 {
                    g.icon('\u{E70D}', b.cx(), b.cy(), Font::IconTiny, t.soft.mix(t.text, near).alpha(glow.max(near)));
                }
                if !right && (active || glow.max(near) > 0.0) {
                    inner.w -= 22.0;
                }
            }
            if on {
                let w = g.width(label, Font::SmallStrong);
                let glyph = if look.ascending { '\u{E70E}' } else { '\u{E70D}' };
                let x = if right { inner.right() - w - 10.0 } else { (inner.x + w + 11.0).min(inner.right()) };
                g.icon(glyph, x, inner.cy(), Font::IconTiny, t.accent);
            }
            if right {
                inner.w -= 6.0;
            }
            g.text(label, inner, if on { Font::SmallStrong } else { Font::Small }, c, if right { Align::Right } else { Align::Left });
            if let Some(i) = edge {
                let e = Rect::new(area.x - 4.0, area.y, 8.0, area.h);
                let act = Act::HeaderEdge(i);
                app.ui.zone_as(e, act.clone(), Cursor::Width);
                let glow = app.ui.glow(&act, e);
                g.vline(area.x, area.y + 9.0, area.h - 18.0, t.line.mix(t.accent, glow));
            }
        };
        if c.size > 0.0 {
            let a = left.take_right(c.size);
            column(self, g, a, "Taille", Some(Sort::Size), Some(2), true);
        }
        if c.kind > 0.0 {
            let a = left.take_right(c.kind);
            column(self, g, a, "Type", Some(Sort::Kind), Some(1), false);
        }
        if c.date > 0.0 {
            let a = left.take_right(c.date);
            column(self, g, a, if trash { "Supprimé" } else { "Modifié" }, Some(Sort::Date), Some(0), false);
        }
        if c.folder > 0.0 {
            let a = left.take_right(c.folder);
            column(self, g, a, if trash { "Emplacement d'origine" } else { "Dossier" }, None, None, false);
        }
        column(self, g, left, "Nom", Some(Sort::Name), None, false);
    }

    /// Message centré quand il n'y a rien à montrer.
    fn paint_empty(&mut self, g: &mut Gfx, r: Rect, glyph: char, title: &str, detail: &str) -> Rect {
        let t = self.ui.t;
        let y = r.y + (r.h * 0.40).max(80.0);
        g.circle(r.cx(), y - 46.0, 46.0, t.field.mix(t.accent.alpha(0.16), 0.7));
        g.icon(glyph, r.cx(), y - 46.0, Font::IconHuge, t.accent.alpha(0.0));
        g.icon(glyph, r.cx(), y - 46.0, Font::IconBig, t.accent);
        g.text(title, Rect::new(r.x + 20.0, y + 14.0, r.w - 40.0, 28.0), Font::Title, t.text, Align::Center);
        let text: Vec<u16> = detail.encode_utf16().collect();
        let w = (r.w - 40.0).min(460.0);
        g.paragraph(&text, Rect::new(r.cx() - w / 2.0, y + 44.0, w, 60.0), Font::Body, t.soft, Align::Center);
        Rect::new(r.cx() - 80.0, y + 84.0, 160.0, 34.0)
    }

    fn paint_items(&mut self, g: &mut Gfx, p: usize, body: Rect) {
        let view = self.view_of(p, self.tab);
        let pane = &self.tab().panes[p];
        if let Some(e) = pane.error.clone() {
            let b = self.paint_empty(g, body, '\u{E783}', "Impossible d'ouvrir ce dossier", &e);
            return self.ui.button(g, b, Some('\u{E72C}'), "Réessayer", Act::Cmd(Cmd::Refresh), ButtonTone::Plain);
        }
        if pane.order.is_empty() && pane.loading.is_none() {
            let search = pane.search.as_ref();
            if search.is_some_and(|s| s.running) {
                let c = self.ui.t.accent;
                g.spinner(body.cx(), body.y + body.h * 0.36, 17.0, self.ui.now, c);
                self.ui.touch(body);
            } else if let Some(s) = search {
                if s.is_blank() {
                    self.paint_empty(g, body, '\u{E721}', "Que cherches-tu ?", "Un nom suffit, sans accents ni majuscules. Essaie aussi *.png, >100mo ou les filtres ci-dessus.");
                } else {
                    self.paint_empty(g, body, '\u{E721}', "Aucun résultat", "Élargis la recherche avec « Partout », ou retire un filtre.");
                }
            } else if !pane.sieve.is_empty() && !pane.list.is_empty() {
                let b = self.paint_empty(g, body, '\u{E71C}', "Rien avec ce filtre", "Aucun élément ne correspond aux cases cochées.");
                self.ui.button(g, b, Some('\u{E711}'), "Tout afficher", Act::Cmd(Cmd::Unfilter), ButtonTone::Plain);
            } else if pane.place == Place::Trash {
                self.paint_empty(g, body, '\u{E74D}', "La corbeille est vide", "Ce que tu supprimes arrive ici et peut être restauré.");
            } else {
                let hidden = pane.list.len();
                let detail = if hidden > 0 {
                    format!("{} : Ctrl+H pour les voir.", format::plural(hidden, "élément caché", "éléments cachés"))
                } else {
                    "Glisse des fichiers ici, ou crée un dossier avec Ctrl+Maj+N.".into()
                };
                self.paint_empty(g, body, '\u{E8B7}', "Ce dossier est vide", &detail);
            }
            return;
        }
        let scroll = pane.scroll;
        let shown = Rect::new(0.0, scroll, body.w, body.h);
        // Titres des groupes.
        let heads: Vec<(String, usize, Rect)> = pane
            .layout
            .sections
            .iter()
            .filter(|s| s.head > 0.0)
            .map(|s| (s.title.clone(), s.len, Rect::new(body.x + 18.0, body.y + s.y - scroll, body.w - 36.0, s.head)))
            .filter(|h| h.2.meets(&body))
            .collect();
        for (title, n, r) in heads {
            let t = self.ui.t;
            let line = Rect { y: r.y + 6.0, h: r.h - 8.0, ..r };
            let w = g.width(&title, Font::Strong);
            g.text(&title, line, Font::Strong, t.text, Align::Left);
            g.text(&format::count(n as u64), Rect { x: line.x + w + 10.0, ..line }, Font::Small, t.faint, Align::Left);
        }
        let highlight = self.tab().panes[p].filter_text();
        let mut dirs = Vec::new();
        for at in self.tab().panes[p].layout.touching(shown) {
            let pane = &self.tab().panes[p];
            let r = pane.layout.rect(at).shift(body.x, body.y - scroll);
            let act = Act::Item(p, at);
            self.ui.zone(r.clip(&body), act.clone());
            let pane = &self.tab().panes[p];
            let (Some(item), Some(path)) = (pane.item(at).copied(), pane.path(at)) else { continue };
            if item.is_dir() && view == View::Details && !item.link && !item.remote() {
                dirs.push(path.clone());
            }
            if !self.ui.shows(r) {
                continue;
            }
            let faded = self.cut.contains(&path);
            let cell = Cell {
                at,
                r,
                item,
                name: shown_name(pane.name(at), &item, self.s.extensions).to_vec(),
                chosen: pane.is_chosen(at),
                focused: pane.focus == Some(at) && self.focus == Focus::List && self.tab().active == p,
                opacity: if faded { 0.42 } else if item.hidden() { 0.62 } else { 1.0 },
                path,
            };
            match view {
                View::Details => self.paint_row(g, p, &cell, &highlight),
                View::List => self.paint_line(g, &cell, &highlight),
                View::Grid => self.paint_tile(g, &cell),
                View::Gallery if item.kind.is_visual() => self.paint_photo(g, &cell),
                View::Gallery => self.paint_line(g, &cell, &highlight),
            }
        }
        if p == self.tab().active && view == View::Details && self.tab().panes[p].place != Place::Trash {
            // Le tri par taille a besoin de tous les dossiers, pas seulement de ceux qu'on voit.
            if self.tab().panes[p].look.sort == Sort::Size && self.tab().panes[p].search.is_none() {
                let pane = &self.tab().panes[p];
                dirs = (0..pane.order.len()).filter(|&i| pane.item(i).is_some_and(|x| x.is_dir() && !x.link && !x.remote())).filter_map(|i| pane.path(i)).collect();
            }
            self.want_weights(dirs);
        }
    }

    fn cell_look<'a>(&self, c: &'a Cell) -> Look<'a> {
        let dir = c.item.is_dir();
        Look {
            item: &c.item,
            path: &c.path,
            color: if dir { self.folder_color(&c.path) } else { 0 },
            claude: dir && self.claude.contains(&c.path),
            opacity: c.opacity,
        }
    }

    /// Fond d'un élément selon le survol et la sélection.
    fn paint_state(&mut self, g: &mut Gfx, act: &Act, c: &Cell, radius: f32) -> f32 {
        let t = self.ui.t;
        let glow = self.ui.glow(act, c.r);
        if c.chosen {
            g.round(c.r, radius, t.select);
            if glow > 0.0 {
                g.round(c.r, radius, t.hover.alpha(glow * 0.6));
            }
        } else if glow > 0.0 {
            g.round(c.r, radius, t.hover.alpha(glow));
        }
        if c.focused && (!c.chosen || self.pane().count > 1) {
            g.outline(c.r, radius, 1.0, t.accent.alpha(0.6));
        }
        self.paint_drop(g, c.r, radius);
        glow
    }

    /// Le nom, avec ce qui est cherché surligné, ou le champ de renommage.
    fn paint_name(&mut self, g: &mut Gfx, c: &Cell, r: Rect, font: Font, align: Align, highlight: &[char]) {
        let t = self.ui.t;
        if self.rename.as_ref().is_some_and(|n| n.path == c.path) {
            return self.paint_rename(g, r);
        }
        if !highlight.is_empty() && align == Align::Left {
            let mut folded = Vec::new();
            fold_wide(&c.name, &mut folded);
            // Repérer la position dans le texte d'origine n'a de sens que si rien n'a changé de longueur.
            if folded.len() == c.name.len()
                && let Some(i) = folded.windows(highlight.len()).position(|w| w == highlight)
            {
                let (a, b) = (g.width16(&c.name[..i], font), g.width16(&c.name[..i + highlight.len()], font));
                if a < r.w {
                    g.round(Rect::new(r.x + a - 1.0, r.cy() - 9.0, (b - a + 2.0).min(r.w - a), 18.0), 4.0, t.accent.alpha(0.32));
                }
            }
        }
        g.text16(&c.name, r, font, t.text.alpha(c.opacity), align);
    }

    fn paint_rename(&mut self, g: &mut Gfx, r: Rect) {
        let t = self.ui.t;
        let now = self.ui.now;
        let Some(n) = &mut self.rename else { return };
        let want = g.width16(&n.field.text, Font::Body) + 30.0;
        let b = Rect::new(r.x - 7.0, r.cy() - 14.0, want.clamp(140.0, (r.w + 14.0).max(140.0)), 28.0);
        let bad = n.error.is_some();
        g.round(b, 7.0, if t.dark { rgb(0x0d0f15) } else { rgb(0xffffff) });
        g.outline(b, 7.0, 1.6, if bad { t.danger } else { t.accent });
        let inner = b.inset(7.0, 0.0);
        n.field.draw(g, &t, inner, Font::Body, true, "Nom", now);
        self.text_rects[2] = inner;
        self.ui.zone_as(b, Act::Input(2), Cursor::Text);
    }

    fn paint_row(&mut self, g: &mut Gfx, p: usize, c: &Cell, highlight: &[char]) {
        let t = self.ui.t;
        self.paint_state(g, &Act::Item(p, c.at), c, 7.0);
        let cols = self.columns(p, self.body(self.tab, p).w);
        let mut r = c.r;
        let icon = if c.r.h > 30.0 { 22.0 } else { 18.0 };
        let look = self.cell_look(c);
        item_icon(&mut self.ui, g, &mut self.images, &look, Rect::new(r.x + 10.0, r.cy() - icon / 2.0, icon, icon));
        let soft = t.soft.alpha(c.opacity);
        if cols.size > 0.0 {
            let a = r.take_right(cols.size).inset(10.0, 0.0);
            let weight = if c.item.is_dir() { self.weights.get(&c.path) } else { None };
            let size = if c.item.is_dir() { weight.map(|w| w.bytes).or(Some(c.item.size).filter(|s| *s > 0)) } else { Some(c.item.size) };
            match size {
                Some(0) if weight.is_some_and(|w| w.files + w.dirs == 0) => g.text("Vide", a, Font::Small, t.faint, Align::Right),
                Some(s) => {
                    // Fine barre proportionnelle au plus gros élément du dossier.
                    let part = s as f32 / self.heaviest(p).max(1) as f32;
                    if part > 0.012 && self.s.folder_sizes {
                        let w = (a.w * part).max(2.0);
                        g.round(Rect::new(a.right() - w, c.r.bottom() - 5.0, w, 2.0), 1.0, t.accent.alpha(0.55));
                    }
                    g.text(&format::size(s), a, Font::Small, soft, Align::Right);
                }
                None if self.s.folder_sizes && !c.item.link && !c.item.remote() && self.tab().panes[p].place != Place::Trash && !self.in_vault(&c.path) => {
                    g.text("…", a, Font::Small, t.faint, Align::Right);
                }
                None => {}
            }
        }
        if cols.kind > 0.0 {
            let a = r.take_right(cols.kind).inset(10.0, 0.0);
            g.text(&c.item.label(), a, Font::Small, soft, Align::Left);
        }
        if cols.date > 0.0 {
            let a = r.take_right(cols.date).inset(10.0, 0.0);
            g.text(&format::date(c.item.modified, format::now()), a, Font::Small, soft, Align::Left);
        }
        if cols.folder > 0.0 {
            let a = r.take_right(cols.folder).inset(10.0, 0.0);
            let pane = &self.tab().panes[p];
            let dir = &pane.list.dirs[c.item.dir as usize];
            let text = match pane.dir().filter(|_| pane.search.is_some()).and_then(|b| dir.strip_prefix(b).ok().map(PathBuf::from)) {
                Some(rest) if rest.as_os_str().is_empty() => "Ce dossier".into(),
                Some(rest) => rest.display().to_string(),
                None => dir.display().to_string(),
            };
            g.text(&text, a, Font::Small, t.faint, Align::Left);
        }
        r.take_left(icon + 20.0);
        r.take_right(8.0);
        self.paint_name(g, c, r, Font::Body, Align::Left, highlight);
    }

    /// Taille du plus gros élément affiché.
    fn heaviest(&self, p: usize) -> u64 {
        self.tab().panes[p].heaviest.get()
    }

    fn paint_line(&mut self, g: &mut Gfx, c: &Cell, highlight: &[char]) {
        let act = Act::Item(self.painting(), c.at);
        if c.r.h > 40.0 && !c.chosen {
            g.round(c.r, 9.0, self.ui.t.field);
        }
        self.paint_state(g, &act, c, if c.r.h > 40.0 { 9.0 } else { 7.0 });
        let icon = (c.r.h * 0.62).clamp(18.0, 28.0);
        let look = self.cell_look(c);
        item_icon(&mut self.ui, g, &mut self.images, &look, Rect::new(c.r.x + 9.0, c.r.cy() - icon / 2.0, icon, icon));
        let mut r = c.r.inset(10.0, 0.0);
        r.take_left(icon + 8.0);
        self.paint_name(g, c, r, Font::Body, Align::Left, highlight);
    }

    fn paint_tile(&mut self, g: &mut Gfx, c: &Cell) {
        let t = self.ui.t;
        let act = Act::Item(self.painting(), c.at);
        let glow = self.paint_state(g, &act, c, 10.0);
        let mut r = c.r.inset(8.0, 8.0);
        let label = r.take_bottom(38.0);
        r.take_bottom(4.0);
        let now = self.ui.now;
        let visual = crate::images::has_thumbnail(c.item.kind, c.item.ext) && !c.item.remote();
        if c.item.is_dir() {
            let side = r.w.min(r.h * 1.22);
            let f = Rect::new(r.cx() - side / 2.0, r.cy() - side / 2.0 - side * 0.01, side, side);
            let color = self.folder_color(&c.path);
            g.folder_back(f, color, c.opacity);
            // Les images du dossier dépassent de la pochette, et montent un peu au survol.
            if !c.item.remote() && !c.item.link {
                let px = g.px(side * 0.62).next_multiple_of(64);
                let key = Key::Peek(c.path.clone(), c.item.modified, px);
                if let Some((imgs, a)) = self.images.get(key, &c.path, now) {
                    let imgs = imgs.to_vec();
                    if a < 1.0 {
                        self.ui.touch(c.r);
                    }
                    let n = imgs.len();
                    for (i, img) in imgs.iter().enumerate().rev() {
                        let w = side * if n == 1 { 0.60 } else { 0.45 };
                        let h = side * if n == 1 { 0.42 } else { 0.38 };
                        let spread = i as f32 - (n - 1) as f32 / 2.0;
                        let x = f.cx() - w / 2.0 + spread * side * 0.17;
                        let y = f.y + side * (0.245 - 0.035 * glow) + spread.abs() * side * 0.02;
                        let paper = Rect::new(x, y, w, h);
                        g.rotate(Some((spread * 5.0, paper.cx(), paper.bottom())));
                        g.round(paper.inset(-1.5, -1.5), 5.0, rgba(0xffffff, 0.92 * a * c.opacity));
                        g.draw_round(img, paper, 4.0, a * c.opacity);
                        g.rotate(None);
                    }
                }
            }
            g.folder_front(f, color, c.opacity);
            if self.claude.contains(&c.path) {
                g.spark(f.cx(), f.y + side * 0.62, side * 0.10, rgba(0xffffff, 0.95 * c.opacity));
            }
        } else {
            let box_px = g.px(r.w.max(r.h)).next_multiple_of(64);
            let key = Key::Thumb(c.path.clone(), c.item.modified, box_px);
            let mut done = false;
            if visual {
                if let Some((img, a)) = self.images.get(key.clone(), &c.path, now) {
                    let img = img[0].clone();
                    if a < 1.0 {
                        self.ui.touch(c.r);
                    }
                    let place = draw_fit(g, &img, r, 7.0, a * c.opacity);
                    g.outline(place, 7.0, 1.0, rgba(if t.dark { 0xffffff } else { 0 }, 0.10 * a));
                    if c.item.kind == kind::Kind::Video {
                        play_badge(g, place.cx(), place.cy(), 15.0);
                    }
                    done = true;
                } else if !self.images.is_missing(&key) {
                    g.round(r.inset(r.w * 0.06, r.h * 0.06), 7.0, t.field);
                    done = true;
                }
            }
            if !done {
                let side = (r.w.min(r.h) * 0.78).min(96.0);
                let look = self.cell_look(c);
                let mut plain = c.item;
                if visual {
                    plain.kind = kind::Kind::Other;
                }
                let look = Look { item: &plain, ..look };
                item_icon(&mut self.ui, g, &mut self.images, &look, r.centered(side, side));
            }
        }
        if self.rename.as_ref().is_some_and(|n| n.path == c.path) {
            return self.paint_rename(g, Rect { y: label.y - 2.0, h: 28.0, ..label });
        }
        let font = Font::Small;
        let wide = g.width16(&c.name, font);
        let lines = if wide > label.w { 2.0 } else { 1.0 };
        let l = Rect { h: 18.0 * lines, ..label };
        g.paragraph(&c.name, l, font, t.text.alpha(c.opacity), Align::Center);
    }

    fn paint_photo(&mut self, g: &mut Gfx, c: &Cell) {
        let t = self.ui.t;
        let act = Act::Item(self.painting(), c.at);
        let glow = self.ui.glow(&act, c.r);
        let now = self.ui.now;
        let px = g.px(c.r.w.max(c.r.h)).next_multiple_of(96);
        let key = Key::Thumb(c.path.clone(), c.item.modified, px);
        let inner = if c.chosen { c.r.inset(4.0, 4.0) } else { c.r };
        if c.chosen {
            g.round(c.r, 10.0, t.select);
        }
        match self.images.get(key.clone(), &c.path, now) {
            Some((img, a)) => {
                let img = img[0].clone();
                if a < 1.0 {
                    self.ui.touch(c.r);
                }
                g.draw_round(&img, inner, 8.0, a * c.opacity);
            }
            None => {
                g.round(inner, 8.0, t.field);
                if self.images.is_missing(&key) || c.item.remote() {
                    g.icon('\u{E8B9}', inner.cx(), inner.cy(), Font::IconBig, t.faint);
                }
            }
        }
        if c.item.kind == kind::Kind::Video {
            play_badge(g, inner.cx(), inner.cy(), 18.0);
        }
        let renaming = self.rename.as_ref().is_some_and(|n| n.path == c.path);
        if glow > 0.0 || renaming {
            let shade = Rect::new(inner.x, inner.bottom() - 44.0, inner.w, 44.0);
            g.gradient(shade, 8.0, rgba(0, 0.0), rgba(0, 0.72 * glow), true);
            let line = Rect::new(inner.x + 10.0, inner.bottom() - 28.0, inner.w - 20.0, 22.0);
            if renaming {
                return self.paint_rename(g, line);
            }
            g.text16(&c.name, line, Font::Small, rgba(0xffffff, glow), Align::Left);
        }
        if c.chosen {
            g.outline(c.r, 10.0, 2.5, t.accent);
            g.circle(c.r.right() - 16.0, c.r.y + 16.0, 10.0, t.accent);
            g.icon('\u{E73E}', c.r.right() - 16.0, c.r.y + 16.0, Font::IconTiny, t.on_accent);
        } else if c.focused {
            g.outline(c.r, 8.0, 1.5, t.accent.alpha(0.7));
        }
        self.paint_drop(g, c.r, 8.0);
    }

    // ------------------------------------------------ volet d'aperçu

    pub fn paint_preview(&mut self, g: &mut Gfx, area: Rect) {
        let t = self.ui.t;
        g.round(area, 11.0, t.card);
        g.outline(area, 11.0, 1.0, t.line);
        self.ui.zone(area, Act::Wall);
        let edge = Rect::new(area.x - 5.0, area.y, 8.0, area.h);
        let pane = self.pane();
        let at = pane.focus.filter(|&f| pane.is_chosen(f) && pane.count == 1);
        let Some((path, item)) = at.and_then(|f| Some((pane.path(f)?, *pane.item(f)?))) else {
            let n = pane.count;
            let (title, detail) = if n > 1 {
                (format!("{} sélectionnés", format::count(n as u64)), format::size(pane.selected_size(&self.weights)))
            } else {
                ("Aperçu".into(), "Choisis un fichier pour le voir ici.".into())
            };
            self.paint_empty(g, area, '\u{E8A0}', &title, &detail);
            self.ui.zone_as(edge, Act::PreviewEdge, Cursor::Width);
            return;
        };
        g.push_clip(area.inset(1.0, 1.0));
        let mut r = area.inset(16.0, 16.0);
        r.y -= self.preview_scroll;
        r.h += self.preview_scroll;
        let look = Look { item: &item, path: &path, color: self.folder_color(&path), claude: self.claude.contains(&path), opacity: 1.0 };
        let ready = self.preview.as_ref().is_some_and(|p| p.path == path);
        let top = r.take_top((area.h * 0.42).clamp(150.0, 420.0));
        let has_picture = ready && self.paint_body(g, top, false);
        if !has_picture {
            let side = (top.h * 0.62).min(132.0);
            item_icon(&mut self.ui, g, &mut self.images, &look, top.centered(side, side));
        }
        r.take_top(14.0);
        let name: Vec<u16> = self.pane().name(at.unwrap_or(0)).to_vec();
        let h = g.paragraph(&name, Rect { h: 70.0, ..r }, Font::Title, t.text, Align::Left);
        r.take_top(h + 4.0);
        let size = if item.is_dir() { self.weights.get(&path).map(|w| w.bytes) } else { Some(item.size) };
        let line = match size {
            Some(s) => format!("{} · {}", item.label(), format::size(s)),
            None => item.label().to_string(),
        };
        g.text(&line, r.take_top(20.0), Font::Body, t.soft, Align::Left);
        r.take_top(12.0);
        let mut row = r.take_top(34.0);
        for c in [Cmd::Open, Cmd::CopyPath, Cmd::QuickLook, Cmd::Properties] {
            let b = row.take_left(34.0);
            g.round(b, 8.0, t.field);
            self.ui.icon_button(g, b, c.info().glyph, Act::Cmd(c), true, false);
            row.take_left(6.0);
        }
        r.take_top(14.0);
        let mut facts: Vec<(&str, String)> = self.preview.as_ref().filter(|_| ready).map(|p| p.facts.clone()).unwrap_or_default();
        facts.push(("Modifié", format::full_date(item.modified)));
        facts.push(("Créé", format::full_date(item.created)));
        if let Some(w) = self.weights.get(&path) {
            facts.push(("Contient", if w.files + w.dirs == 0 { "Rien".into() } else { crate::paint::holds(w) }));
        }
        facts.push(("Emplacement", path.parent().map(|p| p.display().to_string()).unwrap_or_default()));
        for (label, value) in facts {
            g.hline(r.x, r.y, r.w, t.line);
            r.take_top(8.0);
            g.text(label, Rect { h: 18.0, w: 92.0, ..r }, Font::Small, t.faint, Align::Left);
            let text: Vec<u16> = value.encode_utf16().collect();
            let h = g.paragraph(&text, Rect::new(r.x + 94.0, r.y, r.w - 94.0, 76.0), Font::Small, t.text, Align::Left);
            r.take_top(h.max(18.0) + 8.0);
        }
        let below = r.y + self.preview_scroll - area.y;
        self.preview_scroll = self.preview_scroll.min((below - area.h + 20.0).max(0.0));
        g.pop_clip();
        self.ui.zone_as(edge, Act::PreviewEdge, Cursor::Width);
    }

    /// Dessine le contenu de l'aperçu. `false` s'il n'y a rien de mieux que l'icône.
    pub fn paint_body(&mut self, g: &mut Gfx, r: Rect, large: bool) -> bool {
        let t = self.ui.t;
        let Some(p) = &mut self.preview else { return false };
        match &mut p.body {
            Body::Nothing => false,
            Body::Remote => {
                let place = Rect::new(r.x, r.cy() - 40.0, r.w, 80.0);
                g.round(place, 10.0, t.field);
                g.icon('\u{E753}', place.cx(), place.y + 26.0, Font::IconBig, t.tint(crate::paint::VAULT));
                g.text("En ligne : ouvre-le pour le télécharger", Rect { y: place.y + 46.0, h: 24.0, ..place }, Font::Small, t.soft, Align::Center);
                true
            }
            Body::Picture { pixels, image } => {
                if let Some(px) = pixels.take() {
                    *image = g.image(&px);
                }
                let Some(img) = image else { return false };
                let place = draw_fit(g, img, r, if large { 12.0 } else { 9.0 }, 1.0);
                g.outline(place, if large { 12.0 } else { 9.0 }, 1.0, t.line);
                true
            }
            Body::Text { lines, cut } => {
                let back = if t.dark { rgb(0x0e1016) } else { rgb(0xf7f8fb) };
                g.round(r, 10.0, back);
                g.outline(r, 10.0, 1.0, t.line);
                g.push_clip(r.inset(2.0, 2.0));
                let step = 18.0;
                let unit = g.width("0000000000", Font::Mono) / 10.0;
                let gutter = if large { 46.0 } else { 12.0 };
                let scroll = if large { self.preview_scroll } else { 0.0 };
                let first = (scroll / step) as usize;
                let rows = (r.h / step) as usize + 2;
                for (i, spans) in lines.iter().enumerate().skip(first).take(rows) {
                    let y = r.y + 10.0 + i as f32 * step - scroll;
                    if large {
                        g.text(&(i + 1).to_string(), Rect::new(r.x, y, gutter - 12.0, step), Font::Mono, t.faint.alpha(0.6), Align::Right);
                    }
                    for s in spans {
                        let x = r.x + gutter + s.col as f32 * unit;
                        if x > r.right() {
                            break;
                        }
                        let w = s.text.len() as f32 * unit + 4.0;
                        g.text16(&s.text, Rect::new(x, y, w.max(8.0), step), Font::Mono, tone_color(s.tone, &t), Align::Left);
                    }
                }
                if *cut && large && first + rows > lines.len() {
                    let y = r.y + 14.0 + lines.len() as f32 * step - scroll;
                    g.text("La suite n'est pas affichée.", Rect::new(r.x + gutter, y, r.w, step), Font::Small, t.faint, Align::Left);
                }
                let most = (lines.len() as f32 * step + 60.0 - r.h).max(0.0);
                if large {
                    self.preview_scroll = self.preview_scroll.min(most);
                }
                g.pop_clip();
                true
            }
            Body::List { entries, total } => {
                if entries.is_empty() {
                    return false;
                }
                g.round(r, 10.0, t.field);
                g.push_clip(r);
                let step = 24.0;
                let fit = ((r.h - 12.0) / step) as usize;
                let more = *total > fit;
                for (i, e) in entries.iter().take(if more { fit - 1 } else { fit }).enumerate() {
                    let mut line = Rect::new(r.x + 12.0, r.y + 6.0 + i as f32 * step, r.w - 24.0, step);
                    let dot = line.take_left(16.0);
                    if e.kind == kind::Kind::Folder {
                        g.folder(Rect::new(dot.x - 2.0, dot.cy() - 7.0, 14.0, 14.0), theme::FOLDER, 1.0);
                    } else {
                        g.circle(dot.x + 5.0, dot.cy(), 4.0, t.tint(e.kind.color()));
                    }
                    if e.size > 0 && line.w > 180.0 {
                        g.text(&format::size(e.size), line.take_right(70.0), Font::Caption, t.faint, Align::Right);
                    }
                    g.text(&e.name, line, Font::Small, t.text, Align::Left);
                }
                if more {
                    let y = r.y + 6.0 + (fit - 1) as f32 * step;
                    let rest = *total + 1 - fit;
                    g.text(&format!("et {} de plus", format::count(rest as u64)), Rect::new(r.x + 28.0, y, r.w - 40.0, step), Font::Small, t.faint, Align::Left);
                }
                g.pop_clip();
                true
            }
        }
    }
}

fn tone_color(tone: Tone, t: &theme::Theme) -> Color {
    let (dark, light) = match tone {
        Tone::Plain => return t.text.alpha(0.92),
        Tone::Mark => return t.soft,
        Tone::Comment => (0x6f7b91, 0x7b8496),
        Tone::Quote => (0x9bd98a, 0x2c7a3f),
        Tone::Number => (0xf2a56b, 0xb1560f),
        Tone::Word => (0xa9a3ff, 0x5a45c9),
    };
    rgb(if t.dark { dark } else { light })
}

pub fn play_badge(g: &Gfx, x: f32, y: f32, radius: f32) {
    g.circle(x, y, radius, rgba(0, 0.55));
    g.ring(x, y, radius, 1.2, rgba(0xffffff, 0.75));
    let k = radius * 0.42;
    for i in 0..8 {
        // Triangle plein, par traits rapprochés.
        let f = i as f32 / 8.0;
        let px = x - k * 0.6 + f * k * 1.7;
        g.line((px, y - k * (1.0 - f)), (px, y + k * (1.0 - f)), 1.6, rgba(0xffffff, 0.95));
    }
}
