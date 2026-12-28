//! Souris, clavier et glisser-déposer.

use crate::app::{App, Focus, Request, tidy};
use crate::cmd::{Cmd, Place};
use crate::field::{Field, Mods, Reply};
use crate::gfx::{Font, Gfx, Rect};
use crate::layout::Layout;
use crate::listing::{fold, fold_wide};
use crate::ops;
use crate::over::{Dialog, Over};
use crate::pane::Pane;
use crate::settings::View;
use crate::ui::{Act, Area, Scroller, scroll_thumb};
use std::path::PathBuf;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Ce que tient la souris pendant qu'un bouton est enfoncé.
#[derive(Clone, Debug, PartialEq)]
pub enum Hold {
    None,
    Item { x: f32, y: f32, at: usize, alone: bool },
    /// Rectangle de sélection, en coordonnées du contenu.
    Band { pane: usize, start: (f32, f32), base: Vec<usize> },
    Scroll { id: Scroller, grab: f32 },
    Side,
    Preview,
    Split,
    Column { index: usize, x: f32, width: f32 },
    Tab { id: u64, x: f32, moved: bool },
    Zoom,
    Field,
}

/// Raccourcis valables partout.
fn shortcut(vk: u16, m: Mods) -> Option<Cmd> {
    use Cmd::*;
    // Ctrl+Alt est la touche AltGr : elle sert à écrire.
    if m.ctrl && m.alt {
        return None;
    }
    Some(match (VIRTUAL_KEY(vk), m.ctrl, m.shift, m.alt) {
        (VK_LEFT, _, _, true) | (VK_BROWSER_BACK, ..) => Back,
        (VK_RIGHT, _, _, true) | (VK_BROWSER_FORWARD, ..) => Forward,
        (VK_UP, _, _, true) => Up,
        (VK_HOME, _, _, true) => Home,
        (VK_P, _, _, true) => Preview,
        (VK_D, _, _, true) => Address,
        (VK_RETURN, _, _, true) => Properties,
        (VK_F1, ..) => Shortcuts,
        (VK_F2, ..) => Rename,
        (VK_F3, ..) => Search,
        (VK_F4, false, _, false) => Address,
        (VK_F5, ..) => Refresh,
        (VK_F6, ..) => OtherPane,
        (VK_F9, ..) => Split,
        (VK_F10, _, true, _) | (VK_APPS, _, true, _) => More,
        (VK_F11, ..) => FullScreen,
        (VK_T, true, true, _) => ReopenTab,
        (VK_T, true, ..) => NewTab,
        (VK_W, true, ..) | (VK_F4, true, ..) => CloseTab,
        (VK_TAB, true, false, _) => NextTab,
        (VK_TAB, true, true, _) => PrevTab,
        (VK_N, true, true, _) => NewFolder,
        (VK_N, true, ..) => NewWindow,
        (VK_F, true, true, _) => SearchAll,
        (VK_F, true, ..) => Search,
        (VK_L, true, ..) => Address,
        (VK_K, true, true, _) => Claude,
        (VK_K, true, ..) => Palette,
        (VK_P, true, true, _) => Palette,
        (VK_E, true, true, _) => Terminal,
        (VK_E, true, ..) => Space,
        (VK_H, true, ..) => Hidden,
        (VK_G, true, ..) => Group,
        (VK_OEM_COMMA, true, ..) => Settings,
        (VK_OEM_PLUS | VK_ADD, true, ..) => ZoomIn,
        (VK_OEM_MINUS | VK_SUBTRACT, true, ..) => ZoomOut,
        (VK_1, true, true, _) => View(self::View::Gallery),
        (VK_2, true, true, _) => View(self::View::Grid),
        (VK_5, true, true, _) => View(self::View::List),
        (VK_6, true, true, _) => View(self::View::Details),
        _ => return None,
    })
}

/// Raccourcis de la liste, inactifs pendant une saisie.
fn list_shortcut(vk: u16, m: Mods) -> Option<Cmd> {
    use Cmd::*;
    if m.alt {
        return None;
    }
    Some(match (VIRTUAL_KEY(vk), m.ctrl, m.shift) {
        (VK_C, true, true) => CopyPath,
        (VK_C, true, false) | (VK_INSERT, true, _) => Copy,
        (VK_X, true, _) => Cut,
        (VK_V, true, _) | (VK_INSERT, false, true) => Paste,
        (VK_Z, true, _) => Undo,
        (VK_A, true, _) => SelectAll,
        (VK_I, true, _) => Invert,
        (VK_D, true, _) => Duplicate,
        (VK_DELETE, _, true) => Erase,
        (VK_DELETE, ..) => Recycle,
        (VK_BACK, false, _) => Back,
        (VK_RETURN, true, _) => OpenTab,
        (VK_RETURN, false, _) => Open,
        _ => return None,
    })
}

impl App {
    /// Champ qui reçoit la frappe, et son rang dans `text_rects`.
    pub fn active_field(&mut self) -> Option<(&mut Field, usize)> {
        if !self.menus.is_empty() {
            return None;
        }
        match &mut self.over {
            Some(Over::Palette(p)) => return Some((&mut p.field, 3)),
            Some(Over::Dialog(Dialog::Batch(b))) => return Some((&mut b.fields[b.active], 3 + b.active)),
            Some(_) => return None,
            None => {}
        }
        match self.focus {
            Focus::List => None,
            Focus::Address => Some((&mut self.address, 0)),
            Focus::Rename => self.rename.as_mut().map(|r| (&mut r.field, 2)),
            Focus::Search => {
                let t = &mut self.tabs[self.tab];
                t.panes[t.active].search.as_mut().map(|s| (&mut s.field, 1))
            }
        }
    }

    pub fn field_font(index: usize) -> Font {
        if index == 3 { Font::Title } else { Font::Body }
    }

    // ------------------------------------------------ souris

    pub fn mouse_move(&mut self, g: &mut Gfx, x: f32, y: f32) {
        self.ui.point(x, y);
        self.watch_side(x, y);
        if !self.menus.is_empty() {
            self.menu_hover();
        }
        let f = self.frame();
        match self.hold.clone() {
            Hold::None => {}
            Hold::Item { x: x0, y: y0, .. } => {
                if (x - x0).abs().max((y - y0).abs()) > 5.0 {
                    self.hold = Hold::None;
                    self.ui.pressed = None;
                    let trash = self.pane().place == Place::Trash && self.pane().search.is_none();
                    let paths = self.pane().selected_paths();
                    if !paths.is_empty() && !trash {
                        self.requests.push(Request::DragFiles(paths));
                    }
                }
            }
            Hold::Band { .. } => self.move_band(),
            Hold::Scroll { id, grab } => self.drag_scroll(id, y - grab),
            Hold::Side => {
                self.s.side = x.clamp(150.0, 420.0);
                self.changed();
                self.redraw();
            }
            Hold::Preview => {
                self.s.preview_width = (f.main.right().max(f.preview.right()) - x).clamp(220.0, (self.size.0 * 0.6).max(220.0));
                self.changed();
                self.redraw();
            }
            Hold::Split => {
                self.tabs[self.tab].split = ((x - f.main.x) / f.main.w.max(1.0)).clamp(0.2, 0.8);
                self.redraw();
            }
            Hold::Column { index, x: x0, width } => {
                // Le bord gauche d'une colonne se déplace : vers la gauche, elle s'élargit.
                self.s.columns[index] = (width + x0 - x).clamp(60.0, 400.0);
                self.changed();
                self.redraw();
            }
            Hold::Tab { id, x: x0, moved } => {
                if !moved && (x - x0).abs() < 6.0 {
                    return;
                }
                self.hold = Hold::Tab { id, x: x0, moved: true };
                let width = self.tab_width();
                let from = self.tabs.iter().position(|t| t.id == id).unwrap_or(0);
                let to = (((x - self.tabs_left()) / width).max(0.0) as usize).min(self.tabs.len() - 1);
                if from != to {
                    let t = self.tabs.remove(from);
                    self.tabs.insert(to, t);
                    self.tab = to;
                    self.changed();
                }
                self.ui.touch(f.title);
            }
            Hold::Zoom => {
                let r = self.zoom_rect();
                self.s.zoom = (90.0 + ((x - r.x) / r.w).clamp(0.0, 1.0) * 310.0).round();
                self.rezoomed();
            }
            Hold::Field => {
                let rects = self.text_rects;
                if let Some((field, i)) = self.active_field() {
                    field.drag(g, x - rects[i].x, Self::field_font(i));
                    self.ui.touch(rects[i].inset(-12.0, -8.0));
                }
            }
        }
    }

    fn watch_side(&mut self, x: f32, y: f32) {
        let side = self.frame().side;
        if self.side_hot != side.has(x, y) {
            self.side_hot = !self.side_hot;
            self.ui.touch(Rect::new(side.right() - 18.0, side.y, 18.0, side.h));
        }
    }

    pub fn mouse_leave(&mut self) {
        self.ui.point(-1.0, -1.0);
        self.watch_side(-1.0, -1.0);
        self.hide_tip();
    }

    fn hide_tip(&mut self) {
        if std::mem::take(&mut self.tip_shown) {
            self.redraw();
        }
    }

    pub fn mouse_down(&mut self, g: &mut Gfx, button: Button, x: f32, y: f32, clicks: u32) {
        self.ui.now = self.ui.now.max(self.now());
        self.ui.point(x, y);
        self.hide_tip();
        match button {
            Button::Back => return self.run(Cmd::Back),
            Button::Forward => return self.run(Cmd::Forward),
            _ => {}
        }
        let zone = self.ui.at(x, y).map(|(a, z)| (a, z.act.clone(), z.rect));
        // Un clic hors du menu le ferme, sans rien déclencher dessous.
        if !self.menus.is_empty() && !matches!(zone, Some((_, Act::MenuItem(..) | Act::Wall | Act::Cmd(_), _))) {
            self.close_menus();
            if button != Button::Right {
                return;
            }
            self.ui.point(x, y);
        }
        let Some((area, act, rect)) = zone.filter(|z| z.1 != Act::Dismiss || self.over.is_some()) else {
            self.commit_rename();
            self.focus = Focus::List;
            return self.redraw();
        };
        let typing = matches!(act, Act::AddressBar | Act::SearchBar | Act::Input(_) | Act::ClearSearch);
        if self.focus == Focus::Rename && act != Act::Input(2) {
            self.commit_rename();
        } else if self.focus == Focus::Address && !typing {
            self.focus = Focus::List;
            self.redraw();
        }
        // Le volet cliqué devient le volet actif.
        if matches!(area, Area::Left | Area::Right) && self.tab().panes.len() > 1 {
            let p = (area == Area::Right) as usize;
            if self.tab().active != p {
                self.tabs[self.tab].active = p;
                self.redraw();
            }
        }
        match button {
            Button::Middle => return self.middle_click(act),
            Button::Right => return self.right_click(act, x, y),
            _ => {}
        }
        self.ui.pressed = Some(act.clone());
        self.ui.touch(rect.inset(-3.0, -3.0));
        match act {
            Act::Item(p, at) => self.click_item(p, at, x, y, clicks),
            Act::Empty(p) => {
                self.focus = Focus::List;
                let keep = self.mods.ctrl || self.mods.shift;
                let body = self.body(self.tab, p);
                let pane = &mut self.tabs[self.tab].panes[p];
                let base = if keep { pane.selected().collect() } else { Vec::new() };
                if !keep {
                    pane.clear();
                }
                let start = (x - body.x, y - body.y + pane.scroll);
                self.hold = Hold::Band { pane: p, start, base };
                self.redraw_main();
            }
            Act::Scroll(id) => {
                let (track, scroll, whole) = self.scroll_state(id);
                let thumb = scroll_thumb(track, scroll, whole);
                // Un clic dans le vide amène la barre sous le curseur.
                let grab = if thumb.has(thumb.x, y) { y - thumb.y } else { thumb.h / 2.0 };
                self.hold = Hold::Scroll { id, grab };
                self.drag_scroll(id, y - grab);
            }
            Act::SideEdge => self.hold = Hold::Side,
            Act::PreviewEdge => self.hold = Hold::Preview,
            Act::SplitEdge => self.hold = Hold::Split,
            Act::HeaderEdge(index) => self.hold = Hold::Column { index, x, width: self.s.columns[index] },
            Act::Tab(i) => {
                if i != self.tab {
                    self.show_tab(i);
                }
                self.hold = Hold::Tab { id: self.tabs[i].id, x, moved: false };
            }
            Act::Zoom => {
                self.hold = Hold::Zoom;
                self.mouse_move(g, x, y);
            }
            Act::AddressBar if self.focus != Focus::Address => self.edit_address(),
            Act::SearchBar if self.focus != Focus::Search => self.start_search(false),
            Act::AddressBar | Act::SearchBar | Act::Input(_) => {
                if let (Act::Input(i), Some(Over::Dialog(Dialog::Batch(b)))) = (&act, &mut self.over) {
                    b.active = (*i as usize).saturating_sub(3).min(b.fields.len() - 1);
                }
                let (rects, now, shift) = (self.text_rects, self.ui.now, self.mods.shift);
                if let Some((field, i)) = self.active_field() {
                    field.click(g, x - rects[i].x, Self::field_font(i), shift, clicks, now);
                    self.hold = Hold::Field;
                    self.redraw();
                }
            }
            _ => {}
        }
    }

    fn click_item(&mut self, p: usize, at: usize, x: f32, y: f32, clicks: u32) {
        self.focus = Focus::List;
        let m = self.mods;
        let pane = &mut self.tabs[self.tab].panes[p];
        // Quatre clics rapides ouvrent deux dossiers de suite.
        if clicks % 2 == 0 && !m.ctrl && !m.shift {
            self.hold = Hold::None;
            self.ui.pressed = None;
            return self.activate(at, false);
        }
        let mut alone = false;
        if m.shift {
            if pane.focus.is_none() {
                pane.anchor = at;
            }
            pane.extend_to(at);
        } else if m.ctrl {
            pane.set(at, !pane.is_chosen(at));
            pane.focus = Some(at);
            pane.anchor = at;
        } else if pane.is_chosen(at) {
            // Peut-être le début d'un déplacement de toute la sélection.
            alone = true;
            pane.focus = Some(at);
        } else {
            pane.only(at);
        }
        self.hold = Hold::Item { x, y, at, alone };
        self.redraw_main();
    }

    pub fn mouse_up(&mut self, button: Button, x: f32, y: f32) {
        if button != Button::Left {
            return;
        }
        let hold = std::mem::replace(&mut self.hold, Hold::None);
        let pressed = self.ui.pressed.take();
        self.ui.point(x, y);
        self.ui.touch(self.ui.hot_rect().inset(-3.0, -3.0));
        match hold {
            Hold::Item { at, alone: true, .. } => {
                self.pane_mut().only(at);
                return self.redraw_main();
            }
            Hold::None => {}
            Hold::Tab { .. } | Hold::Scroll { .. } | Hold::Band { .. } | Hold::Item { .. } => return self.redraw(),
            _ => return,
        }
        if let Some(act) = pressed.filter(|a| self.ui.is_hot(a)) {
            self.perform(act);
        }
    }

    fn middle_click(&mut self, act: Act) {
        match act {
            Act::Tab(i) | Act::CloseTab(i) => self.close_tab(i),
            Act::Go(p) | Act::Drive(p) => self.open_tab(p, false),
            Act::Crumb(i) => {
                if let Some((_, place)) = self.crumbs().into_iter().nth(i) {
                    self.open_tab(place, false);
                }
            }
            Act::Item(p, at) => {
                let pane = &self.tabs[self.tab].panes[p];
                if pane.item(at).is_some_and(|i| i.is_dir())
                    && let Some(path) = pane.path(at)
                {
                    self.open_tab(Place::Dir(path), false);
                }
            }
            _ => {}
        }
    }

    fn right_click(&mut self, act: Act, x: f32, y: f32) {
        self.target = None;
        match act {
            Act::Item(p, at) => {
                let pane = &mut self.tabs[self.tab].panes[p];
                if !pane.is_chosen(at) {
                    pane.only(at);
                }
                pane.focus = Some(at);
                self.open_item_menu(x, y);
            }
            Act::Empty(p) => {
                self.tabs[self.tab].panes[p].clear();
                self.open_folder_menu(x, y);
            }
            Act::Go(place) | Act::Drive(place) => self.open_place_menu(place, x, y),
            Act::Crumb(i) => {
                if let Some((_, place)) = self.crumbs().into_iter().nth(i) {
                    self.open_place_menu(place, x, y);
                }
            }
            Act::Recent(path) => {
                self.target = Some(vec![path]);
                self.open_item_menu(x, y);
            }
            Act::Block(i) => {
                if let Some(s) = self.pane().space.as_ref().filter(|s| !s.map.is_group(i)) {
                    self.target = Some(vec![s.map.path(i)]);
                    self.open_item_menu(x, y);
                }
            }
            Act::Tab(i) => {
                self.show_tab(i);
                self.open_tab_menu(x, y);
            }
            Act::Header(..) | Act::Filter(..) => self.open_view_menu(x, y),
            _ => {}
        }
        self.redraw();
    }

    /// Effet d'un clic complet.
    pub fn perform(&mut self, act: Act) {
        match act {
            Act::Cmd(c) => {
                let from_menu = !self.menus.is_empty();
                if from_menu {
                    self.menus.clear();
                    self.redraw();
                }
                self.run(c);
                if from_menu {
                    self.target = None;
                }
            }
            Act::CloseTab(i) => self.close_tab(i),
            Act::Go(p) | Act::Drive(p) if self.mods.ctrl => self.open_tab(p, false),
            Act::Go(p) | Act::Drive(p) => self.go(p),
            Act::Crumb(i) => {
                if let Some((_, place)) = self.crumbs().into_iter().nth(i) {
                    self.go(place);
                }
            }
            Act::CrumbMenu(i) => self.open_crumb_menu(i),
            Act::ClearSearch => self.end_search(),
            Act::Header(p, sort) => {
                self.tabs[self.tab].active = p;
                self.look(|l| {
                    if l.sort == sort {
                        l.ascending = !l.ascending;
                    } else {
                        l.sort_by(sort);
                    }
                });
            }
            Act::Filter(p, sort) => {
                self.tabs[self.tab].active = p;
                self.open_filter_menu(sort);
            }
            Act::Chip(n) => self.press_chip(n),
            Act::MenuItem(level, i) => self.press_menu(level, i),
            Act::Row(i) => self.press_row(i),
            Act::Button(n) => self.press_button(n),
            Act::Pause(id) => {
                if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
                    j.progress.toggle_pause();
                }
            }
            Act::Cancel(id) => {
                if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
                    j.progress.cancel();
                }
            }
            Act::Recent(path) => self.open_path(path, false, false),
            Act::Block(i) => self.press_block(i),
            Act::Minimize => self.requests.push(Request::Minimize),
            Act::Maximize => self.requests.push(Request::Maximize),
            Act::Close => self.requests.push(Request::Close),
            Act::Dismiss => {
                self.over = None;
                self.redraw();
            }
            _ => {}
        }
        self.redraw();
    }

    pub fn wheel(&mut self, notches: f32, x: f32, y: f32) {
        self.hide_tip();
        let step = -notches * 96.0;
        if !self.menus.is_empty() {
            return self.scroll_menu(step, x, y);
        }
        let area = self.ui.at(x, y).map(|z| z.0);
        if self.over.is_some() {
            self.scroll_over(step);
            return self.redraw();
        }
        let f = self.frame();
        if area == Some(Area::Side) {
            self.side_scroll = (self.side_scroll + step).clamp(0.0, (self.side_height - f.side.h).max(0.0));
            self.ui.touch(f.side);
        } else if area == Some(Area::Preview) {
            self.preview_scroll = (self.preview_scroll + step).max(0.0);
            self.ui.touch(f.preview);
        } else if self.mods.ctrl {
            self.zoom(notches);
        } else {
            let p = if self.tab().panes.len() > 1 && self.pane_rect(1).has(x, y) { 1 } else { 0 };
            let body = self.body(self.tab, p);
            let pane = &mut self.tabs[self.tab].panes[p];
            pane.goal += step;
            pane.clamp(body.h);
            if self.rename.is_some() {
                self.commit_rename();
            }
            self.redraw_main();
        }
    }

    /// (piste, défilement, hauteur totale) d'une barre.
    fn scroll_state(&self, id: Scroller) -> (Rect, f32, f32) {
        match id {
            Scroller::Pane(p) => {
                let pane = &self.tab().panes[p];
                (self.body(self.tab, p), pane.goal, pane.layout.height)
            }
            Scroller::Side => (self.frame().side, self.side_scroll, self.side_height),
            Scroller::Preview | Scroller::Over => (Rect::new(0.0, 0.0, 1.0, 1.0), 0.0, 1.0),
        }
    }

    fn drag_scroll(&mut self, id: Scroller, top: f32) {
        let (track, _, whole) = self.scroll_state(id);
        let thumb = scroll_thumb(track, 0.0, whole);
        let t = ((top - track.y) / (track.h - thumb.h).max(1.0)).clamp(0.0, 1.0);
        let to = t * (whole - track.h).max(0.0);
        match id {
            Scroller::Pane(p) => {
                let pane = &mut self.tabs[self.tab].panes[p];
                pane.goal = to;
                pane.scroll = to;
            }
            _ => self.side_scroll = to,
        }
        self.redraw();
    }

    /// Rectangle de sélection dans le contenu du volet, s'il y en a un.
    pub fn band(&self, p: usize) -> Option<Rect> {
        let Hold::Band { pane, start, .. } = &self.hold else { return None };
        let body = self.body(self.tab, p);
        let scroll = self.tab().panes[p].scroll;
        (*pane == p).then(|| {
            let (x, y) = self.ui.mouse;
            Rect::span(*start, (x - body.x, y - body.y + scroll))
        })
    }

    fn move_band(&mut self) {
        let Hold::Band { pane, base, .. } = self.hold.clone() else { return };
        let Some(r) = self.band(pane) else { return };
        let p = &mut self.tabs[self.tab].panes[pane];
        if !p.is_list() || r.w.max(r.h) < 3.0 {
            return;
        }
        let inside = Layout::touching(&p.layout, r);
        p.clear();
        base.iter().chain(&inside).for_each(|&i| p.set(i, true));
        if let Some(&last) = inside.last() {
            p.focus = Some(last);
            p.anchor = inside[0];
        }
        self.redraw_main();
    }

    // ------------------------------------------------ clavier

    pub fn char(&mut self, c: u16) {
        let now = self.now();
        self.ui.now = self.ui.now.max(now);
        if let Some((field, i)) = self.active_field() {
            if field.char(c, now) == Reply::Changed {
                self.edited(i);
            }
            return;
        }
        if !self.menus.is_empty() || self.over.is_some() || self.mods.ctrl || c < 32 {
            return;
        }
        // Aller à l'élément dont le nom commence par ce qui est tapé.
        let c = fold(char::from_u32(c as u32).unwrap_or(' '));
        if now - self.typed.1 > 0.9 {
            self.typed.0.clear();
        }
        if c == ' ' && self.typed.0.is_empty() {
            return self.run(Cmd::QuickLook);
        }
        self.typed.0.push(c);
        self.typed.1 = now;
        let typed = self.typed.0.clone();
        let pane = self.pane_mut();
        let n = pane.order.len();
        // La même lettre répétée passe au suivant.
        let same = typed.iter().all(|&t| t == typed[0]);
        let wanted = if same { &typed[..1] } else { &typed[..] };
        let from = pane.focus.map_or(0, |f| if same { f + 1 } else { f });
        let mut folded = Vec::new();
        let hit = (0..n).map(|i| (from + i) % n).find(|&i| {
            fold_wide(pane.name(i), &mut folded);
            folded.starts_with(wanted)
        });
        if let Some(i) = hit {
            pane.only(i);
            pane.reveal_later = Some(i);
            self.redraw_main();
        }
    }

    /// Le texte d'un champ a changé.
    fn edited(&mut self, field: usize) {
        match field {
            1 => self.search_changed(if self.pane().search.as_ref().is_some_and(|s| s.inside) { 0.35 } else { 0.12 }),
            2 => {
                if let Some(r) = &mut self.rename {
                    r.error = ops::bad_name(&r.field.string());
                }
            }
            0 => {}
            _ => self.over_edited(),
        }
        self.redraw();
    }

    /// `true` si la touche a servi.
    pub fn key(&mut self, vk: u16) -> bool {
        let now = self.now();
        self.ui.now = self.ui.now.max(now);
        self.hide_tip();
        let (m, k) = (self.mods, VIRTUAL_KEY(vk));
        if !self.menus.is_empty() {
            self.menu_key(k);
            self.redraw();
            return true;
        }
        if self.over.is_some() && self.over_key(k) {
            self.redraw();
            return true;
        }
        if k == VK_ESCAPE {
            self.escape();
            self.redraw();
            return true;
        }
        let owner = self.window;
        if let Some((field, i)) = self.active_field() {
            match (k, i) {
                (VK_RETURN, 0) => {
                    let text = self.address.string();
                    self.focus = Focus::List;
                    self.go_text(&text);
                }
                (VK_RETURN, 2) => self.commit_rename(),
                (VK_TAB, 2) => {
                    // Enchaîner les renommages, comme dans l'Explorateur.
                    let n = self.pane().order.len();
                    let next = self.pane().focus.map(|f| if m.shift { f.saturating_sub(1) } else { (f + 1).min(n - 1) });
                    self.commit_rename();
                    if let Some(f) = next {
                        self.pane_mut().only(f);
                        self.pane_mut().wanted.clear();
                        self.start_rename();
                    }
                }
                (VK_RETURN | VK_DOWN | VK_TAB, 1) => {
                    self.focus = Focus::List;
                    let pane = self.pane_mut();
                    if pane.count == 0 && !pane.order.is_empty() {
                        pane.only(0);
                    }
                }
                _ => match field.key(vk, m, owner, now) {
                    Reply::Changed => self.edited(i),
                    Reply::Moved => {}
                    Reply::Ignored => return self.global_key(vk),
                },
            }
            self.redraw();
            return true;
        }
        if self.over.is_some() {
            return true;
        }
        self.global_key(vk) || self.list_key(k)
    }

    fn global_key(&mut self, vk: u16) -> bool {
        let m = self.mods;
        if m.ctrl && !m.shift && !m.alt && (VK_1.0..=VK_9.0).contains(&vk) {
            let i = (vk - VK_1.0) as usize;
            let last = self.tabs.len() - 1;
            self.show_tab(if i == 8 { last } else { i.min(last) });
            return true;
        }
        let Some(cmd) = shortcut(vk, m) else { return false };
        self.run(cmd);
        true
    }

    fn escape(&mut self) {
        if self.over.take().is_some() {
            return;
        }
        if self.hold != Hold::None {
            self.hold = Hold::None;
            return;
        }
        match self.focus {
            Focus::Rename => {
                self.rename = None;
                self.focus = Focus::List;
            }
            Focus::Address => self.focus = Focus::List,
            _ if self.pane().search.is_some() => self.end_search(),
            _ if self.full_screen => self.requests.push(Request::FullScreen),
            _ => self.pane_mut().clear(),
        }
    }

    fn list_key(&mut self, k: VIRTUAL_KEY) -> bool {
        let m = self.mods;
        if let Some(cmd) = list_shortcut(k.0, m) {
            self.run(cmd);
            return true;
        }
        if k == VK_APPS {
            let (x, y) = self.menu_corner();
            if self.pane().count > 0 { self.open_item_menu(x, y) } else { self.open_folder_menu(x, y) }
            return true;
        }
        let body = self.body(self.tab, self.tab().active);
        let pane = self.pane_mut();
        if !pane.is_list() || pane.order.is_empty() {
            return false;
        }
        let last = pane.order.len() - 1;
        let columns = pane.layout.rect(0).w < body.w * 0.75;
        let to = match (k, pane.focus) {
            (VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT, None) => 0,
            (VK_UP, Some(f)) => pane.layout.vertical(f, false),
            (VK_DOWN, Some(f)) => pane.layout.vertical(f, true),
            (VK_LEFT, Some(f)) if columns => f.saturating_sub(1),
            (VK_RIGHT, Some(f)) if columns => (f + 1).min(last),
            (VK_PRIOR, f) => pane.layout.page(f.unwrap_or(0), -(body.h - 60.0)),
            (VK_NEXT, f) => pane.layout.page(f.unwrap_or(0), body.h - 60.0),
            (VK_HOME, _) => 0,
            (VK_END, _) => last,
            (VK_SPACE, Some(f)) if m.ctrl => {
                pane.set(f, !pane.is_chosen(f));
                self.redraw_main();
                return true;
            }
            _ => return false,
        };
        if m.shift {
            if pane.focus.is_none() {
                pane.anchor = 0;
            }
            pane.extend_to(to);
        } else if m.ctrl {
            pane.focus = Some(to);
        } else {
            pane.only(to);
        }
        pane.reveal(to, body.h);
        self.redraw_main();
        true
    }

    // ------------------------------------------------ dépôt de fichiers

    /// Où tomberait un fichier lâché ici ; l'emplacement est mis en évidence.
    pub fn drag_over(&mut self, x: f32, y: f32) -> Option<Place> {
        let now = self.now();
        self.ui.now = self.ui.now.max(now);
        self.ui.mouse = (x, y);
        let zone = self.ui.at(x, y).map(|(a, z)| (a, z.act.clone(), z.rect));
        let whole = |app: &App, p: usize| {
            let pane: &Pane = &app.tab().panes[p.min(app.tab().panes.len() - 1)];
            pane.dir().map(|d| (Place::Dir(d), app.pane_rect(p)))
        };
        let found = zone.and_then(|(area, act, r)| match act {
            Act::Item(p, at) => {
                let pane = &self.tab().panes[p];
                match (pane.item(at).filter(|i| i.is_dir()), pane.path(at)) {
                    (Some(_), Some(path)) if !pane.is_chosen(at) || self.hold != Hold::None => Some((Place::Dir(path), r)),
                    _ => whole(self, p),
                }
            }
            Act::Go(place @ (Place::Dir(_) | Place::Trash)) | Act::Drive(place) => Some((place, r)),
            Act::Crumb(i) => self.crumbs().into_iter().nth(i).filter(|c| c.1.dir().is_some()).map(|c| (c.1, r)),
            Act::Tab(i) => self.tabs[i].panes[self.tabs[i].active].dir().map(|d| (Place::Dir(d), r)),
            _ if area == Area::Right => whole(self, 1),
            _ if area == Area::Left => whole(self, 0),
            _ => None,
        });
        // Près du haut ou du bas, la liste défile.
        for p in 0..self.tab().panes.len() {
            let body = self.body(self.tab, p);
            let edge = (y - body.bottom() + 34.0).max(0.0) - (body.y + 34.0 - y).max(0.0);
            if body.has(x, y) && edge != 0.0 {
                let pane = &mut self.tabs[self.tab].panes[p];
                pane.goal += edge;
                pane.clamp(body.h);
                self.redraw_main();
            }
        }
        let old = self.drop_on.as_ref().map(|d| (d.0.clone(), d.1));
        if old != found {
            self.drop_on = found.clone().map(|(p, r)| (p, r, now));
            self.redraw();
        }
        found.map(|f| f.0)
    }

    pub fn drag_end(&mut self) {
        if self.drop_on.take().is_some() {
            self.redraw();
        }
    }

    pub fn dropped(&mut self, files: Vec<PathBuf>, on: Place, moving: bool) {
        self.drag_end();
        match on {
            Place::Trash => {
                self.target = Some(files);
                self.run(Cmd::Recycle);
                self.target = None;
            }
            Place::Dir(d) => self.transfer(files, tidy(&d), moving, false),
            _ => {}
        }
    }

    // ------------------------------------------------ temps qui passe

    pub fn tick_input(&mut self, now: f64) {
        // Faire défiler quand le rectangle de sélection atteint un bord.
        if let Hold::Band { pane, .. } = self.hold {
            let body = self.body(self.tab, pane);
            let y = self.ui.mouse.1;
            let over = (y - body.bottom() + 12.0).max(0.0) - (body.y + 12.0 - y).max(0.0);
            if over != 0.0 {
                let p = &mut self.tabs[self.tab].panes[pane];
                p.goal += over.clamp(-60.0, 60.0) * 0.5;
                p.clamp(body.h);
                p.scroll = p.goal;
                self.move_band();
            }
        }
        // Un dossier survolé longtemps pendant un glissement s'ouvre.
        if let Some((place, _, since)) = self.drop_on.clone()
            && now - since > 0.9
        {
            let (x, y) = self.ui.mouse;
            match self.ui.at(x, y).map(|z| z.1.act.clone()) {
                Some(Act::Tab(i)) if i != self.tab => self.show_tab(i),
                Some(Act::Item(p, at)) if self.tab().panes[p].item(at).is_some_and(|i| i.is_dir()) => {
                    self.tabs[self.tab].active = p;
                    self.go(place);
                }
                _ => {}
            }
            if let Some(d) = &mut self.drop_on {
                d.2 = f64::INFINITY;
            }
        }
        let rects = self.text_rects;
        if let Some((_, i)) = self.active_field() {
            self.ui.touch(rects[i].inset(-4.0, -4.0));
        }
        if !self.tip_shown && self.tip_due().is_some_and(|t| t <= now) {
            self.tip_shown = true;
            self.redraw();
        }
    }

    fn tip_due(&self) -> Option<f64> {
        let quiet = self.hold == Hold::None && self.menus.is_empty() && self.drop_on.is_none();
        let act = self.ui.hot.as_ref()?;
        (quiet && !self.tip_shown && self.has_tip(act)).then_some(self.ui.hot_since + 0.65)
    }

    pub fn next_input_tick(&self, now: f64) -> Vec<f64> {
        let mut next: Vec<f64> = self.tip_due().into_iter().collect();
        if matches!(self.hold, Hold::Band { .. }) {
            next.push(now + 0.016);
        }
        if let Some((_, _, since)) = self.drop_on.as_ref().filter(|d| d.2.is_finite()) {
            next.push(since + 0.92);
        }
        let typing = self.focus != Focus::List || matches!(self.over, Some(Over::Palette(_) | Over::Dialog(Dialog::Batch(_))));
        if typing && self.active_window {
            next.push(now + 0.26);
        }
        next
    }
}
