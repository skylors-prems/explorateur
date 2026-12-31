//! Ce qui se pose par-dessus : menus, palette, fenêtres de confirmation, réglages.

use crate::app::App;
use crate::cmd::{Cmd, Place};
use crate::disk;
use crate::field::Field;
use crate::format;
use crate::gfx::{Align, Color, Font, Gfx, Rect, Shade, rgb, rgba};
use crate::integration;
use crate::kind::Kind;
use crate::images::Key;
use crate::listing::{Choice, Sort, fold_str};
use crate::locks::{self, End, Holder, Users};
use crate::ops::{self, Clash, Job};
use crate::paint::{BAR_ITEM, BAR_MORE, BAR_NEW, BAR_VIEW, Look, item_icon};
use crate::places::same;
use crate::settings::View;
use crate::shell::{self, Program};
use crate::tasks::{self, Msg};
use crate::theme::{ACCENTS, FOLDERS, Mode};
use crate::ui::{Act, Cursor, Tone};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Cmd(Cmd),
    Go(Place),
    File(PathBuf),
    Program(u64, Program),
    Tab(usize),
}

#[derive(Clone)]
pub enum Entry {
    Line,
    /// Case à cocher du filtre d'une colonne ; sans choix, « Tout afficher ». Le menu reste ouvert.
    Check { sort: Sort, choice: Option<Choice>, sample: PathBuf, on: bool },
    Do { what: Do, label: String, glyph: char, keys: &'static str, on: bool },
    Sub { label: &'static str, glyph: char, entries: Vec<Entry> },
    /// Rangée de couleurs de dossier.
    Colors,
}

pub struct Menu {
    pub entries: Vec<Entry>,
    corner: (f32, f32),
    /// Largeur du parent, pour s'ouvrir à sa gauche si la place manque à droite.
    beside: f32,
    rect: Rect,
    focus: Option<usize>,
    born: f64,
    /// Rang de l'élément parent.
    from: usize,
    /// Extension dont on attend la liste des programmes.
    programs: Option<u64>,
    scroll: f32,
    /// Reste sous son point d'ouverture et défile, au lieu de remonter pour tenir.
    long: bool,
}

pub enum Over {
    Palette(Palette),
    Dialog(Dialog),
    Settings,
    Shortcuts,
    Quick,
}

#[derive(Default)]
pub struct Palette {
    pub field: Field,
    found: Vec<Found>,
    at: usize,
    scroll: f32,
}

struct Found {
    what: Do,
    label: String,
    detail: String,
    glyph: char,
    tint: Option<u32>,
    score: i32,
}

pub enum Dialog {
    Clash { sources: Vec<PathBuf>, dest: PathBuf, moving: bool, cut: bool, taken: Vec<PathBuf> },
    Erase(Vec<PathBuf>),
    EmptyTrash,
    /// Version du Store : prévenir avant que Windows pose ses questions.
    Replace,
    Batch(Batch),
    Locks(Locks),
}

/// « Qui bloque ce fichier ? »
pub struct Locks {
    id: u64,
    pub paths: Vec<PathBuf>,
    /// Opération arrêtée par ces programmes, à reprendre ; `true` si elle vient d'un « couper ».
    retry: Option<(Job, bool)>,
    pub found: Option<Users>,
    /// Programmes à qui on a déjà demandé de se fermer.
    asked: Vec<u32>,
    /// Une fenêtre fermée ne cherche plus.
    stop: Arc<AtomicBool>,
}

impl Drop for Locks {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Au-delà, les boutons ne tiennent plus.
const HOLDERS: usize = 6;

/// Renommage de plusieurs fichiers à la fois.
pub struct Batch {
    pub paths: Vec<PathBuf>,
    /// Remplacer du texte, ou donner un nom numéroté.
    pub numbered: bool,
    pub fields: [Field; 3],
    pub active: usize,
}

impl Dialog {
    pub fn batch(paths: Vec<PathBuf>) -> Dialog {
        let base = paths[0].file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut fields = [Field::default(), Field::default(), Field::new(&base)];
        fields[2].select_all();
        Dialog::Batch(Batch { paths, numbered: false, fields, active: 0 })
    }
}

impl Batch {
    /// Nouveaux noms, dans l'ordre.
    pub fn names(&self) -> Vec<String> {
        let (find, put, base) = (self.fields[0].string(), self.fields[1].string(), self.fields[2].string());
        let digits = self.paths.len().to_string().len().max(2);
        let named = |(i, p): (usize, &PathBuf)| {
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if self.numbered {
                let ext = p.extension().filter(|_| !p.is_dir()).map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
                format!("{base} {:0digits$}{ext}", i + 1)
            } else if find.is_empty() {
                name
            } else {
                swap(&name, &find, &put)
            }
        };
        self.paths.iter().enumerate().map(named).collect()
    }

    /// Raison de ne pas appliquer, s'il y en a une.
    fn problem(&self, names: &[String]) -> Option<String> {
        let mut seen = std::collections::HashSet::new();
        for (p, n) in self.paths.iter().zip(names) {
            if let Some(why) = ops::bad_name(n) {
                return Some(why.into());
            }
            let to = p.with_file_name(n);
            if !seen.insert(to.to_string_lossy().to_lowercase()) {
                return Some(format!("Plusieurs fichiers s'appelleraient « {n} »"));
            }
            if !same(&to, p) && to.symlink_metadata().is_ok() && !self.paths.iter().any(|q| same(q, &to)) {
                return Some(format!("« {n} » existe déjà"));
            }
        }
        None
    }
}

/// Remplace `find` par `put`, sans tenir compte des majuscules.
fn swap(name: &str, find: &str, put: &str) -> String {
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let (name, find): (Vec<char>, Vec<char>) = (name.chars().collect(), find.chars().map(low).collect());
    let (mut out, mut i) = (String::new(), 0);
    while i < name.len() {
        if name[i..].len() >= find.len() && name[i..].iter().zip(&find).all(|(a, b)| low(*a) == *b) {
            out += put;
            i += find.len();
        } else {
            out.push(name[i]);
            i += 1;
        }
    }
    out
}

/// Note la ressemblance entre ce qui est tapé et un nom ; `None` si une lettre manque.
fn score(typed: &[char], name: &str) -> Option<i32> {
    let name = fold_str(name);
    if typed.is_empty() {
        return Some(0);
    }
    if let Some(i) = name.windows(typed.len()).position(|w| w == typed) {
        let word = i == 0 || !name[i - 1].is_alphanumeric();
        return Some(1000 - i as i32 + if i == 0 { 500 } else { 0 } + if word { 250 } else { 0 } - name.len() as i32 / 4);
    }
    // Sinon, des lettres dans l'ordre : débuts de mots et suites comptent, le reste est du hasard.
    let (mut at, mut total, mut good, mut last) = (0, 0, 0, None);
    let letters: Vec<char> = typed.iter().copied().filter(|c| *c != ' ').collect();
    for &c in &letters {
        let starts = |i: &usize| name[*i] == c && (*i == 0 || !name[i - 1].is_alphanumeric());
        let next = last.map(|l: usize| l + 1).filter(|&i| name.get(i) == Some(&c));
        let i = next.or_else(|| (at..name.len()).find(starts)).or_else(|| (at..name.len()).find(|&i| name[i] == c))?;
        let word = starts(&i);
        let run = next == Some(i);
        good += (word || run) as usize;
        total += if run { 18 } else { 2 } + if word { 14 } else { 0 };
        last = Some(i);
        at = i + 1;
    }
    (good * 10 >= letters.len() * 7).then(|| total - name.len() as i32 / 3)
}

const ROW: f32 = 32.0;
const QUICK_PREV: u8 = 60;
const QUICK_NEXT: u8 = 61;
/// Bouton du premier programme gênant.
const HOLDER: u8 = 100;

impl App {
    // ------------------------------------------------ composition des menus

    fn entry(&self, c: Cmd) -> Entry {
        let i = c.info();
        let look = self.pane().look;
        let on = match c {
            Cmd::View(v) => look.view == v,
            Cmd::Sort(s) => look.sort == s,
            Cmd::Group => look.grouped,
            Cmd::FoldersFirst => !look.mixed,
            Cmd::Hidden => self.s.hidden,
            Cmd::Extensions => self.s.extensions,
            Cmd::Preview => self.s.preview,
            Cmd::Split => self.tab().panes.len() > 1,
            _ => false,
        };
        Entry::Do { what: Do::Cmd(c), label: i.label.into(), glyph: i.glyph, keys: i.keys, on }
    }

    /// Garde les commandes possibles, séparées par des lignes entre les groupes.
    fn entries(&self, groups: &[&[Cmd]]) -> Vec<Entry> {
        let mut all = Vec::new();
        for g in groups {
            let some: Vec<Entry> = g.iter().filter(|c| self.can(**c)).map(|c| self.entry(*c)).collect();
            if !some.is_empty() && !all.is_empty() {
                all.push(Entry::Line);
            }
            all.extend(some);
        }
        all
    }

    fn open_menu(&mut self, entries: Vec<Entry>, x: f32, y: f32) {
        self.commit_rename();
        self.menus.clear();
        if !entries.is_empty() {
            self.push_menu(entries, (x, y), 0.0, 0);
        }
        self.redraw();
    }

    fn push_menu(&mut self, entries: Vec<Entry>, corner: (f32, f32), beside: f32, from: usize) {
        let born = self.ui.now;
        self.menus.push(Menu { entries, corner, beside, rect: Rect::default(), focus: None, born, from, programs: None, scroll: 0.0, long: false });
    }

    pub fn close_menus(&mut self) {
        self.menus.clear();
        self.target = None;
        self.redraw();
    }

    pub fn menu_corner(&self) -> (f32, f32) {
        let body = self.body(self.tab, self.tab().active);
        let pane = self.pane();
        match pane.focus {
            Some(f) if pane.count > 0 => {
                let r = pane.layout.rect(f);
                (body.x + r.x + 60.0, (body.y + r.bottom() - pane.scroll).clamp(body.y, body.bottom()))
            }
            _ => (body.x + 40.0, body.y + 40.0),
        }
    }

    pub fn open_item_menu(&mut self, x: f32, y: f32) {
        let paths = self.targets();
        let Some(first) = paths.first().cloned() else { return };
        if self.pane().place == Place::Trash && self.target.is_none() {
            let e = self.entries(&[&[Cmd::Restore], &[Cmd::CopyName, Cmd::CopyPath], &[Cmd::Erase, Cmd::EmptyTrash]]);
            return self.open_menu(e, x, y);
        }
        let one = paths.len() == 1;
        let dir = first.is_dir();
        let mut e = self.entries(&[if dir { &[Cmd::Open, Cmd::OpenTab, Cmd::OpenSplit] } else { &[Cmd::Open] }]);
        let name: Vec<u16> = first.file_name().unwrap_or_default().to_string_lossy().encode_utf16().collect();
        let ext = crate::kind::extension(&name);
        if one && !dir {
            let sub = self.program_entries(ext);
            e.push(Entry::Sub { label: "Ouvrir avec", glyph: '\u{E7AC}', entries: sub });
            if tasks::ARCHIVES.iter().any(|a| crate::kind::pack(a) == ext) {
                e.push(self.entry(Cmd::Extract));
            }
        }
        if self.target.is_some() || self.pane().search.is_some() {
            e.push(self.entry(Cmd::ShowInFolder));
        }
        e.push(Entry::Line);
        e.extend([Cmd::Cut, Cmd::Copy].map(|c| self.entry(c)));
        if dir && self.can(Cmd::Paste) {
            e.push(self.entry(Cmd::Paste));
        }
        if self.target.is_none() {
            e.extend([Cmd::Rename, Cmd::Duplicate].map(|c| self.entry(c)));
        }
        e.extend([Cmd::Compress, Cmd::Recycle].map(|c| self.entry(c)));
        if one && dir {
            e.push(Entry::Line);
            e.push(Entry::Colors);
            e.push(self.entry(if self.s.is_pinned(&first) { Cmd::Unpin } else { Cmd::Pin }));
        }
        e.push(Entry::Line);
        if one && dir {
            let entries = self.entries(&[&[Cmd::Claude, Cmd::Terminal, Cmd::Code, Cmd::Space]]);
            e.push(Entry::Sub { label: "Outils", glyph: '\u{EC7A}', entries });
        }
        e.push(self.entry(Cmd::CopyPath));
        let what = if !one { "Qui bloque ces éléments ?" } else if dir { "Qui bloque ce dossier ?" } else { Cmd::Locks.info().label };
        e.push(Entry::Do { what: Do::Cmd(Cmd::Locks), label: what.into(), glyph: Cmd::Locks.info().glyph, keys: "", on: false });
        e.extend([Cmd::Properties, Cmd::More].map(|c| self.entry(c)));
        self.open_menu(e, x, y);
        if one && !dir {
            self.menus[0].programs = Some(ext);
            if !self.programs.contains_key(&ext) {
                tasks::load_programs(&self.out, ext);
            }
        }
    }

    fn program_entries(&self, ext: u64) -> Vec<Entry> {
        let mut e: Vec<Entry> = self.programs.get(&ext).into_iter().flatten().map(|p| Entry::Do {
            what: Do::Program(ext, p.clone()),
            label: p.name.clone(),
            glyph: '\u{ECAA}',
            keys: "",
            on: false,
        }).collect();
        if !e.is_empty() {
            e.push(Entry::Line);
        }
        e.push(self.entry(Cmd::OpenWith));
        e
    }

    /// La liste des programmes est arrivée pendant que le menu est ouvert.
    pub fn menu_programs(&mut self, ext: u64) {
        if self.menus.first().is_none_or(|m| m.programs != Some(ext)) {
            return;
        }
        let at = self.menus[0].entries.iter().position(|e| matches!(e, Entry::Sub { label: "Ouvrir avec", .. }));
        if let Some(at) = at {
            let fresh = self.program_entries(ext);
            if self.menus.len() > 1 && self.menus[1].from == at {
                self.menus[1].entries = self.program_entries(ext);
            }
            if let Entry::Sub { entries, .. } = &mut self.menus[0].entries[at] {
                *entries = fresh;
            }
        }
    }

    pub fn open_folder_menu(&mut self, x: f32, y: f32) {
        if self.pane().place == Place::Trash {
            let e = self.entries(&[&[Cmd::RestoreAll, Cmd::EmptyTrash], &[Cmd::SelectAll, Cmd::Refresh]]);
            return self.open_menu(e, x, y);
        }
        if self.pane().dir().is_none() {
            let e = self.entries(&[&[Cmd::SearchAll, Cmd::Palette], &[Cmd::Refresh, Cmd::Settings]]);
            return self.open_menu(e, x, y);
        }
        let mut e = self.entries(&[&[Cmd::NewFolder, Cmd::NewText], &[Cmd::Paste, Cmd::Undo, Cmd::SelectAll]]);
        e.push(Entry::Line);
        e.push(Entry::Sub { label: "Affichage", glyph: '\u{E8FD}', entries: View::ALL.iter().map(|v| self.entry(Cmd::View(*v))).collect() });
        e.push(Entry::Sub { label: "Trier et grouper", glyph: '\u{E8CB}', entries: self.sort_entries() });
        e.push(Entry::Line);
        e.extend(self.entries(&[&[Cmd::Claude, Cmd::Terminal, Cmd::Code, Cmd::Space]]));
        e.push(Entry::Line);
        let pinned = self.pane().dir().is_some_and(|d| self.s.is_pinned(&d));
        e.extend([if pinned { Cmd::Unpin } else { Cmd::Pin }, Cmd::CopyPath, Cmd::Properties, Cmd::More].map(|c| self.entry(c)));
        self.open_menu(e, x, y);
    }

    fn sort_entries(&self) -> Vec<Entry> {
        let mut e: Vec<Entry> = [Sort::Name, Sort::Date, Sort::Kind, Sort::Size].iter().map(|s| self.entry(Cmd::Sort(*s))).collect();
        e.push(Entry::Line);
        e.extend(self.entries(&[&[Cmd::Flip, Cmd::Group, Cmd::FoldersFirst]]));
        e.push(Entry::Line);
        e.push(Entry::Sub { label: "Filtrer par type", glyph: '\u{E71C}', entries: self.filter_entries(Sort::Kind) });
        e
    }

    /// Cases d'une colonne : ce que le dossier contient, avec les comptes.
    fn filter_entries(&self, sort: Sort) -> Vec<Entry> {
        let pane = self.pane();
        let hidden = self.s.hidden || pane.place == Place::Trash;
        let mut e = vec![Entry::Check { sort, choice: None, sample: PathBuf::new(), on: !pane.sieve.on(sort) }, Entry::Line];
        let choices = pane.list.choices(sort, hidden, &pane.filter);
        e.extend(choices.into_iter().map(|c| Entry::Check { sort, on: pane.sieve.has(sort, c.key), sample: pane.source(c.sample), choice: Some(c) }));
        e
    }

    /// Menu du petit bouton d'un titre de colonne.
    pub fn open_filter_menu(&mut self, sort: Sort) {
        let r = self.ui.hot_rect();
        let e = self.filter_entries(sort);
        self.open_menu(e, r.x - 12.0, r.bottom() + 6.0);
        if let Some(m) = self.menus.first_mut() {
            m.long = true;
        }
    }

    /// Coche une case ; les menus ouverts suivent.
    fn check(&mut self, sort: Sort, key: Option<u64>) {
        fn follow(entries: &mut [Entry], sieve: &crate::listing::Sieve) {
            for e in entries {
                match e {
                    Entry::Check { sort, choice: Some(c), on, .. } => *on = sieve.has(*sort, c.key),
                    Entry::Check { sort, choice: None, on, .. } => *on = !sieve.on(*sort),
                    Entry::Sub { entries, .. } => follow(entries, sieve),
                    _ => {}
                }
            }
        }
        self.sift(|s| s.flip(sort, key));
        let sieve = self.pane().sieve.clone();
        self.menus.iter_mut().for_each(|m| follow(&mut m.entries, &sieve));
    }

    pub fn open_view_menu(&mut self, x: f32, y: f32) {
        let mut e: Vec<Entry> = View::ALL.iter().map(|v| self.entry(Cmd::View(*v))).collect();
        e.push(Entry::Line);
        e.extend(self.sort_entries());
        e.push(Entry::Line);
        e.extend([Cmd::Hidden, Cmd::Extensions].map(|c| self.entry(c)));
        self.open_menu(e, x, y);
    }

    pub fn open_place_menu(&mut self, place: Place, x: f32, y: f32) {
        match place {
            Place::Dir(p) => {
                self.target = Some(vec![p.clone()]);
                let pin = if self.s.is_pinned(&p) { Cmd::Unpin } else { Cmd::Pin };
                let mut e = self.entries(&[
                    &[Cmd::Open, Cmd::OpenTab, Cmd::OpenSplit, Cmd::NewWindow],
                    &[pin, Cmd::Paste, Cmd::CopyPath],
                    &[Cmd::Claude, Cmd::Terminal, Cmd::Code, Cmd::Space],
                    &[Cmd::Properties, Cmd::More],
                ]);
                let at = e.iter().position(|e| matches!(e, Entry::Do { what: Do::Cmd(c), .. } if *c == pin)).unwrap_or(0);
                e.insert(at, Entry::Colors);
                self.open_menu(e, x, y);
            }
            Place::Trash => {
                let e = vec![
                    Entry::Do { what: Do::Go(Place::Trash), label: "Ouvrir la corbeille".into(), glyph: '\u{E74D}', keys: "", on: false },
                    self.entry(Cmd::EmptyTrash),
                ];
                self.open_menu(e, x, y);
            }
            _ => {}
        }
    }

    pub fn open_tab_menu(&mut self, x: f32, y: f32) {
        let e = self.entries(&[&[Cmd::NewTab, Cmd::DuplicateTab, Cmd::ReopenTab], &[Cmd::Split, Cmd::NewWindow], &[Cmd::CloseTab, Cmd::CloseOthers]]);
        self.open_menu(e, x, y);
    }

    /// Sous-dossiers d'une étape du chemin.
    pub fn open_crumb_menu(&mut self, i: usize) {
        let crumbs = self.crumbs();
        let Some((_, Place::Dir(dir))) = crumbs.get(i).cloned() else { return };
        let mut names: Vec<String> = Vec::new();
        let hidden = self.s.hidden;
        let _ = disk::read_dir(&dir, &mut disk::Buffer::default(), &mut |e| {
            if e.is_dir() && (hidden || e.attrs & (disk::HIDDEN | disk::SYSTEM) == 0) {
                names.push(String::from_utf16_lossy(e.name));
            }
            names.len() < 2000
        });
        names.sort_by_key(|n| fold_str(n));
        let next = crumbs.get(i + 1).map(|c| c.0.clone());
        let e: Vec<Entry> = names
            .into_iter()
            .map(|n| Entry::Do { on: next.as_ref() == Some(&n), what: Do::Go(Place::Dir(dir.join(&n))), label: n, glyph: '\u{E8B7}', keys: "" })
            .collect();
        let r = self.ui.hot_rect();
        let here = e.iter().position(|e| matches!(e, Entry::Do { on: true, .. }));
        self.open_menu(e, r.x - 10.0, r.bottom() + 6.0);
        if let Some(m) = self.menus.first_mut() {
            m.long = true;
            // Montrer d'abord le dossier par lequel on est passé.
            m.scroll = here.map_or(0.0, |i| (i as f32 - 3.0).max(0.0) * ROW);
        }
    }

    // ------------------------------------------------ menus : interactions

    pub fn press_button(&mut self, n: u8) {
        let r = self.ui.hot_rect();
        let (x, y) = (r.x, r.bottom() + 6.0);
        match n {
            BAR_NEW => {
                let e = self.entries(&[&[Cmd::NewFolder, Cmd::NewText], &[Cmd::Paste], &[Cmd::NewTab, Cmd::NewWindow]]);
                self.open_menu(e, x, y);
            }
            BAR_VIEW => self.open_view_menu(x - 160.0, y),
            BAR_MORE => {
                let e = self.entries(&[
                    &[Cmd::Palette, Cmd::Shortcuts, Cmd::Settings],
                    &[Cmd::Undo, Cmd::ReopenTab],
                    &[Cmd::Space, Cmd::Terminal, Cmd::Claude, Cmd::Code],
                    &[Cmd::FlipTheme, Cmd::FullScreen, Cmd::WindowsExplorer],
                ]);
                self.open_menu(e, x - 240.0, y);
            }
            BAR_ITEM => {
                self.target = None;
                self.open_item_menu(r.x, r.y - 8.0);
            }
            _ => self.answer(n),
        }
    }

    pub fn press_menu(&mut self, level: usize, i: usize) {
        let Some(m) = self.menus.get_mut(level) else { return };
        match m.entries.get_mut(i) {
            Some(Entry::Do { what, .. }) => {
                let what = what.clone();
                self.menus.clear();
                self.redraw();
                self.act(what);
                self.target = None;
            }
            Some(Entry::Sub { .. }) => self.open_sub(level, i),
            Some(Entry::Check { sort, choice, .. }) => {
                let (sort, key) = (*sort, choice.as_ref().map(|c| c.key));
                self.check(sort, key);
            }
            _ => {}
        }
    }

    fn act(&mut self, what: Do) {
        match what {
            Do::Cmd(c) => self.run(c),
            Do::Go(p) if self.mods.ctrl => self.open_tab(p, true),
            Do::Go(p) => self.go(p),
            Do::File(p) => self.open_path(p, false, false),
            Do::Tab(i) => self.show_tab(i),
            Do::Program(ext, p) => shell::open_with(self.targets(), ext, p),
        }
    }

    fn open_sub(&mut self, level: usize, i: usize) {
        if self.menus.get(level + 1).is_some_and(|m| m.from == i) {
            return;
        }
        self.menus.truncate(level + 1);
        let programs = self.menus[level].programs;
        let r = self.menus[level].rect;
        let y = self.entry_rect(level, i).y - 6.0;
        let entries = match &self.menus[level].entries[i] {
            Entry::Sub { label: "Ouvrir avec", .. } => self.program_entries(programs.unwrap_or(0)),
            Entry::Sub { entries, .. } => entries.clone(),
            _ => return,
        };
        self.push_menu(entries, (r.right() - 2.0, y), r.w, i);
        self.redraw();
    }

    pub fn menu_hover(&mut self) {
        let Some(Act::MenuItem(level, i)) = self.ui.hot.clone() else { return };
        self.menus[level].focus = None;
        if matches!(self.menus[level].entries.get(i), Some(Entry::Sub { .. })) {
            self.open_sub(level, i);
        } else if self.menus.len() > level + 1 {
            self.menus.truncate(level + 1);
            self.redraw();
        }
    }

    pub fn menu_key(&mut self, k: VIRTUAL_KEY) {
        let level = self.menus.len() - 1;
        let m = &mut self.menus[level];
        let n = m.entries.len();
        let usable = |i: &usize| !matches!(m.entries[*i], Entry::Line | Entry::Colors);
        match k {
            VK_ESCAPE if level == 0 => self.close_menus(),
            VK_ESCAPE | VK_LEFT => {
                if level > 0 {
                    self.menus.pop();
                }
            }
            VK_DOWN | VK_TAB => m.focus = (m.focus.map_or(0, |f| f + 1)..n).find(usable).or_else(|| (0..n).find(usable)),
            VK_UP => m.focus = (0..m.focus.unwrap_or(n)).rev().find(usable).or_else(|| (0..n).rev().find(usable)),
            VK_RETURN | VK_RIGHT | VK_SPACE => {
                if let Some(f) = m.focus {
                    let sub = matches!(m.entries[f], Entry::Sub { .. });
                    if sub || k != VK_RIGHT {
                        self.press_menu(level, f);
                    }
                    if sub && let Some(m) = self.menus.get_mut(level + 1) {
                        m.focus = Some(0);
                    }
                }
            }
            _ => {}
        }
        // Garder visible l'élément atteint au clavier.
        if let Some((level, f)) = self.menus.len().checked_sub(1).and_then(|l| Some((l, self.menus[l].focus?))) {
            let (b, r) = (self.entry_rect(level, f), self.menus[level].rect);
            let m = &mut self.menus[level];
            m.scroll += (b.bottom() + 6.0 - r.bottom()).max(0.0) - (r.y + 6.0 - b.y).max(0.0);
        }
    }

    // ------------------------------------------------ menus : dessin

    fn entry_height(e: &Entry) -> f32 {
        match e {
            Entry::Line => 9.0,
            Entry::Colors => 38.0,
            _ => ROW,
        }
    }

    fn entry_rect(&self, level: usize, i: usize) -> Rect {
        let m = &self.menus[level];
        let y = m.rect.y + 6.0 - m.scroll + m.entries[..i].iter().map(Self::entry_height).sum::<f32>();
        Rect::new(m.rect.x + 6.0, y, m.rect.w - 12.0, Self::entry_height(&m.entries[i]))
    }

    fn place_menu(&mut self, g: &mut Gfx, level: usize) {
        let m = &self.menus[level];
        let mut w: f32 = 200.0;
        for e in &m.entries {
            w = w.max(match e {
                Entry::Do { label, keys, .. } => {
                    g.width(label, Font::Body).min(330.0) + 60.0 + if keys.is_empty() { 0.0 } else { g.width(keys, Font::Caption) + 26.0 }
                }
                Entry::Sub { label, .. } => g.width(label, Font::Body) + 90.0,
                Entry::Check { choice: Some(c), sort, .. } => {
                    let icon = if *sort == Sort::Kind { 28.0 } else { 0.0 };
                    g.width(&c.label, Font::Body).min(330.0) + icon + 100.0
                }
                Entry::Colors => 10.0 * 25.0 + 30.0,
                Entry::Line | Entry::Check { .. } => 0.0,
            });
        }
        let whole = m.entries.iter().map(Self::entry_height).sum::<f32>() + 12.0;
        let (mut x, mut y) = m.corner;
        let room = if m.long { (self.size.1 - y - 10.0).max(170.0) } else { self.size.1 - 12.0 };
        let h = whole.min(room);
        if x + w > self.size.0 - 6.0 {
            x = if m.beside > 0.0 { x - m.beside - w + 4.0 } else { self.size.0 - w - 6.0 };
        }
        if y + h > self.size.1 - 6.0 {
            y = if m.beside > 0.0 || y - h < 6.0 { self.size.1 - h - 6.0 } else { y - h };
        }
        let m = &mut self.menus[level];
        m.rect = Rect::new(x.max(6.0), y.max(6.0), w, h);
        m.scroll = m.scroll.clamp(0.0, whole - h);
    }

    /// Fait défiler le menu sous la souris.
    pub fn scroll_menu(&mut self, step: f32, x: f32, y: f32) {
        if let Some(m) = self.menus.iter_mut().rev().find(|m| m.rect.has(x, y)) {
            m.scroll += step;
            self.redraw();
        }
    }

    fn paint_menu(&mut self, g: &mut Gfx, level: usize) {
        let t = self.ui.t;
        self.place_menu(g, level);
        let m = &self.menus[level];
        let (r, born) = (m.rect, m.born);
        let v = self.ui.ease(("menu", level, born.to_bits()), 0.0, 1.0, 26.0, r.inset(-24.0, -24.0));
        let r = r.shift(0.0, (v - 1.0) * 8.0);
        g.fade = v;
        self.ui.zone(r, Act::Wall);
        g.shadow(r, 11.0, 18.0, 0.42 * self.ui.t.shade);
        g.round(r, 11.0, t.raised);
        g.outline(r, 11.0, 1.0, t.line);
        let view = r.inset(0.0, 5.0);
        g.push_clip(view);
        let now = self.ui.now;
        for i in 0..self.menus[level].entries.len() {
            let b = self.entry_rect(level, i).shift(0.0, (v - 1.0) * 8.0);
            if !b.meets(&view) {
                continue;
            }
            let open = self.menus.get(level + 1).is_some_and(|m| m.from == i);
            let keyed = self.menus[level].focus == Some(i);
            let act = Act::MenuItem(level, i);
            match &self.menus[level].entries[i] {
                Entry::Line => g.hline(b.x + 6.0, b.cy(), b.w - 12.0, t.line),
                Entry::Colors => {
                    let mut x = b.x + 18.0;
                    let choices = (0..FOLDERS.len()).map(|c| Some(c as u8)).chain([None]);
                    for c in choices {
                        let act = Act::Cmd(Cmd::Color(c));
                        let z = Rect::new(x - 11.0, b.cy() - 11.0, 22.0, 22.0);
                        self.ui.zone(z, act.clone());
                        let glow = self.ui.glow(&act, z);
                        match c {
                            Some(c) => g.circle(x, b.cy(), 7.5 + 2.0 * glow, rgb(FOLDERS[c as usize].1)),
                            None => g.icon('\u{E711}', x, b.cy(), Font::IconTiny, t.soft.mix(t.text, glow)),
                        }
                        x += 25.0;
                    }
                }
                e => {
                    self.ui.zone(b.clip(&view), act.clone());
                    let glow = if open || keyed { 1.0 } else { self.ui.glow(&act, b) };
                    if glow > 0.0 {
                        g.round(b, 7.0, t.press.alpha(glow));
                    }
                    let mut inner = b.inset(10.0, 0.0);
                    let icon = inner.take_left(28.0);
                    let (label, glyph, danger) = match e {
                        Entry::Do { label, glyph, what, .. } => (label.as_str(), *glyph, matches!(what, Do::Cmd(Cmd::Erase | Cmd::EmptyTrash))),
                        Entry::Sub { label, glyph, .. } => (*label, *glyph, false),
                        Entry::Check { choice, sort, sample, on } => {
                            // La case, l'icône du type, le nom et le nombre d'éléments.
                            let square = Rect::new(icon.x, icon.cy() - 8.0, 16.0, 16.0);
                            if *on {
                                g.round(square, 4.5, t.accent);
                                g.icon('\u{E73E}', square.cx(), square.cy(), Font::IconTiny, t.on_accent);
                            } else {
                                g.outline(square, 4.5, 1.2, t.soft);
                            }
                            let Some(c) = choice else {
                                g.text("Tout afficher", inner, Font::Body, t.text, Align::Left);
                                continue;
                            };
                            if *sort == Sort::Kind {
                                let r = g.snap_rect(Rect::new(inner.x, inner.cy() - 9.0, 18.0, 18.0));
                                let key = Key::Type(c.ext, g.px(r.w));
                                if c.kind == Kind::Folder {
                                    g.folder(r, crate::theme::FOLDER, 1.0);
                                } else if let Some((img, a)) = self.images.get(key, sample, now) {
                                    if a < 1.0 {
                                        self.ui.touch(r);
                                    }
                                    g.draw(&img[0], r, a * v);
                                } else {
                                    g.round(r.inset(3.0, 1.0), 2.5, t.tint(c.kind.color()).alpha(0.3));
                                }
                                inner.take_left(28.0);
                            }
                            let count = format::count(c.count as u64);
                            let side = inner.take_right(g.width(&count, Font::Caption) + 4.0);
                            g.text(&count, side, Font::Caption, t.faint, Align::Right);
                            inner.take_right(10.0);
                            g.text(&c.label, inner, Font::Body, t.text, Align::Left);
                            continue;
                        }
                        _ => continue,
                    };
                    let c = if danger { t.danger } else { t.text };
                    let icon_color = match e {
                        Entry::Do { what: Do::Cmd(Cmd::Claude), .. } => t.tint(crate::theme::CLAUDE),
                        Entry::Do { on: true, .. } => t.accent,
                        _ if danger => t.danger,
                        _ => t.soft,
                    };
                    if let Entry::Do { what: Do::Go(Place::Dir(p)), .. } = e {
                        g.folder(Rect::new(icon.x - 1.0, icon.cy() - 9.0, 18.0, 18.0), self.folder_color(p), 1.0);
                    } else {
                        g.icon(glyph, icon.x + 8.0, icon.cy(), Font::Icon, icon_color);
                    }
                    match e {
                        Entry::Sub { .. } => g.icon('\u{E76C}', inner.right() - 3.0, inner.cy(), Font::IconTiny, t.soft),
                        Entry::Do { on: true, .. } => g.icon('\u{E73E}', inner.right() - 4.0, inner.cy(), Font::IconSmall, t.accent),
                        Entry::Do { keys, .. } => g.text(keys, inner, Font::Caption, t.faint, Align::Right),
                        _ => {}
                    }
                    g.text(label, inner, Font::Body, c, Align::Left);
                }
            }
        }
        g.pop_clip();
        let m = &self.menus[level];
        let whole = m.entries.iter().map(Self::entry_height).sum::<f32>();
        if whole > view.h + 4.0 {
            let thumb = crate::ui::scroll_thumb(view.inset(0.0, 4.0), m.scroll, whole);
            g.round(Rect::new(r.right() - 5.0, thumb.y, 3.0, thumb.h), 1.5, t.text.alpha(0.25));
        }
        g.fade = 1.0;
    }

    // ------------------------------------------------ palette

    pub fn open_palette(&mut self) {
        self.commit_rename();
        self.menus.clear();
        self.over = Some(Over::Palette(Palette::default()));
        self.over_edited();
    }

    pub fn over_edited(&mut self) {
        let Some(Over::Palette(p)) = &self.over else { return };
        let text = p.field.string();
        let typed = fold_str(text.trim());
        let mut found: Vec<Found> = Vec::new();
        let claude = self.s.claude && typed.len() > 1 && fold_str("claude").starts_with(&typed);
        let mut place = |what: Do, label: String, detail: String, glyph: char, tint: Option<u32>, bonus: i32| {
            // « claude » montre aussi les dossiers où Claude a travaillé.
            let by_tag = (claude && glyph == '\u{E8B7}' && tint == Some(crate::theme::CLAUDE)).then_some(900);
            if let Some(s) = score(&typed, &label).max(by_tag) {
                found.push(Found { what, label, detail, glyph, tint, score: s + bonus });
            }
        };
        // Un chemin commencé : proposer ses sous-dossiers.
        if text.contains(['\\', '/']) || text.ends_with(':') {
            let path = crate::places::expand(text.trim());
            let cut = path.rfind(['\\', '/']).map_or(path.len(), |i| i + 1);
            let (dir, start) = (Path::new(&path[..cut]), fold_str(&path[cut..]));
            if dir.is_absolute() {
                let _ = disk::read_dir(dir, &mut disk::Buffer::default(), &mut |e| {
                    let name = String::from_utf16_lossy(e.name);
                    if e.is_dir() && fold_str(&name).starts_with(&start) && e.attrs & disk::SYSTEM == 0 {
                        let full = dir.join(&name);
                        found.push(Found { detail: full.display().to_string(), what: Do::Go(Place::Dir(full)), label: name, glyph: '\u{E8B7}', tint: Some(crate::theme::FOLDER), score: 5000 });
                    }
                    found.len() < 60
                });
            }
        } else {
            for (i, t) in self.tabs.iter().enumerate().filter(|(i, _)| *i != self.tab) {
                let p = &t.panes[t.active].place;
                place(Do::Tab(i), self.title_of(p), "Onglet ouvert".into(), '\u{E8A7}', None, 40);
            }
            for d in &self.drives {
                let (glyph, what, tint) = if d.online() {
                    let (glyph, what, color) = crate::paint::online_look(d);
                    (glyph, what, Some(color))
                } else {
                    ('\u{EDA2}', "Disque", None)
                };
                place(Do::Go(Place::Dir(d.path.clone())), d.title(), what.into(), glyph, tint, 60);
            }
            for (k, p) in &self.known {
                place(Do::Go(Place::Dir(p.clone())), k.label().into(), p.display().to_string(), k.glyph(), Some(k.color()), 55);
            }
            let mut seen: Vec<PathBuf> = self.known.iter().map(|k| k.1.clone()).chain(self.drives.iter().map(|d| d.path.clone())).collect();
            let mut dirs: Vec<(PathBuf, i32)> = self.s.pins.iter().map(|p| (p.clone(), 50)).collect();
            dirs.extend(self.claude.roots.iter().chain(&self.claude.projects).map(|p| (p.clone(), 35)));
            let now = format::now();
            dirs.extend(self.s.visits.iter().rev().map(|v| {
                let days = ((now - v.last) / format::DAY) as i32;
                (v.path.clone(), (v.count.min(20) as i32) + (20 - days).max(0))
            }));
            for (p, bonus) in dirs {
                if seen.iter().any(|s| same(s, &p)) {
                    continue;
                }
                let tint = self.folder_color(&p);
                let label = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
                place(Do::Go(Place::Dir(p.clone())), label, p.display().to_string(), '\u{E8B7}', Some(tint), bonus);
                seen.push(p);
            }
            let archive = self.pane().focus.and_then(|f| self.pane().item(f)).is_some_and(tasks::is_archive);
            for c in Cmd::PALETTE.into_iter().filter(|c| self.can(*c) && (*c != Cmd::Extract || archive)) {
                let i = c.info();
                let tint = (c == Cmd::Claude).then_some(crate::theme::CLAUDE);
                place(Do::Cmd(c), i.label.into(), i.keys.into(), i.glyph, tint, if typed.is_empty() { 0 } else { 20 });
            }
            if !typed.is_empty() {
                for r in &self.recent {
                    let name = r.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    place(Do::File(r.path.clone()), name, "Fichier récent".into(), '\u{E8A5}', Some(Kind::Document.color()), 0);
                }
            }
        }
        found.sort_by_key(|f| std::cmp::Reverse(f.score));
        found.truncate(60);
        if let Some(Over::Palette(p)) = &mut self.over {
            p.found = found;
            p.at = 0;
            p.scroll = 0.0;
        }
        self.redraw();
    }

    pub fn press_row(&mut self, i: usize) {
        let what = match &self.over {
            Some(Over::Palette(p)) => p.found.get(i).map(|f| f.what.clone()),
            _ => None,
        };
        if let Some(w) = what {
            self.over = None;
            self.redraw();
            self.act(w);
        }
    }

    fn paint_palette(&mut self, g: &mut Gfx, all: Rect) {
        let t = self.ui.t;
        let w = 620f32.min(all.w - 40.0);
        let Some(Over::Palette(p)) = &mut self.over else { return };
        let rows = p.found.len().clamp(1, 9);
        let h = 60.0 + rows as f32 * 44.0 + 10.0;
        let r = Rect::new(all.cx() - w / 2.0, (all.h * 0.13).max(56.0), w, h);
        self.ui.zone(all, Act::Dismiss);
        self.ui.zone(r, Act::Wall);
        g.shadow(r, 16.0, 26.0, 0.50 * self.ui.t.shade);
        g.round(r, 16.0, t.raised);
        g.outline(r, 16.0, 1.0, t.line);
        let mut inner = r;
        let top = inner.take_top(58.0);
        g.icon('\u{E721}', top.x + 27.0, top.cy(), Font::Icon, t.accent);
        let text = Rect::new(top.x + 52.0, top.y, top.w - 72.0, top.h);
        self.text_rects[3] = text;
        self.ui.zone_as(top, Act::Input(3), Cursor::Text);
        let now = self.ui.now;
        p.field.draw(g, &t, text, Font::Title, true, "Un dossier, une action, un fichier…", now);
        g.hline(r.x, top.bottom(), r.w, t.line);
        inner.take_top(6.0);
        let body = inner.inset(8.0, 0.0);
        g.push_clip(Rect { h: body.h - 4.0, ..body });
        if p.found.is_empty() {
            g.text("Rien de ce nom.", Rect { h: 40.0, ..body }, Font::Body, t.soft, Align::Center);
        }
        // Garder la ligne active visible.
        let most = (p.found.len() as f32 * 44.0 - rows as f32 * 44.0).max(0.0);
        p.scroll = p.scroll.clamp(0.0, most);
        for (i, f) in p.found.iter().enumerate() {
            let b = Rect::new(body.x, body.y + i as f32 * 44.0 - p.scroll, body.w, 42.0);
            if !b.meets(&body) {
                continue;
            }
            let act = Act::Row(i);
            self.ui.zone(b.clip(&body), act.clone());
            let glow = self.ui.glow(&act, b);
            if i == p.at {
                g.round(b, 9.0, t.select);
            } else {
                g.round(b, 9.0, t.hover.alpha(glow));
            }
            let c = f.tint.map_or(t.soft, |c| t.tint(c));
            if let Do::File(path) = &f.what {
                let item = crate::home::plain_item(path, 0);
                let look = Look { item: &item, path, color: 0, claude: false, opacity: 1.0 };
                item_icon(&mut self.ui, g, &mut self.images, &look, Rect::new(b.x + 10.0, b.cy() - 11.0, 22.0, 22.0));
            } else if f.glyph == '\u{E8B7}' {
                let r = Rect::new(b.x + 10.0, b.cy() - 11.0, 22.0, 22.0);
                g.folder(r, f.tint.unwrap_or(crate::theme::FOLDER), 1.0);
                if f.tint == Some(crate::theme::CLAUDE) {
                    g.spark(r.x + 15.0, r.y + 13.2, 3.1, rgba(0xffffff, 0.95));
                }
            } else {
                g.icon(f.glyph, b.x + 21.0, b.cy(), Font::Icon, c);
            }
            let lw = g.width(&f.label, Font::Body).min(b.w * 0.6);
            g.text(&f.label, Rect::new(b.x + 44.0, b.y, lw + 2.0, b.h), Font::Body, t.text, Align::Left);
            g.text(&f.detail, Rect::new(b.x + 58.0 + lw, b.y, b.w - lw - 72.0, b.h), Font::Small, t.faint, Align::Right);
        }
        g.pop_clip();
    }

    // ------------------------------------------------ clavier et molette

    /// `true` si la touche a servi.
    pub fn over_key(&mut self, k: VIRTUAL_KEY) -> bool {
        if k == VK_ESCAPE {
            self.over = None;
            return true;
        }
        match &mut self.over {
            Some(Over::Palette(p)) => {
                let n = p.found.len().max(1);
                match k {
                    VK_DOWN | VK_TAB => p.at = (p.at + 1) % n,
                    VK_UP => p.at = (p.at + n - 1) % n,
                    VK_NEXT => p.at = (p.at + 8).min(n - 1),
                    VK_PRIOR => p.at = p.at.saturating_sub(8),
                    VK_RETURN => {
                        let at = p.at;
                        self.press_row(at);
                        return true;
                    }
                    _ => return false,
                }
                let y = p.at as f32 * 44.0;
                p.scroll = p.scroll.clamp((y - 8.0 * 44.0).max(0.0), y);
                true
            }
            Some(Over::Dialog(d)) => {
                match (k, d) {
                    (VK_RETURN, _) => self.answer(1),
                    (VK_TAB, Dialog::Batch(b)) => b.active = if b.numbered { 2 } else { 1 - b.active.min(1) },
                    _ => return false,
                }
                true
            }
            Some(Over::Quick) => {
                match k {
                    VK_SPACE | VK_RETURN => {
                        self.over = None;
                        if k == VK_RETURN {
                            self.run(Cmd::Open);
                        }
                    }
                    VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN => self.step_quick(matches!(k, VK_RIGHT | VK_DOWN)),
                    _ => return false,
                }
                true
            }
            _ => k != VK_F1 && k != VK_F11,
        }
    }

    /// Passe au fichier voisin sans quitter l'aperçu rapide.
    fn step_quick(&mut self, next: bool) {
        let pane = self.pane_mut();
        let last = pane.order.len().saturating_sub(1);
        let at = pane.focus.map_or(0, |f| if next { (f + 1).min(last) } else { f.saturating_sub(1) });
        pane.only(at);
        pane.reveal_later = Some(at);
        self.want_preview();
        self.redraw();
    }

    pub fn scroll_over(&mut self, step: f32) {
        match &mut self.over {
            Some(Over::Palette(p)) => p.scroll += step,
            Some(Over::Quick) => self.preview_scroll = (self.preview_scroll + step).max(0.0),
            _ => {}
        }
    }

    // ------------------------------------------------ fenêtres

    pub fn paint_over(&mut self, g: &mut Gfx, all: Rect) {
        let dim = |g: &Gfx, a: f32| g.fill(all, rgba(0x05070c, a));
        match &self.over {
            Some(Over::Palette(_)) => {
                dim(g, 0.28);
                self.paint_palette(g, all);
            }
            Some(over) => {
                let quick = matches!(over, Over::Quick);
                dim(g, if quick { 0.91 } else { 0.45 });
                self.ui.zone(all, Act::Dismiss);
                match over {
                    Over::Dialog(_) => self.paint_dialog(g, all),
                    Over::Settings => self.paint_settings(g, all),
                    Over::Shortcuts => self.paint_shortcuts(g, all),
                    _ => self.paint_quick(g, all),
                }
            }
            None => self.ui.zone(all, Act::Dismiss),
        }
        for level in 0..self.menus.len() {
            self.paint_menu(g, level);
        }
    }

    fn panel(&mut self, g: &mut Gfx, all: Rect, w: f32, h: f32, title: &str) -> Rect {
        let t = self.ui.t;
        let r = all.centered(w.min(all.w - 32.0), h.min(all.h - 32.0));
        self.ui.zone(r, Act::Wall);
        g.shadow(r, 16.0, 28.0, 0.50 * self.ui.t.shade);
        g.round(r, 16.0, t.raised);
        g.outline(r, 16.0, 1.0, t.line);
        let close = Rect::new(r.right() - 46.0, r.y + 14.0, 32.0, 32.0);
        self.ui.icon_button(g, close, '\u{E711}', Act::Dismiss, true, false);
        let mut inner = r.inset(26.0, 20.0);
        g.text(title, inner.take_top(28.0), Font::Title, t.text, Align::Left);
        inner.take_top(12.0);
        inner
    }

    /// Boutons alignés à droite, du principal au secondaire.
    fn buttons(&mut self, g: &mut Gfx, area: Rect, list: &[(&str, u8, Tone)]) {
        let mut r = area;
        for (label, id, tone) in list {
            let w = self.ui.button_width(g, None, label).max(96.0);
            let b = r.take_right(w);
            self.ui.button(g, b.centered(w, 36.0), None, label, Act::Button(*id), *tone);
            r.take_right(8.0);
        }
    }

    fn name_list(&mut self, g: &mut Gfx, r: Rect, paths: &[PathBuf]) {
        let t = self.ui.t;
        let fit = (r.h / 26.0) as usize;
        let more = paths.len() > fit;
        for (i, p) in paths.iter().take(if more { fit - 1 } else { fit }).enumerate() {
            let line = Rect::new(r.x, r.y + i as f32 * 26.0, r.w, 26.0);
            g.circle(line.x + 4.0, line.cy(), 2.5, t.faint);
            g.text(&p.file_name().unwrap_or(p.as_os_str()).to_string_lossy(), Rect { x: line.x + 16.0, w: line.w - 16.0, ..line }, Font::Body, t.text, Align::Left);
        }
        if more {
            let line = Rect::new(r.x + 16.0, r.y + (fit - 1) as f32 * 26.0, r.w - 16.0, 26.0);
            g.text(&format!("et {} de plus", format::count((paths.len() + 1 - fit) as u64)), line, Font::Body, t.faint, Align::Left);
        }
    }

    fn paint_dialog(&mut self, g: &mut Gfx, all: Rect) {
        let t = self.ui.t;
        let Some(Over::Dialog(d)) = &self.over else { return };
        let lines = |n: usize| (n.min(6) as f32) * 26.0;
        match d {
            Dialog::EmptyTrash => {
                let mut r = self.panel(g, all, 460.0, 190.0, "Vider la corbeille ?");
                g.text("Tout ce qu'elle contient sera supprimé pour toujours.", r.take_top(26.0), Font::Body, t.soft, Align::Left);
                self.buttons(g, r.take_bottom(40.0), &[("Vider", 1, Tone::Danger), ("Garder", 0, Tone::Plain)]);
            }
            Dialog::Replace => {
                let mut r = self.panel(g, all, 560.0, 296.0, "Ouvrir tous les dossiers ici ?");
                self.buttons(g, r.take_bottom(40.0), &[("Continuer", 1, Tone::Accent), ("Annuler", 0, Tone::Plain)]);
                let mut say = |text: &str, c| {
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let h = g.paragraph(&wide, r, Font::Body, c, Align::Left);
                    r.take_top(h + 12.0);
                };
                say("Windows va te demander ton accord. Réponds « Oui » : c'est lui qui fait le changement.", t.text);
                // La version du Store n'a pas le droit de toucher aux épingles : c'est à l'utilisateur de le faire.
                say("L'icône jaune de la barre des tâches ouvrira toujours l'Explorateur Windows. Pour la remplacer : clic droit sur l'icône d'Explorateur, puis « Épingler à la barre des tâches ».", t.soft);
                say("Avant de désinstaller Explorateur, reviens couper ce réglage. Sinon, tes dossiers ne s'ouvriront plus tant que tu ne l'auras pas réinstallé.", t.danger);
            }
            Dialog::Erase(paths) => {
                let paths = paths.clone();
                let mut r = self.panel(g, all, 500.0, 210.0 + lines(paths.len()), "Supprimer pour toujours ?");
                g.text("Sans passer par la corbeille : impossible d'annuler.", r.take_top(26.0), Font::Body, t.soft, Align::Left);
                self.buttons(g, r.take_bottom(40.0), &[("Supprimer", 1, Tone::Danger), ("Garder", 0, Tone::Plain)]);
                r.take_top(8.0);
                self.name_list(g, Rect { h: r.h - 10.0, ..r }, &paths);
            }
            Dialog::Clash { taken, dest, .. } => {
                let (taken, dest) = (taken.clone(), self.title_of(&Place::Dir(dest.clone())));
                let mut r = self.panel(g, all, 560.0, 216.0 + lines(taken.len()), "Ces noms existent déjà");
                g.text(&format!("Dans « {dest} ». Que faire ?"), r.take_top(26.0), Font::Body, t.soft, Align::Left);
                self.buttons(g, r.take_bottom(40.0), &[("Garder les deux", 1, Tone::Accent), ("Remplacer", 2, Tone::Plain), ("Ignorer ceux-là", 3, Tone::Plain)]);
                r.take_top(8.0);
                self.name_list(g, Rect { h: r.h - 10.0, ..r }, &taken);
            }
            Dialog::Locks(_) => self.paint_locks(g, all),
            Dialog::Batch(b) => {
                let names = b.names();
                let problem = b.problem(&names);
                let (numbered, n) = (b.numbered, b.paths.len());
                let old: Vec<String> = b.paths.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
                let mut r = self.panel(g, all, 640.0, 480.0, &format!("Renommer {n} éléments"));
                let tabs = r.take_top(32.0);
                let w = self.ui.chip(g, tabs.x, tabs.y, "Remplacer du texte", None, Act::Button(10), !numbered);
                self.ui.chip(g, tabs.x + w + 8.0, tabs.y, "Nom et numéro", None, Act::Button(11), numbered);
                r.take_top(8.0);
                let mut row = r.take_top(36.0);
                let now = self.ui.now;
                let shown: &[(usize, &str)] = if numbered { &[(2, "Nom commun")] } else { &[(0, "Chercher"), (1, "Remplacer par")] };
                let each = (row.w - 10.0 * (shown.len() - 1) as f32) / shown.len() as f32;
                for (i, hint) in shown {
                    let f = row.take_left(each);
                    row.take_left(10.0);
                    let Some(Over::Dialog(Dialog::Batch(b))) = &mut self.over else { return };
                    let on = b.active == *i;
                    g.round(f, 8.0, t.field);
                    g.outline(f, 8.0, if on { 1.6 } else { 1.0 }, if on { t.accent } else { t.line });
                    let inner = f.inset(12.0, 0.0);
                    self.text_rects[3 + i] = inner;
                    self.ui.zone_as(f, Act::Input(3 + *i as u8), Cursor::Text);
                    b.fields[*i].draw(g, &t, inner, Font::Body, on, hint, now);
                }
                r.take_top(12.0);
                let low = r.take_bottom(40.0);
                self.buttons(g, low, &[("Renommer", 1, Tone::Accent), ("Annuler", 0, Tone::Plain)]);
                let changed = old.iter().zip(&names).filter(|(a, b)| a != b).count();
                let (note, c) = match &problem {
                    Some(p) => (p.clone(), t.danger),
                    None if changed == 0 => ("Aucun nom ne change".into(), t.faint),
                    None => (format!("{} chang{}", format::plural(changed, "nom", "noms"), if changed > 1 { "ent" } else { "e" }), t.soft),
                };
                g.text(&note, Rect { w: low.w - 230.0, ..low }, Font::Small, c, Align::Left);
                g.round(Rect { h: r.h - 12.0, ..r }, 10.0, t.field);
                let fit = ((r.h - 24.0) / 26.0) as usize;
                // D'abord ce qui change : c'est ce qu'il faut vérifier.
                let mut pairs: Vec<(&String, &String)> = old.iter().zip(&names).collect();
                pairs.sort_by_key(|(a, b)| a == b);
                for (i, (old, new)) in pairs.into_iter().take(fit).enumerate() {
                    let line = Rect::new(r.x + 14.0, r.y + 6.0 + i as f32 * 26.0, r.w - 28.0, 26.0);
                    let half = line.w / 2.0 - 14.0;
                    g.text(old, Rect { w: half, ..line }, Font::Small, t.faint, Align::Left);
                    g.icon('\u{E72A}', line.cx(), line.cy(), Font::IconTiny, t.faint);
                    let c = if old == new { t.soft } else { t.text };
                    g.text(new, Rect { x: line.cx() + 14.0, w: half, ..line }, Font::Small, c, Align::Left);
                }
            }
        }
    }

    /// Réponse à une fenêtre : 1 est le choix principal, 0 ferme.
    fn answer(&mut self, n: u8) {
        match self.over {
            Some(Over::Settings) => return self.press_setting(n),
            Some(Over::Quick) => return self.step_quick(n == QUICK_NEXT),
            _ => {}
        }
        match (&mut self.over, n) {
            (Some(Over::Dialog(Dialog::Batch(b))), 10 | 11) => {
                b.numbered = n == 11;
                b.active = if b.numbered { 2 } else { 0 };
                return self.redraw();
            }
            (Some(Over::Dialog(Dialog::Batch(b))), 1) => {
                let names = b.names();
                if b.problem(&names).is_some() {
                    return;
                }
                let pairs: Vec<(PathBuf, PathBuf)> =
                    b.paths.iter().zip(&names).map(|(p, n)| (p.clone(), p.with_file_name(n))).filter(|(a, b)| a != b).collect();
                self.over = None;
                self.rename_all(pairs);
                return self.redraw();
            }
            (Some(Over::Dialog(Dialog::Locks(_))), 1..) => return self.answer_locks(n),
            _ => {}
        }
        let Some(Over::Dialog(d)) = self.over.take() else { return };
        self.redraw();
        match (d, n) {
            (Dialog::EmptyTrash, 1) => {
                self.out.run(|out| {
                    let done = crate::trash::empty();
                    out.send(match done {
                        Ok(()) => Msg::Note("Corbeille vidée".into()),
                        Err(e) => Msg::Failed(e),
                    });
                });
                if self.pane().place == Place::Trash {
                    let now = self.ui.now;
                    self.pane_mut().stale = Some(now + 0.6);
                }
            }
            (Dialog::Erase(paths), 1) => self.erase(paths),
            (Dialog::Replace, 1) => self.ask_windows(true),
            (Dialog::Replace, _) => self.over = Some(Over::Settings),
            (Dialog::Clash { sources, dest, moving, cut, .. }, 1) => self.transfer_now(sources, dest, moving, cut, Clash::KeepBoth),
            (Dialog::Clash { sources, dest, moving, cut, .. }, 2) => self.transfer_now(sources, dest, moving, cut, Clash::Replace),
            (Dialog::Clash { mut sources, dest, moving, cut, taken }, 3) => {
                sources.retain(|s| !taken.contains(s));
                if !sources.is_empty() {
                    self.transfer_now(sources, dest, moving, cut, Clash::KeepBoth);
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------ qui bloque ce fichier ?

    pub fn show_locks(&mut self, paths: Vec<PathBuf>, retry: Option<Job>, cut: bool) {
        if paths.is_empty() {
            return;
        }
        let id = self.id();
        self.over = Some(Over::Dialog(Dialog::Locks(Locks { id, paths, retry: retry.map(|j| (j, cut)), found: None, asked: Vec::new(), stop: Arc::default() })));
        self.look_locks(None);
        self.redraw();
    }

    /// Cherche, après avoir fermé un programme s'il est donné ; `true` pour l'arrêter net.
    fn look_locks(&mut self, first: Option<(Holder, bool)>) {
        let Some(Over::Dialog(Dialog::Locks(l))) = &mut self.over else { return };
        let (id, paths, stop) = (l.id, l.paths.clone(), l.stop.clone());
        self.out.run(move |out| {
            if let Some((h, force)) = first {
                locks::end(&h, force);
            }
            out.send(Msg::Locks(id, locks::scan(&paths, Duration::from_secs(8), &stop)));
        });
    }

    pub fn locks_found(&mut self, id: u64, found: Users) {
        let Some(Over::Dialog(Dialog::Locks(l))) = &mut self.over else { return };
        if l.id != id {
            return;
        }
        // Le dernier programme gênant vient de partir : l'opération arrêtée reprend toute seule.
        let freed = !l.asked.is_empty() && !found.holders.iter().any(|h| h.firm);
        l.found = Some(found);
        if freed && l.retry.is_some() {
            self.answer_locks(1);
        }
        self.redraw();
    }

    fn answer_locks(&mut self, n: u8) {
        let Some(Over::Dialog(Dialog::Locks(l))) = &mut self.over else { return };
        if let Some(i) = n.checked_sub(HOLDER) {
            // Pendant une recherche, la liste affichée n'est plus sûre.
            let Some(h) = l.found.as_ref().and_then(|f| f.holders.get(i as usize)).cloned() else { return };
            let force = h.end == End::Stop || h.pids.iter().any(|p| l.asked.contains(p));
            l.asked.extend(&h.pids);
            l.found = None;
            self.look_locks(Some((h, force)));
        } else if let Some((job, cut)) = l.retry.take() {
            // Toujours bloqué, et l'utilisateur insiste : Windows posera ses propres questions.
            let insist = l.found.as_ref().is_none_or(|f| !f.holders.is_empty());
            self.over = None;
            self.launch(job, cut, insist);
        } else {
            l.found = None;
            self.look_locks(None);
        }
        self.redraw();
    }

    fn paint_locks(&mut self, g: &mut Gfx, all: Rect) {
        let t = self.ui.t;
        let Some(Over::Dialog(Dialog::Locks(l))) = &self.over else { return };
        let name = |p: &Path| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned();
        let what = if l.paths.len() == 1 { format!("« {} »", name(&l.paths[0])) } else { format!("ces {} éléments", l.paths.len()) };
        let (retry, asked) = (l.retry.is_some(), l.asked.clone());
        let found = l.found.clone();
        let list = found.as_ref().map_or(&[][..], |f| &f.holders);
        let shown = list.len().min(HOLDERS);
        let noun = match &l.paths[..] {
            [p] if p.is_dir() => "ce dossier",
            [_] => "ce fichier",
            _ => "ces éléments",
        };
        let title = if retry { format!("Un programme garde {noun}") } else { format!("Qui bloque {noun} ?") };
        const LINE: f32 = 58.0;
        let mut r = self.panel(g, all, 600.0, 172.0 + (shown.max(1) as f32) * LINE, &title);
        let firm = list.iter().any(|h| h.firm);
        let note = match (&found, list.len()) {
            (None, _) => format!("Je cherche qui utilise {what}…"),
            (Some(f), 0) if f.partial => format!("Rien trouvé dans {what}, mais il y a trop de fichiers pour tout regarder."),
            (_, 0) => format!("Aucun programme n'utilise {what}."),
            _ if firm || retry => format!("Impossible de toucher à {what} tant que c'est ouvert :"),
            _ => format!("Rien ne bloque {what}, mais c'est ouvert ici :"),
        };
        g.text(&note, r.take_top(24.0), Font::Body, t.soft, Align::Left);
        let low = r.take_bottom(40.0);
        let main = if retry { "Réessayer" } else { "Chercher encore" };
        self.buttons(g, low, &[(main, 1, if retry { Tone::Accent } else { Tone::Plain }), (if retry { "Laisser" } else { "OK" }, 0, Tone::Plain)]);
        if list.len() > shown {
            g.text(&format!("et {} de plus", list.len() - shown), Rect { w: low.w - 280.0, ..low }, Font::Small, t.faint, Align::Left);
        }
        r.take_top(8.0);
        if list.is_empty() {
            let line = Rect { h: LINE - 8.0, ..r };
            let text = match &found {
                None => "",
                Some(_) => "Si Windows refuse quand même, c'est une question de droits d'accès.",
            };
            g.text(text, line, Font::Small, t.faint, Align::Left);
        }
        for (i, h) in list.iter().take(shown).enumerate() {
            let line = r.take_top(LINE);
            g.round(line.inset(0.0, 3.0), 10.0, t.field);
            g.outline(line.inset(0.0, 3.0), 10.0, 1.0, t.line);
            let mut inner = line.inset(12.0, 3.0);
            let again = h.pids.iter().any(|p| asked.contains(p));
            // Ce qui ne gêne personne n'a pas à être fermé.
            let act = match h.end {
                _ if !h.firm && !retry => None,
                End::Ask if again => Some(("Forcer", Tone::Danger)),
                End::Ask => Some(("Fermer", Tone::Accent)),
                End::Stop => Some(("Arrêter", Tone::Danger)),
                _ => None,
            };
            if let Some((label, tone)) = act {
                let w = self.ui.button_width(g, None, label).max(88.0);
                let b = inner.take_right(w);
                self.ui.button(g, b.centered(w, 32.0), None, label, Act::Button(HOLDER + i as u8), tone);
                inner.take_right(12.0);
            }
            let icon = inner.take_left(38.0);
            let place = g.snap_rect(Rect::new(icon.x, icon.cy() - 14.0, 28.0, 28.0));
            let px = g.px(place.w);
            let image = h.exe.as_ref().and_then(|e| self.images.get(Key::File(e.clone(), px), e, self.ui.now).map(|(i, a)| (i[0].clone(), a)));
            match image {
                Some((img, a)) => {
                    if a < 1.0 {
                        self.ui.touch(place);
                    }
                    g.draw(&img, place, a);
                }
                None => g.icon('\u{ECAA}', place.cx(), place.cy(), Font::Icon, t.faint),
            }
            let sample = name(&h.sample);
            let detail = match h.end {
                End::Folder => "Ferme sa fenêtre qui montre ce dossier, ou son volet d'aperçu.".into(),
                End::Never => "Fait partie de Windows : il le lâchera tout seul, ou après un redémarrage.".into(),
                _ if again => "Toujours ouvert. Forcer perd ce qui n'est pas enregistré.".into(),
                _ if !h.firm => format!("Utilise « {sample} » sans le bloquer"),
                End::Stop => format!("Garde « {sample} ». Pas de fenêtre à fermer."),
                _ if h.files > 1 => format!("Garde « {sample} » et {} de plus", format::count(h.files as u64 - 1)),
                _ => format!("Garde « {sample} »"),
            };
            g.text(&h.name, Rect::new(inner.x, line.y + 8.0, inner.w, 22.0), Font::Strong, t.text, Align::Left);
            g.text(&detail, Rect::new(inner.x, line.y + 29.0, inner.w, 20.0), Font::Small, if again { t.danger } else { t.soft }, Align::Left);
        }
    }

    // ------------------------------------------------ réglages

    /// Version du Store : Windows pose sa question, dans sa propre fenêtre.
    fn ask_windows(&mut self, on: bool) {
        self.over = Some(Over::Settings);
        self.out.run(move |out| {
            out.send(match integration::ask_windows(on) {
                Ok(now) => Msg::Replaced { on: now, wanted: on },
                Err(e) => Msg::Failed(format!("Windows n'a pas pu ouvrir ses réglages : {e}")),
            });
        });
    }

    pub fn say_opener(&mut self, ours: bool) {
        self.toast(if ours { "Les dossiers s'ouvrent maintenant ici." } else { "L'Explorateur Windows a repris sa place." }, '\u{E73E}', false);
    }

    fn paint_settings(&mut self, g: &mut Gfx, all: Rect) {
        let t = self.ui.t;
        let mut r = self.panel(g, all, 600.0, 592.0, "Réglages");
        // Dans une petite fenêtre, les lignes se resserrent.
        let row = (r.h / 11.0).min(46.0);
        let mut line = |app: &mut App, g: &mut Gfx, label: &str, detail: &str| {
            let mut l = r.take_top(row);
            let detail = if row < 42.0 { "" } else { detail };
            g.hline(l.x, l.y, l.w, app.ui.t.line);
            let control = l.take_right(250.0);
            g.text(label, Rect::new(l.x, l.y + if detail.is_empty() { 0.0 } else { 5.0 }, l.w, if detail.is_empty() { l.h } else { 20.0 }), Font::Body, t.text, Align::Left);
            if !detail.is_empty() {
                g.text(detail, Rect::new(l.x, l.y + 23.0, l.w + 180.0, 18.0), Font::Caption, t.faint, Align::Left);
            }
            control
        };
        let c = line(self, g, "Thème", "");
        let mut x = c.right();
        for (i, label) in [(2u8, "Clair"), (1, "Sombre"), (0, "Automatique")] {
            let on = self.s.mode as u8 == i;
            let w = g.width(label, Font::Small) + 22.0;
            x -= w + 6.0;
            self.ui.chip(g, x + 6.0, c.cy() - 13.0, label, None, Act::Button(20 + i), on);
        }
        let c = line(self, g, "Couleur", "");
        for (i, (_, hex)) in ACCENTS.iter().enumerate() {
            let hex = if *hex == 0 { crate::theme::system_accent() } else { *hex };
            let (x, y) = (c.right() - 12.0 - (ACCENTS.len() - 1 - i) as f32 * 30.0, c.cy());
            let act = Act::Button(30 + i as u8);
            let z = Rect::new(x - 14.0, y - 14.0, 28.0, 28.0);
            self.ui.zone(z, act.clone());
            let glow = self.ui.glow(&act, z);
            g.circle(x, y, 9.0 + glow, rgb(hex));
            if self.s.accent == i {
                g.ring(x, y, 12.5, 2.0, t.text);
            }
            if i == ACCENTS.len() - 1 {
                g.icon('\u{E770}', x, y, Font::IconTiny, rgba(0xffffff, 0.95));
            }
        }
        // Désinstaller l'appli du Store ne prévient pas le programme : il ne peut pas rendre la place lui-même.
        let opener = if integration::store().is_some() { "Dossiers et Windows+E ; à couper avant de désinstaller" } else { "Dossiers et Windows+E s'ouvrent ici ; l'original reste installé" };
        let switches: [(&str, &str, u8, bool); 9] = [
            ("Fond teinté", "Les couleurs du papier peint, très floues", 40, self.s.backdrop),
            ("Lignes serrées", "Plus d'éléments à l'écran", 41, self.s.compact),
            ("Fichiers cachés", "", 42, self.s.hidden),
            ("Extensions des fichiers", "", 43, self.s.extensions),
            ("Taille des dossiers", "Calculée en arrière-plan", 44, self.s.folder_sizes),
            ("Rouvrir les onglets", "Au prochain démarrage", 45, self.s.session),
            ("Remplacer l'Explorateur Windows", opener, 46, integration::is_active()),
            ("Volet d'aperçu", "", 47, self.s.preview),
            ("Dossiers Claude", "Raccourcis vers les projets de Claude Code, et « Lancer Claude ici »", 48, self.s.claude),
        ];
        for (label, detail, id, on) in switches {
            let c = line(self, g, label, detail);
            self.ui.switch(g, Rect::new(c.right() - 42.0, c.cy() - 11.0, 42.0, 22.0), Act::Button(id), on);
        }
    }

    fn press_setting(&mut self, n: u8) {
        match n {
            20..=22 => {
                self.s.mode = [Mode::Auto, Mode::Dark, Mode::Light][(n - 20) as usize];
                self.restyle();
            }
            30..=37 => {
                self.s.accent = (n - 30) as usize;
                self.restyle();
            }
            40 => {
                self.s.backdrop = !self.s.backdrop;
                self.restyle();
            }
            41 => self.s.compact = !self.s.compact,
            42 => {
                self.s.hidden = !self.s.hidden;
                self.rearrange_all();
            }
            43 => self.s.extensions = !self.s.extensions,
            44 => self.s.folder_sizes = !self.s.folder_sizes,
            45 => self.s.session = !self.s.session,
            46 if integration::store().is_some() => {
                if integration::is_active() {
                    self.ask_windows(false);
                } else {
                    self.over = Some(Over::Dialog(Dialog::Replace));
                }
            }
            46 => {
                let done = if integration::is_active() { integration::restore() } else { integration::enable() };
                match done {
                    Ok(()) => self.say_opener(integration::is_active()),
                    Err(e) => self.toast(&tasks::explain(&e), '\u{E783}', true),
                }
            }
            47 => self.s.preview = !self.s.preview,
            48 => {
                self.s.claude = !self.s.claude;
                self.load_claude();
            }
            _ => {}
        }
        self.changed();
        self.redraw();
    }

    // ------------------------------------------------ raccourcis

    fn paint_shortcuts(&mut self, g: &mut Gfx, all: Rect) {
        let t = self.ui.t;
        const GROUPS: [(&str, &[Cmd]); 4] = [
            ("Se déplacer", &[Cmd::Back, Cmd::Forward, Cmd::Up, Cmd::Home, Cmd::Address, Cmd::Palette, Cmd::Search, Cmd::SearchAll, Cmd::Space]),
            ("Onglets et volets", &[Cmd::NewTab, Cmd::CloseTab, Cmd::ReopenTab, Cmd::NextTab, Cmd::NewWindow, Cmd::Split, Cmd::OtherPane, Cmd::Preview, Cmd::FullScreen]),
            ("Fichiers", &[Cmd::Open, Cmd::OpenTab, Cmd::QuickLook, Cmd::Rename, Cmd::NewFolder, Cmd::Duplicate, Cmd::CopyPath, Cmd::Recycle, Cmd::Erase, Cmd::Undo, Cmd::Properties, Cmd::More]),
            ("Afficher", &[Cmd::View(View::Gallery), Cmd::View(View::Grid), Cmd::View(View::List), Cmd::View(View::Details), Cmd::Group, Cmd::Hidden, Cmd::Claude, Cmd::Terminal, Cmd::Settings]),
        ];
        let r = self.panel(g, all, 860.0, 602.0, "Raccourcis clavier");
        // 21 lignes et 2 titres par colonne, resserrés si la fenêtre est petite.
        let step = ((r.h - 66.0) / 21.0).min(21.0);
        let half = r.w / 2.0 - 14.0;
        let mut y = [r.y, r.y];
        for (i, (title, cmds)) in GROUPS.iter().enumerate() {
            let c = i % 2;
            let x = r.x + c as f32 * (half + 28.0);
            g.text(title, Rect::new(x, y[c], half, 24.0), Font::Strong, t.accent, Align::Left);
            y[c] += 26.0;
            for cmd in cmds.iter().filter(|c| **c != Cmd::Claude || self.s.claude) {
                let info = cmd.info();
                let line = Rect::new(x, y[c], half, step);
                g.text(info.label, line, Font::Small, t.text, Align::Left);
                g.text(info.keys, line, Font::Small, t.soft, Align::Right);
                y[c] += step;
            }
            y[c] += 14.0;
        }
    }

    // ------------------------------------------------ aperçu rapide

    fn paint_quick(&mut self, g: &mut Gfx, all: Rect) {
        let white: Color = rgb(0xf2f4fa);
        let pane = self.pane();
        let Some((path, item)) = pane.focus.and_then(|f| Some((pane.path(f)?, *pane.item(f)?))) else {
            self.over = None;
            return;
        };
        let (at, n) = (pane.focus.unwrap_or(0), pane.order.len());
        let mut r = all.inset(all.w * 0.06, 22.0);
        let mut head = r.take_top(48.0);
        let close = head.take_right(40.0);
        self.ui.icon_button(g, close.centered(36.0, 36.0), '\u{E711}', Act::Dismiss, true, false);
        let bw = self.ui.button_width(g, Some(' '), "Ouvrir");
        let open = head.take_right(bw + 10.0);
        self.ui.button(g, open.centered(bw, 34.0), Some('\u{E8E5}'), "Ouvrir", Act::Cmd(Cmd::Open), Tone::Accent);
        let name: Vec<u16> = path.file_name().unwrap_or_default().to_string_lossy().encode_utf16().collect();
        g.text16(&name, Rect { h: 26.0, ..head }, Font::Title, white, Align::Left);
        let size = if item.is_dir() { String::new() } else { format!(" · {}", format::size(item.size)) };
        let mut info = format!("{}{size} · {} sur {}", item.label(), format::count(at as u64 + 1), format::count(n as u64));
        let ready = self.preview.as_ref().is_some_and(|p| p.path == path);
        if let Some(d) = self.preview.as_ref().filter(|_| ready).and_then(|p| p.facts.iter().find(|f| f.0 == "Dimensions")) {
            info += &format!(" · {}", d.1);
        }
        g.text(&info, Rect { y: head.y + 25.0, h: 20.0, ..head }, Font::Small, white.alpha(0.65), Align::Left);
        r.take_top(14.0);
        r.take_bottom(12.0);
        self.ui.zone(r, Act::Wall);
        for (id, glyph, x, on) in [(QUICK_PREV, '\u{E76B}', all.w * 0.03, at > 0), (QUICK_NEXT, '\u{E76C}', all.w * 0.97, at + 1 < n)] {
            let b = Rect::new(x - 18.0, r.cy() - 18.0, 36.0, 36.0);
            self.ui.icon_button(g, b, glyph, Act::Button(id), on, false);
        }
        if !(ready && self.paint_body(g, r, true)) {
            let look = Look { item: &item, path: &path, color: self.folder_color(&path), claude: self.claude.contains(&path), opacity: 1.0 };
            item_icon(&mut self.ui, g, &mut self.images, &look, r.centered(160.0, 160.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_and_batch_names() {
        let s = |t: &str, n: &str| score(&fold_str(t), n);
        assert!(s("tele", "Téléchargements") > s("tele", "Mon téléphone"));
        assert!(s("nd", "Nouveau dossier").is_some() && s("xyz", "Nouveau dossier").is_none());
        let Dialog::Batch(mut b) = Dialog::batch(vec!["C:\\x\\a.JPG".into(), "C:\\x\\b.png".into()]) else { panic!() };
        b.numbered = true;
        b.fields[2].set("Été");
        assert_eq!(b.names(), ["Été 01.JPG", "Été 02.png"]);
        b.numbered = false;
        b.fields[0].set("a");
        b.fields[1].set("b");
        assert_eq!(b.names(), ["b.JPG", "b.png"]);
        assert_eq!(swap("Photo photo.jpg", "PHOTO", "é"), "é é.jpg");
        assert!(b.problem(&b.names()).is_none());
        assert!(b.problem(&["z".into(), "Z".into()]).is_some());
    }
}
