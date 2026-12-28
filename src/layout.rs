//! Place de chaque élément à l'écran, quel que soit l'affichage choisi.

use crate::gfx::Rect;

/// Groupe d'éléments disposés de la même façon.
#[derive(Clone, Debug, Default)]
pub struct Section {
    pub title: String,
    pub first: usize,
    pub len: usize,
    /// Haut du titre.
    pub y: f32,
    pub head: f32,
    pub height: f32,
    cols: usize,
    w: f32,
    h: f32,
    gap: f32,
    /// Rangées ajustées : position de chaque photo depuis le haut du contenu.
    photos: Vec<Rect>,
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub sections: Vec<Section>,
    pub height: f32,
    pad: f32,
}

pub enum Flow<'a> {
    /// Cellules d'au moins `w`, étirées pour remplir la largeur.
    Cells { w: f32, h: f32, gap: f32, stretch: bool },
    /// Photos en rangées de hauteur proche de `h`, selon leurs proportions.
    Photos { h: f32, gap: f32, ratios: &'a dyn Fn(usize) -> f32 },
}

impl Layout {
    pub fn new(pad: f32, top: f32) -> Layout {
        Layout { sections: Vec::new(), height: top, pad }
    }

    /// Ajoute un groupe sous les précédents, sur une largeur totale `width`.
    pub fn add(&mut self, title: String, head: f32, len: usize, width: f32, flow: Flow) {
        let first = self.sections.last().map_or(0, |s| s.first + s.len);
        let y = self.height;
        let inner = (width - 2.0 * self.pad).max(40.0);
        let mut s = Section { title, first, len, y, head, ..Default::default() };
        match flow {
            Flow::Cells { w, h, gap, stretch } => {
                let cols = (((inner + gap) / (w + gap)) as usize).max(1);
                let fit = (inner - gap * (cols - 1) as f32) / cols as f32;
                let rows = len.div_ceil(cols);
                (s.cols, s.h, s.gap) = (cols, h, gap);
                // Peu d'éléments : garder leur taille plutôt que de les étirer.
                s.w = if stretch { fit } else { w.min(fit) };
                s.height = if rows == 0 { 0.0 } else { rows as f32 * (h + gap) - gap };
            }
            Flow::Photos { h, gap, ratios } => {
                let mut top = 0.0;
                let mut i = 0;
                while i < len {
                    let start = i;
                    let mut sum = 0.0;
                    while i < len && (sum * h + gap * (i - start) as f32) < inner {
                        sum += ratios(first + i).clamp(0.4, 3.2);
                        i += 1;
                    }
                    let room = inner - gap * (i - start - 1) as f32;
                    let full = sum * h + gap * (i - start - 1) as f32 >= inner;
                    let row_h = if full { room / sum } else { h.min(room / sum) };
                    let mut x = self.pad;
                    for j in start..i {
                        let w = ratios(first + j).clamp(0.4, 3.2) * row_h;
                        s.photos.push(Rect::new(x, y + head + top, w, row_h));
                        x += w + gap;
                    }
                    top += row_h + gap;
                }
                s.height = (top - gap).max(0.0);
            }
        }
        self.height = y + head + s.height;
        self.sections.push(s);
    }

    pub fn space(&mut self, h: f32) {
        self.height += h;
    }

    pub fn len(&self) -> usize {
        self.sections.last().map_or(0, |s| s.first + s.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn rect(&self, i: usize) -> Rect {
        let at = self.sections.partition_point(|s| s.first + s.len <= i);
        let Some(s) = self.sections.get(at) else { return Rect::default() };
        let n = i - s.first;
        if let Some(r) = s.photos.get(n) {
            return *r;
        }
        let (row, col) = (n / s.cols.max(1), n % s.cols.max(1));
        Rect::new(self.pad + col as f32 * (s.w + s.gap), s.y + s.head + row as f32 * (s.h + s.gap), s.w, s.h)
    }

    /// Éléments dont la cellule touche `r`.
    pub fn touching(&self, r: Rect) -> Vec<usize> {
        let mut found = Vec::new();
        for s in &self.sections {
            let top = s.y + s.head;
            if s.len == 0 || top > r.bottom() || top + s.height < r.y {
                continue;
            }
            if !s.photos.is_empty() {
                let from = s.photos.partition_point(|p| p.bottom() <= r.y);
                found.extend((from..s.len).take_while(|&i| s.photos[i].y < r.bottom()).filter(|&i| s.photos[i].meets(&r)).map(|i| s.first + i));
                continue;
            }
            let step = s.h + s.gap;
            let from = ((r.y - top) / step).floor().max(0.0) as usize;
            let to = ((r.bottom() - top) / step).ceil().max(0.0) as usize;
            for i in from * s.cols..(to * s.cols).min(s.len) {
                if self.rect(s.first + i).meets(&r) {
                    found.push(s.first + i);
                }
            }
        }
        found
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        self.touching(Rect::new(x, y, 0.01, 0.01)).first().copied()
    }

    /// Élément au-dessus (`down` faux) ou au-dessous, au plus près de la même colonne.
    pub fn vertical(&self, i: usize, down: bool) -> usize {
        let (n, from) = (self.len(), self.rect(i));
        let mut best: Option<(f32, usize)> = None;
        let mut row = None;
        let mut j = i;
        loop {
            j = match (down, j) {
                (true, j) if j + 1 < n => j + 1,
                (false, j) if j > 0 => j - 1,
                _ => break,
            };
            let r = self.rect(j);
            if (r.y - from.y).abs() < 1.0 {
                continue;
            }
            if row.is_some_and(|y: f32| (y - r.y).abs() > 1.0) {
                break;
            }
            row = Some(r.y);
            let d = (r.cx() - from.cx()).abs();
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, j));
            }
        }
        best.map_or(i, |b| b.1)
    }

    /// Élément situé `dy` plus bas (ou plus haut).
    pub fn page(&self, i: usize, dy: f32) -> usize {
        let (from, n) = (self.rect(i), self.len());
        let mut at = i;
        while (self.rect(at).y - from.y).abs() < dy.abs() {
            let next = self.vertical(at, dy > 0.0);
            if next == at || next >= n {
                break;
            }
            at = next;
        }
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_and_photos() {
        let mut l = Layout::new(10.0, 6.0);
        l.add("A".into(), 30.0, 7, 340.0, Flow::Cells { w: 100.0, h: 50.0, gap: 10.0, stretch: true });
        l.add("B".into(), 30.0, 5, 340.0, Flow::Photos { h: 80.0, gap: 5.0, ratios: &|_| 1.5 });
        assert_eq!(l.len(), 12);
        assert_eq!(l.rect(0), Rect::new(10.0, 36.0, 100.0, 50.0));
        assert_eq!(l.rect(4).x, 120.0);
        assert_eq!(l.hit(125.0, 100.0), Some(4));
        assert_eq!(l.hit(115.0, 40.0), None);
        // Une rangée complète de photos occupe exactement la largeur.
        let row: Vec<_> = (7..12).map(|i| l.rect(i)).filter(|r| r.y == l.rect(7).y).collect();
        assert!((row.last().unwrap().right() - 330.0).abs() < 0.1, "{row:?}");
        assert_eq!(l.vertical(0, true), 3);
        assert_eq!(l.vertical(6, true), 7);
        assert_eq!(l.vertical(1, false), 1);
        assert_eq!(l.touching(Rect::new(0.0, 0.0, 400.0, 2000.0)).len(), 12);
        assert_eq!(l.page(0, 1e6), 6usize.max(l.page(0, 1e6)));
        assert!(Layout::new(0.0, 0.0).is_empty());
    }
}
