//! Socle de l'interface : zones sensibles, survol, animations, éléments communs.
//!
//! Chaque région redessinée redéclare ses zones sensibles ; rien d'autre n'est à
//! tenir à jour. Seul le rectangle qui a changé est repeint.

use crate::cmd::{Cmd, Place};
use crate::gfx::{Align, Color, Font, Gfx, Rect, Shade};
use crate::listing::Sort;
use crate::theme::Theme;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(usize)]
pub enum Area {
    Title,
    Bar,
    Side,
    Left,
    Right,
    Preview,
    Status,
    /// Cartes flottantes : barre d'actions, copies en cours, messages.
    Float,
    /// Menus, fenêtres et palette.
    Over,
}

pub const AREAS: usize = 9;

/// Effet d'un clic sur une zone.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Act {
    /// Arrête le clic, sans rien faire.
    Wall,
    Cmd(Cmd),
    Tab(usize),
    CloseTab(usize),
    Go(Place),
    Drive(Place),
    Crumb(usize),
    CrumbMenu(usize),
    AddressBar,
    SearchBar,
    ClearSearch,
    /// Volet, position affichée.
    Item(usize, usize),
    Empty(usize),
    Header(usize, Sort),
    /// Bouton de filtre d'une colonne.
    Filter(usize, Sort),
    HeaderEdge(usize),
    Scroll(Scroller),
    SideEdge,
    PreviewEdge,
    SplitEdge,
    Zoom,
    Chip(u8),
    MenuItem(usize, usize),
    Row(usize),
    Button(u8),
    Input(u8),
    Pause(u64),
    Cancel(u64),
    Toast,
    Recent(PathBuf),
    Block(u32),
    Minimize,
    Maximize,
    Close,
    /// Fond d'une fenêtre flottante : un clic la ferme.
    Dismiss,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Scroller {
    Pane(usize),
    Side,
    Preview,
    Over,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Cursor {
    #[default]
    Arrow,
    Hand,
    Text,
    Width,
}

pub struct Zone {
    pub rect: Rect,
    pub act: Act,
    pub cursor: Cursor,
}

struct Anim {
    value: f32,
    seen: f64,
}

pub struct Ui {
    pub t: Theme,
    pub now: f64,
    dt: f32,
    pub mouse: (f32, f32),
    pub hot: Option<Act>,
    hot_rect: Rect,
    /// Instant où le survol actuel a commencé, pour les bulles d'aide.
    pub hot_since: f64,
    pub pressed: Option<Act>,
    zones: [Vec<Zone>; AREAS],
    area: Area,
    anims: HashMap<u64, Anim>,
    /// À repeindre à la prochaine image.
    dirty: Rect,
    /// En cours de peinture.
    clip: Rect,
    /// Sans animations (essais, ou réglage de Windows).
    pub still: bool,
}

pub fn union(a: Rect, b: Rect) -> Rect {
    if a.w <= 0.0 || a.h <= 0.0 {
        b
    } else if b.w <= 0.0 || b.h <= 0.0 {
        a
    } else {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
    }
}

fn key_of(key: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Plain,
    Accent,
    Danger,
}

impl Ui {
    pub fn new(t: Theme) -> Ui {
        Ui {
            t,
            now: 0.0,
            dt: 0.0,
            mouse: (-1.0, -1.0),
            hot: None,
            hot_rect: Rect::default(),
            hot_since: 0.0,
            pressed: None,
            zones: Default::default(),
            area: Area::Title,
            anims: HashMap::new(),
            dirty: Rect::default(),
            clip: Rect::default(),
            still: false,
        }
    }

    // ------------------------------------------------ peinture

    /// Marque une région à repeindre.
    pub fn touch(&mut self, r: Rect) {
        self.dirty = union(self.dirty, r);
    }

    pub fn dirty(&self) -> Option<Rect> {
        (self.dirty.w > 0.0 && self.dirty.h > 0.0).then_some(self.dirty)
    }

    pub fn begin(&mut self, now: f64, clip: Rect) {
        self.dt = ((now - self.now) as f32).clamp(0.0, 0.05);
        self.now = now;
        self.clip = clip;
        self.dirty = Rect::default();
        if self.anims.len() > 600 {
            self.anims.retain(|_, a| now - a.seen < 1.0);
        }
    }

    /// Ouvre une région ; `false` si elle n'est pas à repeindre (ses zones restent valables).
    pub fn enter(&mut self, area: Area, r: Rect) -> bool {
        if !r.meets(&self.clip) {
            return false;
        }
        self.area = area;
        self.zones[area as usize].clear();
        true
    }

    pub fn leave(&mut self, area: Area) {
        self.zones[area as usize].clear();
    }

    /// Ce rectangle est-il à dessiner ?
    pub fn shows(&self, r: Rect) -> bool {
        r.meets(&self.clip)
    }

    pub fn zone(&mut self, rect: Rect, act: Act) {
        self.zone_as(rect, act, Cursor::Arrow);
    }

    pub fn zone_as(&mut self, rect: Rect, act: Act, cursor: Cursor) {
        self.zones[self.area as usize].push(Zone { rect, act, cursor });
    }

    // ------------------------------------------------ souris

    pub fn at(&self, x: f32, y: f32) -> Option<(Area, &Zone)> {
        const TOP_FIRST: [Area; AREAS] = [
            Area::Over,
            Area::Float,
            Area::Title,
            Area::Bar,
            Area::Side,
            Area::Preview,
            Area::Status,
            Area::Left,
            Area::Right,
        ];
        TOP_FIRST.iter().find_map(|&a| {
            let zones = &self.zones[a as usize];
            zones.iter().rev().find(|z| z.rect.has(x, y)).map(|z| (a, z))
        })
    }

    /// Met à jour l'élément survolé.
    pub fn point(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        let (act, rect) = self.at(x, y).map_or((None, Rect::default()), |(_, z)| (Some(z.act.clone()), z.rect));
        if act != self.hot {
            self.touch(self.hot_rect.inset(-3.0, -3.0));
            self.touch(rect.inset(-3.0, -3.0));
            self.hot = act;
            self.hot_rect = rect;
            self.hot_since = self.now;
        }
    }

    pub fn cursor(&self) -> Cursor {
        self.at(self.mouse.0, self.mouse.1).map_or(Cursor::Arrow, |(_, z)| z.cursor)
    }

    pub fn hot_rect(&self) -> Rect {
        self.hot_rect
    }

    pub fn is_hot(&self, act: &Act) -> bool {
        self.hot.as_ref() == Some(act)
    }

    // ------------------------------------------------ animations

    /// Fait glisser une valeur vers `target` ; repeint `r` tant qu'elle bouge.
    /// La première fois, elle part de `start`.
    pub fn ease(&mut self, key: impl Hash, start: f32, target: f32, rate: f32, r: Rect) -> f32 {
        if self.still {
            return target;
        }
        let (now, dt) = (self.now, self.dt);
        let a = self.anims.entry(key_of(&key)).or_insert(Anim { value: start, seen: now });
        a.seen = now;
        a.value += (target - a.value) * (1.0 - (-dt * rate).exp());
        if (target - a.value).abs() < 0.004 * target.abs().max(1.0) {
            a.value = target;
        }
        let v = a.value;
        if v != target {
            self.touch(r);
        }
        v
    }

    /// Temps écoulé depuis l'image précédente.
    pub fn step(&self) -> f32 {
        self.dt
    }

    pub fn area(&self) -> Area {
        self.area
    }

    pub fn forget(&mut self, key: impl Hash) {
        self.anims.remove(&key_of(&key));
    }

    /// Intensité du survol, entre 0 et 1.
    pub fn glow(&mut self, act: &Act, r: Rect) -> f32 {
        let on = self.is_hot(act) && self.pressed.as_ref().is_none_or(|p| p == act);
        self.ease(("survol", act), 0.0, on as u8 as f32, 26.0, r)
    }

    fn surface(&self, glow: f32, act: &Act) -> Color {
        if self.pressed.as_ref() == Some(act) && self.is_hot(act) { self.t.press } else { self.t.hover.alpha(glow) }
    }

    // ------------------------------------------------ éléments

    pub fn icon_button(&mut self, g: &mut Gfx, r: Rect, glyph: char, act: Act, enabled: bool, on: bool) {
        if enabled {
            self.zone(r, act.clone());
        }
        if !self.shows(r) {
            return;
        }
        let glow = if enabled { self.glow(&act, r) } else { 0.0 };
        if on {
            g.round(r, 7.0, self.t.select);
        }
        if glow > 0.0 {
            g.round(r, 7.0, self.surface(glow, &act));
        }
        let c = if !enabled {
            self.t.faint.alpha(0.45)
        } else if on {
            self.t.accent
        } else {
            self.t.soft.mix(self.t.text, glow)
        };
        g.icon(glyph, r.cx(), r.cy(), Font::Icon, c);
    }

    pub fn button_width(&self, g: &mut Gfx, glyph: Option<char>, label: &str) -> f32 {
        g.width(label, Font::Strong) + 28.0 + if glyph.is_some() { 22.0 } else { 0.0 }
    }

    pub fn button(&mut self, g: &mut Gfx, r: Rect, glyph: Option<char>, label: &str, act: Act, tone: Tone) {
        self.zone(r, act.clone());
        if !self.shows(r) {
            return;
        }
        let glow = self.glow(&act, r);
        let down = self.pressed.as_ref() == Some(&act) && self.is_hot(&act);
        let (back, front) = match tone {
            Tone::Plain => (self.t.field.mix(self.t.press, glow), self.t.text),
            Tone::Accent => (self.t.accent, self.t.on_accent),
            Tone::Danger => (self.t.danger, crate::gfx::rgb(if self.t.dark { 0x1a0a0c } else { 0xffffff })),
        };
        g.round(r, 8.0, back);
        if tone == Tone::Plain {
            g.outline(r, 8.0, 1.0, self.t.line);
        } else {
            let sheen = if down { -0.10 } else { glow * 0.14 };
            g.round(r, 8.0, crate::gfx::rgba(if sheen < 0.0 { 0 } else { 0xffffff }, sheen.abs()));
        }
        let mut inner = r.inset(12.0, 0.0);
        if let Some(c) = glyph {
            let i = inner.take_left(22.0);
            g.icon(c, i.x + 8.0, i.cy(), Font::Icon, front);
            g.text(label, inner, Font::Strong, front, Align::Left);
        } else {
            g.text(label, inner, Font::Strong, front, Align::Center);
        }
    }

    pub fn chip_width(g: &mut Gfx, label: &str, dot: bool) -> f32 {
        g.width(label, Font::Small) + 22.0 + if dot { 14.0 } else { 0.0 }
    }

    /// Pastille à bascule. Retourne sa largeur.
    pub fn chip(&mut self, g: &mut Gfx, x: f32, y: f32, label: &str, dot: Option<Color>, act: Act, on: bool) -> f32 {
        let w = Self::chip_width(g, label, dot.is_some());
        let r = Rect::new(x, y, w, 27.0);
        self.zone(r, act.clone());
        if self.shows(r) {
            let glow = self.glow(&act, r);
            g.round(r, 13.5, if on { self.t.select } else { self.t.field.mix(self.t.press, glow) });
            g.outline(r, 13.5, 1.0, if on { self.t.accent.alpha(0.7) } else { self.t.line });
            let mut inner = r.inset(11.0, 0.0);
            if let Some(c) = dot {
                g.circle(inner.x + 4.0, inner.cy(), 4.0, c);
                inner.take_left(14.0);
            }
            g.text(label, inner.inset(-2.0, 0.0), Font::Small, if on { self.t.text } else { self.t.soft }, Align::Left);
        }
        w
    }

    pub fn switch(&mut self, g: &mut Gfx, r: Rect, act: Act, on: bool) {
        self.zone(r.inset(-6.0, -6.0), act.clone());
        if !self.shows(r) {
            return;
        }
        let v = self.ease(("bascule", &act), on as u8 as f32, on as u8 as f32, 22.0, r);
        g.round(r, r.h / 2.0, self.t.press.mix(self.t.accent, v));
        let x = r.x + r.h / 2.0 + (r.w - r.h) * v;
        g.circle(x, r.cy(), r.h / 2.0 - 3.0, self.t.soft.mix(self.t.on_accent, v));
    }

    /// Barre de défilement discrète, qui s'élargit au survol.
    pub fn scrollbar(&mut self, g: &mut Gfx, area: Rect, scroll: f32, whole: f32, id: Scroller) {
        if whole <= area.h + 1.0 {
            return;
        }
        let act = Act::Scroll(id);
        let track = Rect::new(area.right() - 14.0, area.y, 14.0, area.h);
        self.zone(track, act.clone());
        if !self.shows(track) {
            return;
        }
        let held = self.pressed.as_ref() == Some(&act);
        let wide = self.ease(("barre", &act), 0.0, (self.is_hot(&act) || held) as u8 as f32, 18.0, track);
        let thumb = scroll_thumb(track, scroll, whole);
        let w = 3.0 + 4.0 * wide;
        let r = Rect::new(track.right() - 4.0 - w, thumb.y + 2.0, w, thumb.h - 4.0);
        let c = if held { self.t.accent } else { self.t.text.alpha(0.20 + 0.22 * wide) };
        g.round(r, w / 2.0, c);
    }

    /// Barre horizontale remplie à `ratio`.
    pub fn meter(&mut self, g: &mut Gfx, r: Rect, ratio: f32, from: Color, to: Color) {
        g.round(r, r.h / 2.0, self.t.press);
        let w = (r.w * ratio.clamp(0.0, 1.0)).max(r.h);
        if ratio > 0.0 {
            g.gradient(Rect { w, ..r }, r.h / 2.0, from, to, false);
        }
    }
}

/// Partie mobile d'une barre de défilement.
pub fn scroll_thumb(track: Rect, scroll: f32, whole: f32) -> Rect {
    let h = (track.h * track.h / whole).max(34.0).min(track.h);
    let t = (scroll / (whole - track.h).max(1.0)).clamp(0.0, 1.0);
    Rect::new(track.x, track.y + (track.h - h) * t, track.w, h)
}
