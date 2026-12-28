//! Pages « Accueil », « Ce PC » et carte de l'espace.

use crate::app::App;
use crate::cmd::{Cmd, Place};
use crate::format;
use crate::gfx::{Align, Font, Gfx, Rect, Shade, rgb, rgba};
use crate::kind::Kind;
use crate::layout::{Flow, Layout};
use crate::listing::Item;
use crate::paint::{drive_icon, fill_colors, hue, online_look};
use crate::places::{Drive, Known};
use crate::space::squarify;
use crate::theme;
use crate::ui::{Act, Tone};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Fiche d'un fichier dont on ne connaît que le chemin, pour en dessiner l'icône.
pub fn plain_item(path: &Path, modified: i64) -> Item {
    let name: Vec<u16> = path.file_name().unwrap_or_default().to_string_lossy().encode_utf16().collect();
    let mut l = crate::listing::Listing::default();
    l.push(&crate::disk::Raw { name: &name, attrs: 0, tag: 0, size: 0, stored: 0, modified, created: modified }, 0);
    l.items[0]
}

impl App {
    fn heading(&mut self, g: &mut Gfx, x: f32, y: f32, w: f32, text: &str, detail: &str) {
        let t = self.ui.t;
        let tw = g.width(text, Font::Title);
        g.text(text, Rect::new(x, y, w, 26.0), Font::Title, t.text, Align::Left);
        g.text(detail, Rect::new(x + tw + 12.0, y + 2.0, w - tw - 12.0, 26.0), Font::Small, t.faint, Align::Left);
    }

    fn card(&mut self, g: &mut Gfx, r: Rect, act: Act, radius: f32) -> f32 {
        self.ui.zone(r, act.clone());
        let t = self.ui.t;
        let glow = self.ui.glow(&act, r);
        g.round(r, radius, t.field.mix(t.press, glow));
        g.outline(r, radius, 1.0, t.line.mix(t.accent.alpha(0.6), glow));
        self.paint_drop(g, r, radius);
        glow
    }

    pub fn paint_home(&mut self, g: &mut Gfx, p: usize, body: Rect) {
        let t = self.ui.t;
        let scroll = self.tab().panes[p].scroll;
        let x = body.x + 24.0;
        let w = body.w - 48.0;
        let mut y = body.y + 20.0 - scroll;

        g.text("Accueil", Rect::new(x, y, w, 40.0), Font::Big, t.text, Align::Left);
        if w > 430.0 {
            let mut right = Rect::new(x, y + 3.0, w, 34.0);
            for (cmd, label) in [(Cmd::Space, "Analyser l'espace"), (Cmd::SearchAll, "Rechercher partout")] {
                let bw = self.ui.button_width(g, Some(' '), label);
                let b = right.take_right(bw);
                self.ui.button(g, b, Some(cmd.info().glyph), label, Act::Cmd(cmd), Tone::Plain);
                right.take_right(8.0);
            }
        }
        y += 58.0;

        let drives = self.drives.clone();
        self.heading(g, x, y, w, "Disques", "");
        y += 34.0;
        y = self.grid(y, x, w, 250.0, 96.0, drives.len(), |app, r, i| app.paint_drive_card(g, r, &drives[i])) + 26.0;

        let known: Vec<(Known, PathBuf)> = self.known.iter().filter(|k| k.0 != Known::Home).cloned().collect();
        self.heading(g, x, y, w, "Mes dossiers", "");
        y += 34.0;
        y = self.grid(y, x, w, 146.0, 88.0, known.len(), |app, r, i| {
            let (k, path) = &known[i];
            let c = app.ui.t.tint(k.color());
            app.card(g, r, Act::Go(Place::Dir(path.clone())), 11.0);
            let badge = Rect::new(r.x + 13.0, r.y + 13.0, 34.0, 34.0);
            g.round(badge, 9.0, c.alpha(0.18));
            g.icon(k.glyph(), badge.cx(), badge.cy(), Font::Icon, c);
            let label = Rect::new(r.x + 14.0, r.y + 54.0, r.w - 20.0, 24.0);
            g.text(k.label(), label, Font::Strong, app.ui.t.text, Align::Left);
        }) + 26.0;

        let mut claude: Vec<PathBuf> = self.claude.roots.iter().take(4).cloned().collect();
        claude.extend(self.claude.projects.iter().take(12 - claude.len()).cloned());
        if !claude.is_empty() {
            self.heading(g, x, y, w, "Claude", "là où vous avez travaillé ensemble");
            y += 34.0;
            y = self.grid(y, x, w, 190.0, 58.0, claude.len(), |app, r, i| {
                let path = &claude[i];
                let c = app.ui.t.tint(theme::CLAUDE);
                app.card(g, r, Act::Go(Place::Dir(path.clone())), 11.0);
                let icon = Rect::new(r.x + 11.0, r.cy() - 17.0, 34.0, 34.0);
                g.folder(icon, app.folder_color(path), 1.0);
                g.spark(icon.cx() + 6.0, icon.y + 21.0, 4.6, rgba(0xffffff, 0.95));
                let mut label = Rect::new(icon.right() + 11.0, r.y + 10.0, r.right() - icon.right() - 18.0, r.h - 20.0);
                g.text(&app.title_of(&Place::Dir(path.clone())), label.take_top(20.0), Font::Strong, app.ui.t.text, Align::Left);
                let from = if app.claude.roots.contains(path) { "Sessions Claude".into() } else { path.parent().map(|p| p.display().to_string()).unwrap_or_default() };
                g.text(&from, label, Font::Caption, c.mix(app.ui.t.soft, 0.5), Align::Left);
            }) + 26.0;
        }

        let recent = self.recent.clone();
        if !recent.is_empty() {
            self.heading(g, x, y, w, "Récents", "derniers fichiers ouverts");
            y += 34.0;
            let now = format::now();
            y = self.grid(y, x, w, 250.0, 62.0, recent.len(), |app, r, i| {
                let f = &recent[i];
                app.card(g, r, Act::Recent(f.path.clone()), 11.0);
                let item = plain_item(&f.path, f.used);
                let look = crate::paint::Look { item: &item, path: &f.path, color: 0, claude: false, opacity: 1.0 };
                let icon = Rect::new(r.x + 11.0, r.cy() - 20.0, 40.0, 40.0);
                crate::paint::item_icon(&mut app.ui, g, &mut app.images, &look, icon);
                let mut label = Rect::new(icon.right() + 12.0, r.y + 12.0, r.right() - icon.right() - 22.0, r.h - 24.0);
                let name = f.path.file_name().unwrap_or_default().to_string_lossy();
                g.text(&name, label.take_top(20.0), Font::SmallStrong, app.ui.t.text, Align::Left);
                let dir = f.path.parent().map(|p| app.title_of(&Place::Dir(p.into()))).unwrap_or_default();
                g.text(&format!("{} · {dir}", format::ago(f.used, now)), label, Font::Caption, app.ui.t.faint, Align::Left);
            }) + 26.0;
        }
        self.tabs[self.tab].panes[p].layout = page_height(y + scroll - body.y);
    }

    /// Dispose `n` cartes en colonnes égales. Retourne le bas de la grille.
    fn grid(&mut self, y: f32, x: f32, w: f32, min: f32, h: f32, n: usize, mut draw: impl FnMut(&mut App, Rect, usize)) -> f32 {
        const GAP: f32 = 10.0;
        // Pas de cartes démesurées quand il y en a peu.
        let most = ((w + GAP) / (min + GAP)).floor().max(1.0);
        // Éviter une dernière rangée presque vide : 6 cartes font 2 rangées de 3, pas 5 et 1.
        let waste = |c: f32| (n as f32 / c).ceil() * c - n as f32 + (most - c) * 1.5;
        let cols = if n as f32 <= most { most } else { (1..=most as usize).map(|c| c as f32).rev().min_by(|a, b| waste(*a).total_cmp(&waste(*b))).unwrap_or(most) };
        let cw = ((w - GAP * (cols - 1.0)) / cols).min(min * 1.6);
        for i in 0..n {
            let (row, col) = ((i as f32 / cols).floor(), i as f32 % cols);
            let r = Rect::new(x + col * (cw + GAP), y + row * (h + GAP), cw, h);
            // Les zones hors de l'écran n'ont pas à exister.
            if r.bottom() > 0.0 && r.y < self.size.1 && self.ui.shows(Rect::new(0.0, r.y, self.size.0, r.h)) {
                draw(self, r, i);
            }
        }
        y + (n as f32 / cols).ceil() * (h + GAP) - GAP
    }

    fn paint_drive_card(&mut self, g: &mut Gfx, r: Rect, d: &Drive) {
        let t = self.ui.t;
        let online = d.online();
        let glow = self.card(g, r, Act::Drive(Place::Dir(d.path.clone())), 13.0);
        if online {
            let c = t.tint(online_look(d).2);
            g.gradient(r, 13.0, c.alpha(0.24 + 0.08 * glow), c.alpha(0.05), false);
            g.outline(r, 13.0, 1.2, c.alpha(0.65));
        }
        let mut inner = r.inset(15.0, 13.0);
        let mut top = inner.take_top(34.0);
        let icon = top.take_left(34.0);
        drive_icon(&self.ui, g, &mut self.images, d, icon.centered(32.0, 32.0));
        top.take_left(10.0);
        if online {
            g.text(&d.title(), top, Font::Strong, t.text, Align::Left);
            inner.take_top(9.0);
            let line = inner.take_top(20.0);
            g.icon(online_look(d).0, line.x + 6.0, line.cy(), Font::IconSmall, t.tint(online_look(d).2));
            g.text(online_look(d).1, Rect { x: line.x + 20.0, ..line }, Font::Small, t.soft, Align::Left);
            return;
        }
        let used = d.used();
        if d.total > 0 {
            g.text(&format!("{:.0} %", used * 100.0), top.take_right(44.0), Font::Strong, fill_colors(&self.ui, used).0, Align::Right);
        }
        g.text(&d.title(), top, Font::Strong, t.text, Align::Left);
        if d.total == 0 {
            return;
        }
        inner.take_top(7.0);
        let bar = inner.take_top(7.0);
        let grown = self.ui.ease(("carte", d.letter), 0.0, used, 4.5, r);
        let (a, b) = fill_colors(&self.ui, used);
        self.ui.meter(g, bar, grown, a, b);
        inner.take_top(4.0);
        g.text(&format!("{} libres sur {}", format::size(d.free), format::size(d.total)), inner, Font::Small, t.soft, Align::Left);
    }

    pub fn paint_pc(&mut self, g: &mut Gfx, p: usize, body: Rect) {
        let t = self.ui.t;
        let scroll = self.tab().panes[p].scroll;
        let x = body.x + 24.0;
        let w = (body.w - 48.0).min(980.0);
        let mut y = body.y + 20.0 - scroll;
        g.text("Ce PC", Rect::new(x, y, w, 40.0), Font::Big, t.text, Align::Left);
        let drives = self.drives.clone();
        let (total, free) = drives.iter().fold((0, 0), |s, d| (s.0 + d.total, s.1 + d.free));
        let name = std::env::var("COMPUTERNAME").unwrap_or_default();
        g.text(&format!("{name} · {} libres sur {}", format::size(free), format::size(total)), Rect::new(x, y + 38.0, w, 22.0), Font::Body, t.soft, Align::Left);
        y += 78.0;
        for d in &drives {
            let online = d.online();
            let r = Rect::new(x, y, w, if online { 92.0 } else { 122.0 });
            y += r.h + 12.0;
            if !self.ui.shows(r) {
                // Garder la zone : elle peut être visible sans être à repeindre.
                self.ui.zone(r, Act::Drive(Place::Dir(d.path.clone())));
            }
            let glow = self.card(g, r, Act::Drive(Place::Dir(d.path.clone())), 15.0);
            if online {
                let c = t.tint(online_look(d).2);
                g.gradient(r, 15.0, c.alpha(0.26 + 0.08 * glow), c.alpha(0.04), false);
                g.outline(r, 15.0, 1.4, c.alpha(0.7));
            }
            let mut inner = r.inset(22.0, 17.0);
            let icon = inner.take_left(54.0);
            drive_icon(&self.ui, g, &mut self.images, d, icon.centered(48.0, 48.0));
            inner.take_left(18.0);
            let mut top = inner.take_top(if online { 28.0 } else { 32.0 });
            if !online && w > 520.0 {
                let label = "Analyser l'espace";
                let bw = self.ui.button_width(g, Some(' '), label);
                let b = top.take_right(bw).centered(bw, 32.0);
                self.ui.button(g, b, Some('\u{EB05}'), label, Act::Go(Place::Space(d.path.clone())), Tone::Plain);
            }
            g.text(&d.title(), top, Font::Title, t.text, Align::Left);
            if online {
                let line = inner.take_top(24.0);
                g.icon(online_look(d).0, line.x + 7.0, line.cy(), Font::IconSmall, t.tint(online_look(d).2));
                g.text(&format!("{} · les fichiers ne se téléchargent que si tu les ouvres", online_look(d).1), Rect { x: line.x + 22.0, w: line.w - 22.0, ..line }, Font::Body, t.soft, Align::Left);
                continue;
            }
            if d.total == 0 {
                g.text("Vide ou illisible", inner.take_top(24.0), Font::Body, t.soft, Align::Left);
                continue;
            }
            let used = d.used();
            inner.take_top(10.0);
            let bar = inner.take_top(12.0);
            let grown = self.ui.ease(("grand", d.letter), 0.0, used, 4.5, r);
            let (a, b) = fill_colors(&self.ui, used);
            self.ui.meter(g, bar, grown, a, b);
            inner.take_top(8.0);
            let line = inner.take_top(22.0);
            g.text(&format!("{} libres", format::size(d.free)), line, Font::Strong, t.text, Align::Left);
            let detail = format!("{} utilisés sur {} · {:.0} %", format::size(d.total - d.free), format::size(d.total), used * 100.0);
            g.text(&detail, line, Font::Body, t.soft, Align::Right);
        }
        self.tabs[self.tab].panes[p].layout = page_height(y + scroll - body.y + 10.0);
    }

    // ------------------------------------------------ carte de l'espace

    pub fn paint_space(&mut self, g: &mut Gfx, p: usize, body: Rect) {
        let t = self.ui.t;
        self.tabs[self.tab].panes[p].layout = Layout::new(0.0, 0.0);
        let Place::Space(root) = self.tab().panes[p].place.clone() else { return };
        let title = self.title_of(&Place::Dir(root.clone()));
        let Some(space) = self.tabs[self.tab].panes[p].space.as_mut() else { return };
        let mut r = body.inset(16.0, 12.0);
        let mut head = r.take_top(44.0);
        if space.map.nodes.is_empty() {
            let (bytes, files) = space.survey.as_ref().map_or((0, 0), |s| (s.bytes.load(Ordering::Relaxed), s.files.load(Ordering::Relaxed)));
            g.spinner(body.cx(), body.cy() - 40.0, 20.0, self.ui.now, t.accent);
            g.text(&format!("Analyse de {title}"), Rect::new(body.x, body.cy(), body.w, 28.0), Font::Title, t.text, Align::Center);
            let line = format!("{} · {} fichiers", format::size(bytes), format::count(files));
            g.text(&line, Rect::new(body.x, body.cy() + 28.0, body.w, 24.0), Font::Body, t.soft, Align::Center);
            self.ui.touch(body);
            return;
        }
        // Chemin depuis la racine, pour ressortir d'un dossier agrandi.
        let mut trail = vec![space.at];
        while let Some(&i) = trail.last().filter(|&&i| i != 0) {
            trail.push(space.map.nodes[i as usize].parent);
        }
        trail.reverse();
        let names: Vec<(u32, String)> = trail.iter().map(|&i| (i, if i == 0 { title.clone() } else { space.map.nodes[i as usize].name.to_string() })).collect();
        let node = &space.map.nodes[space.at as usize];
        let total = format!("{} · {} fichiers{}", format::size(node.size), format::count(node.files as u64), if space.finished { "" } else { " · analyse en cours" });
        let side = if r.w > 760.0 { 268.0 } else { 0.0 };
        let list = if side > 0.0 { r.take_right(side) } else { Rect::default() };
        if side > 0.0 {
            r.take_right(14.0);
        }
        let key = (space.at, r.w, r.h, space.map.nodes.len());
        if space.laid != key || !space.finished {
            space.laid = key;
            space.blocks.clear();
            let mut todo = vec![(space.at, 0u8, r)];
            while let Some((id, depth, area)) = todo.pop() {
                let kids: Vec<u32> = space.map.children(id).iter().copied().take(if depth == 0 { 90 } else { 45 }).collect();
                let sizes: Vec<u64> = kids.iter().map(|&k| space.map.nodes[k as usize].size).collect();
                for (&k, b) in kids.iter().zip(squarify(&sizes, area)) {
                    let b = b.inset(1.0, 1.0);
                    if b.w < 3.0 || b.h < 3.0 {
                        continue;
                    }
                    space.blocks.push((k, depth, b));
                    let folder = space.map.nodes[k as usize].kind == Kind::Folder;
                    if folder && depth < 3 && b.w > 46.0 && b.h > 44.0 {
                        let mut inside = b.inset(3.0, 3.0);
                        inside.take_top(18.0);
                        todo.push((k, depth + 1, inside));
                    }
                }
            }
            // Les plus profonds se dessinent par-dessus.
            space.blocks.sort_by_key(|b| b.1);
        }
        let blocks = space.blocks.clone();
        let top: Vec<u32> = space.map.children(space.at).iter().copied().take(14).collect();
        let hues: std::collections::HashMap<u32, u32> = space.map.children(space.at).iter().enumerate().map(|(i, &k)| (k, hue(i))).collect();

        // Titre et fil d'Ariane.
        let mut x = head.x;
        for (i, (id, name)) in names.iter().enumerate() {
            let last = i + 1 == names.len();
            let font = Font::Title;
            let w = g.width(name, font).min(260.0) + 12.0;
            let b = Rect::new(x, head.y, w, 30.0);
            if !last {
                let act = Act::Block(*id);
                self.ui.zone(b, act.clone());
                let glow = self.ui.glow(&act, b);
                g.round(b, 7.0, t.press.alpha(glow));
                g.text(name, b.inset(6.0, 0.0), font, t.soft.mix(t.text, glow), Align::Left);
                g.icon('\u{E76C}', b.right() + 8.0, b.cy(), Font::IconTiny, t.faint);
            } else {
                g.text(name, b.inset(6.0, 0.0), font, t.text, Align::Left);
            }
            x += w + 18.0;
        }
        head.take_left(x - head.x);
        g.text(&total, Rect { h: 30.0, w: head.w - 6.0, ..head }, Font::Body, t.soft, Align::Right);

        for (id, depth, b) in &blocks {
            let act = Act::Block(*id);
            self.ui.zone(*b, act.clone());
            if !self.ui.shows(*b) {
                continue;
            }
            let glow = self.ui.glow(&act, *b);
            let Some(space) = &self.tabs[self.tab].panes[p].space else { return };
            let n = &space.map.nodes[*id as usize];
            // La couleur vient du plus gros dossier parent affiché.
            let mut up = *id;
            while n.kind == Kind::Folder && !hues.contains_key(&up) && up != 0 {
                up = space.map.nodes[up as usize].parent;
            }
            let folder = n.kind == Kind::Folder;
            let base = t.tint(if folder { hues.get(&up).copied().unwrap_or(theme::FOLDER) } else { n.kind.color() });
            let radius = 6.0f32.min(b.w / 3.0).min(b.h / 3.0);
            if folder {
                g.round(*b, radius, base.alpha(if t.dark { 0.20 } else { 0.26 } + 0.12 * glow));
                g.outline(*b, radius, 1.0, base.alpha(0.42 + 0.5 * glow));
            } else {
                g.gradient(*b, radius, base.alpha(0.78 + 0.2 * glow), base.alpha(0.52 + 0.2 * glow), true);
            }
            if b.w > 44.0 && b.h > 17.0 {
                let name = if space.map.is_group(*id) { format!("{} petits fichiers", format::count(n.files as u64)) } else { n.name.to_string() };
                let mut line = Rect::new(b.x + 7.0, b.y + 2.0, b.w - 12.0, 17.0);
                let font = if *depth == 0 { Font::SmallStrong } else { Font::Caption };
                let c = if folder { t.text } else { rgb(if t.dark { 0x0d1016 } else { 0xffffff }) };
                if line.w > 150.0 {
                    g.text(&format::size(n.size), line.take_right(70.0), Font::Caption, c.alpha(0.75), Align::Right);
                } else if b.h > 40.0 && !folder {
                    g.text(&format::size(n.size), Rect { y: line.y + 16.0, ..line }, Font::Caption, c.alpha(0.75), Align::Left);
                }
                g.text(&name, line, font, c, Align::Left);
            }
        }

        if side > 0.0 {
            g.text("Le plus gros", Rect { h: 24.0, ..list }, Font::Strong, t.text, Align::Left);
            let mut y = list.y + 30.0;
            for id in top {
                let r = Rect::new(list.x, y, list.w, 44.0);
                y += 48.0;
                if r.bottom() > list.bottom() {
                    break;
                }
                let act = Act::Block(id);
                self.ui.zone(r, act.clone());
                let glow = self.ui.glow(&act, r);
                g.round(r, 9.0, t.field.mix(t.press, glow));
                let Some(space) = &self.tabs[self.tab].panes[p].space else { return };
                let n = &space.map.nodes[id as usize];
                let whole = space.map.nodes[space.at as usize].size.max(1);
                let name = if space.map.is_group(id) { format!("{} petits fichiers", format::count(n.files as u64)) } else { n.name.to_string() };
                let c = t.tint(if n.kind == Kind::Folder { hues.get(&id).copied().unwrap_or(theme::FOLDER) } else { n.kind.color() });
                let mut line = Rect::new(r.x + 12.0, r.y + 6.0, r.w - 24.0, 20.0);
                g.text(&format::size(n.size), line.take_right(70.0), Font::SmallStrong, t.text, Align::Right);
                g.text(&name, line, Font::Small, t.text, Align::Left);
                let bar = Rect::new(r.x + 12.0, r.y + 32.0, r.w - 24.0, 4.0);
                self.ui.meter(g, bar, n.size as f32 / whole as f32, c, c.mix(rgb(0xffffff), 0.25));
            }
        }
    }

    pub fn press_block(&mut self, id: u32) {
        let pane = self.pane_mut();
        let Some(s) = &mut pane.space else { return };
        let node = &s.map.nodes[id as usize];
        if node.kind == Kind::Folder {
            s.at = id;
            self.redraw_main();
        } else if !s.map.is_group(id) {
            let path = s.map.path(id);
            self.target = Some(vec![path]);
            let (x, y) = self.ui.mouse;
            self.open_item_menu(x, y);
        }
    }
}

/// Une page sans éléments n'a besoin que de sa hauteur, pour défiler.
fn page_height(h: f32) -> Layout {
    let mut l = Layout::new(0.0, 0.0);
    l.add(String::new(), 0.0, 0, 100.0, Flow::Cells { w: 1.0, h: 1.0, gap: 0.0, stretch: false });
    l.space(h);
    l
}
