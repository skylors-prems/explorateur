//! Champ de saisie : curseur, sélection, mots, copier-coller, annulation.

use crate::gfx::{Align, Font, Gfx, Rect, Shade};
use crate::shell;
use crate::theme::Theme;
use std::ops::Range;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Default, Clone)]
pub struct Field {
    pub text: Vec<u16>,
    caret: usize,
    anchor: usize,
    scroll: f32,
    /// Dernière action, pour que le curseur reste visible pendant la frappe.
    touched: f64,
    undo: Vec<(Vec<u16>, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reply {
    Ignored,
    Moved,
    Changed,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

fn is_word(c: u16) -> bool {
    char::from_u32(c as u32).is_none_or(char::is_alphanumeric)
}

impl Field {
    pub fn new(text: &str) -> Field {
        let mut f = Field::default();
        f.set(text);
        f
    }

    pub fn string(&self) -> String {
        String::from_utf16_lossy(&self.text)
    }

    pub fn set(&mut self, text: &str) {
        self.text = text.encode_utf16().collect();
        self.caret = self.text.len();
        self.anchor = self.caret;
        self.scroll = 0.0;
        self.undo.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn select(&mut self, range: Range<usize>) {
        self.anchor = range.start.min(self.text.len());
        self.caret = range.end.min(self.text.len());
    }

    pub fn select_all(&mut self) {
        self.select(0..self.text.len());
    }

    pub fn selection(&self) -> Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    fn before(&self, at: usize, word: bool) -> usize {
        let mut i = at;
        if word {
            while i > 0 && !is_word(self.text[i - 1]) {
                i -= 1;
            }
            while i > 0 && is_word(self.text[i - 1]) {
                i -= 1;
            }
        } else if i > 0 {
            i -= 1;
            // Ne jamais couper une paire (émoji).
            if i > 0 && (0xDC00..0xE000).contains(&self.text[i]) {
                i -= 1;
            }
        }
        i
    }

    fn after(&self, at: usize, word: bool) -> usize {
        let n = self.text.len();
        let mut i = at;
        if word {
            while i < n && is_word(self.text[i]) {
                i += 1;
            }
            while i < n && !is_word(self.text[i]) {
                i += 1;
            }
        } else if i < n {
            i += if (0xD800..0xDC00).contains(&self.text[i]) && i + 1 < n { 2 } else { 1 };
        }
        i
    }

    fn remember(&mut self) {
        if self.undo.last().is_none_or(|u| u.0 != self.text) {
            self.undo.push((self.text.clone(), self.caret));
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
        }
    }

    pub fn insert(&mut self, new: &[u16]) {
        self.remember();
        let r = self.selection();
        self.caret = r.start + new.len();
        self.text.splice(r, new.iter().copied());
        self.anchor = self.caret;
    }

    fn erase(&mut self, range: Range<usize>) -> Reply {
        if range.is_empty() {
            return Reply::Moved;
        }
        self.remember();
        self.caret = range.start;
        self.anchor = range.start;
        self.text.drain(range);
        Reply::Changed
    }

    pub fn char(&mut self, c: u16, now: f64) -> Reply {
        if c < 32 || c == 127 {
            return Reply::Ignored;
        }
        self.touched = now;
        self.insert(&[c]);
        Reply::Changed
    }

    pub fn key(&mut self, vk: u16, m: Mods, owner: HWND, now: f64) -> Reply {
        self.touched = now;
        let sel = self.selection();
        let to = match VIRTUAL_KEY(vk) {
            VK_LEFT if !m.shift && !sel.is_empty() => sel.start,
            VK_RIGHT if !m.shift && !sel.is_empty() => sel.end,
            VK_LEFT => self.before(self.caret, m.ctrl),
            VK_RIGHT => self.after(self.caret, m.ctrl),
            VK_HOME => 0,
            VK_END => self.text.len(),
            VK_BACK if !sel.is_empty() => return self.erase(sel),
            VK_BACK => return self.erase(self.before(self.caret, m.ctrl)..self.caret),
            VK_DELETE if !sel.is_empty() => return self.erase(sel),
            VK_DELETE => return self.erase(self.caret..self.after(self.caret, m.ctrl)),
            VK_A if m.ctrl => {
                self.select_all();
                return Reply::Moved;
            }
            VK_C | VK_X if m.ctrl => {
                if !sel.is_empty() {
                    shell::copy_text(owner, &String::from_utf16_lossy(&self.text[sel.clone()]));
                    if vk == VK_X.0 {
                        return self.erase(sel);
                    }
                }
                return Reply::Moved;
            }
            VK_V if m.ctrl => {
                let Some(text) = shell::paste_text(owner) else { return Reply::Moved };
                let line: Vec<u16> = text.trim_matches(['\r', '\n']).encode_utf16().map(|c| if c < 32 { 32 } else { c }).collect();
                self.insert(&line);
                return Reply::Changed;
            }
            VK_Z if m.ctrl => {
                let Some((text, caret)) = self.undo.pop() else { return Reply::Moved };
                self.text = text;
                self.caret = caret.min(self.text.len());
                self.anchor = self.caret;
                return Reply::Changed;
            }
            _ => return Reply::Ignored,
        };
        self.caret = to;
        if !m.shift {
            self.anchor = to;
        }
        Reply::Moved
    }

    /// Clic dans le champ : simple, double (mot) ou triple (tout).
    pub fn click(&mut self, g: &mut Gfx, x: f32, font: Font, shift: bool, clicks: u32, now: f64) {
        self.touched = now;
        let at = g.caret_at(&self.text, font, x + self.scroll);
        match clicks {
            1 => {
                self.caret = at;
                if !shift {
                    self.anchor = at;
                }
            }
            2 => {
                let mut a = at;
                while a > 0 && is_word(self.text[a - 1]) {
                    a -= 1;
                }
                let mut b = at;
                while b < self.text.len() && is_word(self.text[b]) {
                    b += 1;
                }
                self.select(a..b);
            }
            _ => self.select_all(),
        }
    }

    pub fn drag(&mut self, g: &mut Gfx, x: f32, font: Font) {
        self.caret = g.caret_at(&self.text, font, x + self.scroll);
    }

    /// Le curseur est-il dans sa phase visible ?
    pub fn blink(&self, now: f64) -> bool {
        ((now - self.touched) * 1.9) as i64 % 2 == 0
    }

    /// Dessine le texte dans `r` (sans cadre).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, g: &mut Gfx, t: &Theme, r: Rect, font: Font, focused: bool, hint: &str, now: f64) {
        if self.text.is_empty() {
            g.text(hint, r, font, t.faint, Align::Left);
        }
        let at = |g: &mut Gfx, i: usize| if i == 0 { 0.0 } else { g.width16(&self.text[..i], font) };
        let caret = at(g, self.caret);
        let whole = at(g, self.text.len());
        if focused {
            self.scroll = self.scroll.clamp((caret - r.w + 2.0).max(0.0), caret.max(0.0)).min((whole - r.w + 2.0).max(0.0));
        } else {
            self.scroll = 0.0;
        }
        let sel = self.selection();
        let (a, b) = (at(g, sel.start), at(g, sel.end));
        g.push_clip(r);
        let line = r.centered(r.w, 20.0);
        if focused && a < b {
            g.round(Rect::new(r.x + a - self.scroll, line.y, b - a, line.h), 3.0, t.accent.alpha(0.38));
        }
        let wide = Rect::new(r.x - self.scroll, r.y, whole.max(r.w) + 8.0, r.h);
        if focused {
            g.text16(&self.text, wide, font, t.text, Align::Left);
        } else {
            g.text16(&self.text, r, font, t.text, Align::Left);
        }
        if focused && self.blink(now) {
            g.fill(Rect::new(g.snap(r.x + caret - self.scroll), line.y + 1.0, 1.4, line.h - 2.0), t.accent);
        }
        g.pop_clip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods { ctrl: false, shift: false, alt: false };
    const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false };
    const SHIFT: Mods = Mods { ctrl: false, shift: true, alt: false };

    #[test]
    fn editing() {
        let mut f = Field::new("photo d'été 😀");
        let key = |f: &mut Field, k: VIRTUAL_KEY, m| f.key(k.0, m, HWND::default(), 0.0);
        assert_eq!(key(&mut f, VK_BACK, NONE), Reply::Changed);
        assert_eq!(f.string(), "photo d'été ");
        key(&mut f, VK_BACK, CTRL);
        assert_eq!(f.string(), "photo d'");
        key(&mut f, VK_HOME, NONE);
        key(&mut f, VK_RIGHT, SHIFT);
        f.char(b'P' as u16, 0.0);
        assert_eq!(f.string(), "Photo d'");
        key(&mut f, VK_Z, CTRL);
        key(&mut f, VK_Z, CTRL);
        assert_eq!(f.string(), "photo d'été ");
        key(&mut f, VK_A, CTRL);
        assert_eq!(f.selection(), 0..12);
        key(&mut f, VK_DELETE, NONE);
        assert!(f.is_empty() && key(&mut f, VK_DELETE, NONE) == Reply::Moved);
    }
}
