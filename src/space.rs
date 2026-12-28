//! Carte de l'espace occupé : analyse d'un disque et rectangles proportionnels.

use crate::disk;
use crate::gfx::Rect;
use crate::kind::{self, Kind};
use crate::tasks::{Msg, Outbox};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Node {
    pub name: Box<str>,
    pub size: u64,
    pub files: u32,
    pub parent: u32,
    pub kind: Kind,
}

/// Arbre à plat : un parent est toujours rangé avant ses enfants.
#[derive(Clone, Default)]
pub struct Map {
    pub root: PathBuf,
    pub nodes: Vec<Node>,
    children: Vec<Vec<u32>>,
}

/// En dessous, les fichiers d'un même dossier sont regroupés.
const SMALL: u64 = 1 << 20;

impl Map {
    fn new(root: &Path) -> Map {
        let name = root.to_string_lossy().into();
        Map {
            root: root.to_path_buf(),
            nodes: vec![Node { name, size: 0, files: 0, parent: 0, kind: Kind::Folder }],
            children: Vec::new(),
        }
    }

    /// Additionne les tailles vers le haut et range les enfants du plus gros au plus petit.
    fn finish(&mut self) {
        for i in (1..self.nodes.len()).rev() {
            let (size, files, parent) = (self.nodes[i].size, self.nodes[i].files, self.nodes[i].parent as usize);
            self.nodes[parent].size += size;
            self.nodes[parent].files += files;
        }
        self.children = vec![Vec::new(); self.nodes.len()];
        for i in 1..self.nodes.len() {
            if self.nodes[i].size > 0 {
                self.children[self.nodes[i].parent as usize].push(i as u32);
            }
        }
        for c in &mut self.children {
            c.sort_unstable_by_key(|&i| std::cmp::Reverse(self.nodes[i as usize].size));
        }
    }

    pub fn children(&self, i: u32) -> &[u32] {
        self.children.get(i as usize).map_or(&[], Vec::as_slice)
    }

    pub fn path(&self, mut i: u32) -> PathBuf {
        let mut parts = Vec::new();
        while i != 0 {
            parts.push(&*self.nodes[i as usize].name);
            i = self.nodes[i as usize].parent;
        }
        parts.iter().rev().fold(self.root.clone(), |p, n| p.join(n))
    }

    /// Un regroupement de petits fichiers n'est pas un vrai fichier.
    pub fn is_group(&self, i: u32) -> bool {
        self.nodes[i as usize].kind != Kind::Folder && self.nodes[i as usize].files > 1
    }
}

pub struct Survey {
    stop: Arc<AtomicBool>,
    pub bytes: Arc<AtomicU64>,
    pub files: Arc<AtomicU64>,
}

impl Drop for Survey {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn survey(out: &Outbox, visit: u64, root: PathBuf) -> Survey {
    let s = Survey { stop: Arc::default(), bytes: Arc::default(), files: Arc::default() };
    let (stop, bytes, files) = (s.stop.clone(), s.bytes.clone(), s.files.clone());
    out.run(move |out| {
        let map = Mutex::new(Map::new(&root));
        let shown = Mutex::new(Instant::now());
        disk::pool(vec![(0u32, root)], disk::threads(), &stop, |_, (id, dir): (u32, PathBuf), buf, more| {
            let mut found: Vec<Node> = Vec::new();
            // Petits fichiers regroupés par famille.
            let mut small = [(0u64, 0u32); Kind::ALL.len()];
            let _ = disk::read_dir(&dir, buf, &mut |e| {
                if e.is_dir() {
                    if !e.is_link() && e.attrs & disk::REMOTE == 0 {
                        let name = String::from_utf16_lossy(e.name).into();
                        found.push(Node { name, size: 0, files: 0, parent: id, kind: Kind::Folder });
                    }
                } else {
                    let (kind, size) = (kind::of_extension(kind::extension(e.name)), e.weight());
                    bytes.fetch_add(size, Ordering::Relaxed);
                    files.fetch_add(1, Ordering::Relaxed);
                    if size >= SMALL {
                        let name = String::from_utf16_lossy(e.name).into();
                        found.push(Node { name, size, files: 1, parent: id, kind });
                    } else {
                        small[kind as usize].0 += size;
                        small[kind as usize].1 += 1;
                    }
                }
                !stop.load(Ordering::Relaxed)
            });
            for (kind, (size, n)) in Kind::ALL.into_iter().zip(small) {
                if n > 0 {
                    found.push(Node { name: "petits fichiers".into(), size, files: n, parent: id, kind });
                }
            }
            let mut m = map.lock().unwrap_or_else(|e| e.into_inner());
            let first = m.nodes.len() as u32;
            for (i, n) in found.iter().enumerate() {
                if n.kind == Kind::Folder {
                    more.push((first + i as u32, dir.join(&*n.name)));
                }
            }
            m.nodes.append(&mut found);
            drop(m);
            // Un aperçu régulier : la carte se remplit sous les yeux.
            if let Ok(mut last) = shown.try_lock()
                && last.elapsed() > Duration::from_millis(700 + first as u64 / 100)
            {
                let mut partial = map.lock().unwrap_or_else(|e| e.into_inner()).clone();
                partial.finish();
                out.send(Msg::Map { visit, map: partial, finished: false });
                *last = Instant::now();
            }
        });
        if !stop.load(Ordering::Relaxed) {
            let mut map = map.into_inner().unwrap_or_else(|e| e.into_inner());
            map.finish();
            out.send(Msg::Map { visit, map, finished: true });
        }
    });
    s
}

/// Partage `area` en rectangles proportionnels à `sizes` (triées), aussi carrés que possible.
pub fn squarify(sizes: &[u64], area: Rect) -> Vec<Rect> {
    let total: f64 = sizes.iter().map(|&s| s as f64).sum();
    let mut out = Vec::with_capacity(sizes.len());
    if total <= 0.0 || area.w <= 0.0 || area.h <= 0.0 {
        return vec![Rect::default(); sizes.len()];
    }
    let scale = area.w as f64 * area.h as f64 / total;
    let mut left = area;
    let mut i = 0;
    while i < sizes.len() {
        let side = left.w.min(left.h) as f64;
        // Agrandir la rangée tant que les rectangles deviennent plus carrés.
        let worst = |sum: f64, max: f64, min: f64| {
            let s = sum * sum;
            (side * side * max / s).max(s / (side * side * min.max(1e-9)))
        };
        let max = sizes[i] as f64 * scale;
        let (mut sum, mut n) = (max, 1);
        while i + n < sizes.len() {
            let a = sizes[i + n] as f64 * scale;
            if worst(sum + a, max, a) > worst(sum, max, sizes[i + n - 1] as f64 * scale) {
                break;
            }
            sum += a;
            n += 1;
        }
        let thick = (sum / side.max(1e-6)) as f32;
        let column = left.w >= left.h;
        let row = if column { left.take_left(thick) } else { left.take_top(thick) };
        let mut at = 0.0;
        for &s in &sizes[i..i + n] {
            let part = (s as f64 * scale / sum) as f32;
            out.push(if column {
                Rect::new(row.x, row.y + at * row.h, row.w, part * row.h)
            } else {
                Rect::new(row.x + at * row.w, row.y, part * row.w, row.h)
            });
            at += part;
        }
        i += n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wake::Waker;

    #[test]
    fn rectangles_are_proportional() {
        let area = Rect::new(10.0, 20.0, 400.0, 300.0);
        let sizes = [600u64, 300, 200, 60, 30, 9, 1];
        let rects = squarify(&sizes, area);
        for (r, s) in rects.iter().zip(sizes) {
            let part = r.w * r.h / (400.0 * 300.0);
            assert!((part - s as f32 / 1200.0).abs() < 0.002, "{r:?}");
            assert!(r.x >= 9.9 && r.y >= 19.9 && r.right() <= 410.1 && r.bottom() <= 320.1, "{r:?}");
        }
        for (i, a) in rects.iter().enumerate() {
            assert!(rects[i + 1..].iter().all(|b| !a.inset(0.05, 0.05).meets(&b.inset(0.05, 0.05))));
        }
    }

    #[test]
    fn adds_up() {
        let d = std::env::temp_dir().join(format!("explo-carte-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/gros.mp4"), vec![1; 3 << 20]).unwrap();
        std::fs::write(d.join("a/b/petit.txt"), vec![1; 1000]).unwrap();
        std::fs::write(d.join("a/b/petit2.txt"), vec![1; 500]).unwrap();
        // Un disque virtuel annonce 40 Go mais n'occupe rien.
        let hollow = std::fs::File::create(d.join("a/b/creux.vhdx")).unwrap();
        unsafe {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::{Foundation::HANDLE, System::IO::DeviceIoControl};
            const SET_SPARSE: u32 = 0x9_00C4;
            DeviceIoControl(HANDLE(hollow.as_raw_handle()), SET_SPARSE, None, 0, None, 0, Some(&mut 0), None).unwrap();
        }
        hollow.set_len(40 << 30).unwrap();
        drop(hollow);
        let (out, rx) = Outbox::new(Waker::default());
        let _s = survey(&out, 1, d.clone());
        let map = loop {
            if let Msg::Map { map, finished: true, .. } = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                break map;
            }
        };
        assert_eq!((map.nodes[0].size, map.nodes[0].files), ((3 << 20) + 1500, 4));
        assert_eq!(crate::tasks::weigh(&d, &AtomicBool::new(false)).bytes, (3 << 20) + 1500);
        let a = map.children(0)[0];
        assert_eq!(map.path(map.children(a)[0]), d.join("a/gros.mp4"));
        std::fs::remove_dir_all(d).unwrap();
    }
}
