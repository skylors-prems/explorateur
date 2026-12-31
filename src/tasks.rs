//! Travaux d'arrière-plan et messages qu'ils envoient à l'interface.

use crate::claude::Claude;
use crate::disk::{self, Buffer};
use crate::gfx::Pixels;
use crate::images::{self, start_com};
use crate::integration::may_create;
use crate::kind::{self, Kind};
use crate::listing::{Item, Listing, Query, fold};
use crate::ops::{self, Job, Outcome, Progress, Undo};
use crate::places::{self, Drive};
use crate::preview::Preview;
use crate::shell::Program;
use crate::space::Map;
use crate::trash::{self, Trashed};
use crate::unzip;
use crate::wake::Waker;
use crate::watch::Watch;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;

pub enum Msg {
    Folder { visit: u64, result: Result<Listing, String>, watch: Option<Watch> },
    Trash { visit: u64, items: Vec<Trashed> },
    Found { search: u64, batch: Listing },
    Searched { search: u64 },
    Weighed(PathBuf, Weight),
    /// Proportions des photos d'un dossier : (élément, largeur / hauteur).
    Ratios { visit: u64, ratios: Vec<(u32, f32)> },
    Drives(Vec<Drive>),
    Claude(Claude),
    Recent(Vec<Recent>),
    Backdrop(Option<Pixels>),
    Preview(Box<Preview>),
    Map { visit: u64, map: Map, finished: bool },
    Done { job: u64, outcome: Outcome },
    Programs(u64, Vec<Program>),
    /// Programmes qui tiennent des fichiers, pour la recherche de ce numéro.
    Locks(u64, crate::locks::Users),
    /// Windows a posé sa question : les dossiers s'ouvrent-ils ici, et était-ce le but ?
    Replaced { on: bool, wanted: bool },
    Failed(String),
    Note(String),
}

/// Contenu total d'un dossier.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Weight {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
}

#[derive(Clone, Debug)]
pub struct Recent {
    pub path: PathBuf,
    pub used: i64,
}

#[derive(Clone)]
pub struct Outbox {
    tx: Sender<Msg>,
    pub wake: Waker,
}

impl Outbox {
    pub fn new(wake: Waker) -> (Outbox, Receiver<Msg>) {
        let (tx, rx) = channel();
        (Outbox { tx, wake }, rx)
    }

    pub fn send(&self, msg: Msg) {
        if self.tx.send(msg).is_ok() {
            self.wake.wake();
        }
    }

    /// Lance un travail à part, avec les services de Windows prêts à l'emploi.
    pub fn run(&self, work: impl FnOnce(&Outbox) + Send + 'static) {
        let out = self.clone();
        std::thread::spawn(move || {
            start_com();
            work(&out);
        });
    }
}

/// Message lisible à partir d'une erreur de Windows.
pub fn explain(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "Ce dossier n'existe plus.".into(),
        PermissionDenied => "Windows refuse l'accès à ce dossier.".into(),
        _ => {
            let text = e.to_string();
            text.split(" (os error").next().unwrap_or(&text).to_owned()
        }
    }
}

pub fn load_folder(out: &Outbox, visit: u64, dir: PathBuf) {
    out.run(move |out| {
        // Surveiller avant de lire : aucun changement ne passe entre les deux.
        let watch = Watch::new(&dir, &out.wake);
        let result = Listing::read(&dir).map_err(|e| explain(&e));
        out.send(Msg::Folder { visit, result, watch });
    });
}

pub fn load_trash(out: &Outbox, visit: u64) {
    out.run(move |out| {
        let roots: Vec<PathBuf> = places::letters().iter().map(|l| PathBuf::from(format!("{l}:\\"))).collect();
        out.send(Msg::Trash { visit, items: trash::list(&roots) });
    });
}

/// Présente la corbeille comme un dossier : nom et emplacement d'origine, date de suppression.
pub fn trash_listing(items: &[Trashed]) -> Listing {
    let mut l = Listing::default();
    for t in items {
        let dir = t.origin.parent().unwrap_or(Path::new("")).to_path_buf();
        let at = l.dirs.iter().rposition(|d| *d == dir).unwrap_or_else(|| {
            l.dirs.push(dir);
            l.dirs.len() - 1
        });
        let name: Vec<u16> = t.origin.file_name().unwrap_or_default().to_string_lossy().encode_utf16().collect();
        let attrs = if t.is_dir { disk::DIRECTORY } else { 0 };
        l.push(&disk::Raw { name: &name, attrs, tag: 0, size: t.size, stored: t.size, modified: t.deleted, created: t.deleted }, at as u32);
        // Windows note aussi la taille des dossiers jetés.
        if let Some(i) = l.items.last_mut() {
            i.size = t.size;
        }
    }
    l.make_keys();
    l
}

// ---------------------------------------------------------------- recherche

pub struct Hunt {
    stop: Arc<AtomicBool>,
    /// Éléments examinés.
    pub seen: Arc<AtomicU64>,
}

impl Drop for Hunt {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

const MAX_FOUND: u64 = 30_000;
const MAX_TEXT: u64 = 4 << 20;

struct Batch {
    list: Listing,
    sent: Instant,
}

/// Cherche dans `roots` et leurs sous-dossiers ; les résultats arrivent par paquets.
/// `inside` : texte à trouver dans le contenu des fichiers texte.
pub fn search(out: &Outbox, id: u64, roots: Vec<PathBuf>, query: Query, inside: Option<String>, hidden: bool) -> Hunt {
    let hunt = Hunt { stop: Arc::default(), seen: Arc::default() };
    let (stop, seen) = (hunt.stop.clone(), hunt.seen.clone());
    out.run(move |out| {
        let threads = disk::threads();
        let batches: Vec<Mutex<Batch>> =
            (0..threads).map(|_| Mutex::new(Batch { list: Listing::default(), sent: Instant::now() })).collect();
        let found = AtomicU64::new(0);
        let needle: Option<Vec<char>> = inside.map(|t| t.chars().map(fold).collect());
        disk::pool(roots, threads, &stop, |thread, dir: PathBuf, buf, more| {
            let mut batch = batches[thread].lock().unwrap_or_else(|e| e.into_inner());
            let mut at = None;
            let mut read = 0;
            let _ = disk::read_dir(&dir, buf, &mut |e| {
                read += 1;
                let secret = e.attrs & (disk::HIDDEN | disk::SYSTEM) != 0;
                if secret && !hidden {
                    return true;
                }
                let folder = e.is_dir();
                // Ni boucles par les liens, ni téléchargement de dossiers en ligne.
                if folder && !e.is_link() && e.attrs & disk::REMOTE == 0 && e.name != wide_name("WinSxS") {
                    more.push(dir.join(disk::from_wide(e.name)));
                }
                let ext = kind::extension(e.name);
                let kind = if folder { Kind::Folder } else { kind::of_extension(ext) };
                if !query.fits(kind, if folder { 0 } else { e.size }, e.modified) {
                    return true;
                }
                let hit = match &needle {
                    None => query.names(e.name),
                    Some(n) => {
                        !folder && kind::is_text(ext) && e.size <= MAX_TEXT && e.attrs & disk::REMOTE == 0
                            && file_contains(&dir.join(disk::from_wide(e.name)), n)
                    }
                };
                if hit {
                    let at = *at.get_or_insert_with(|| {
                        batch.list.dirs.push(dir.clone());
                        batch.list.dirs.len() as u32 - 1
                    });
                    batch.list.push(e, at);
                    if found.fetch_add(1, Ordering::Relaxed) > MAX_FOUND {
                        stop.store(true, Ordering::Relaxed);
                    }
                }
                !stop.load(Ordering::Relaxed)
            });
            seen.fetch_add(read, Ordering::Relaxed);
            if !batch.list.is_empty() && (batch.list.len() > 400 || batch.sent.elapsed() > Duration::from_millis(90)) {
                batch.sent = Instant::now();
                out.send(Msg::Found { search: id, batch: std::mem::take(&mut batch.list) });
            }
        });
        for b in batches {
            let list = b.into_inner().unwrap_or_else(|e| e.into_inner()).list;
            if !list.is_empty() {
                out.send(Msg::Found { search: id, batch: list });
            }
        }
        out.send(Msg::Searched { search: id });
    });
    hunt
}

fn wide_name(name: &str) -> Vec<u16> {
    name.encode_utf16().collect()
}

fn file_contains(path: &Path, needle: &[char]) -> bool {
    let Ok(data) = std::fs::read(path) else { return false };
    let text = String::from_utf8_lossy(&data);
    if needle.iter().all(char::is_ascii) {
        // Cas courant : comparer les octets évite de convertir tout le fichier.
        let first = needle[0] as u8;
        let n: Vec<u8> = needle.iter().map(|&c| c as u8).collect();
        let bytes = text.as_bytes();
        if bytes.len() < n.len() {
            return false;
        }
        let same = |w: &[u8]| w.iter().zip(&n).all(|(a, b)| a.to_ascii_lowercase() == *b);
        if (0..=bytes.len() - n.len()).any(|i| bytes[i].to_ascii_lowercase() == first && same(&bytes[i..i + n.len()])) {
            return true;
        }
        if bytes.is_ascii() {
            return false;
        }
    }
    let folded: Vec<char> = text.chars().map(fold).collect();
    folded.windows(needle.len()).any(|w| w == needle)
}

// ---------------------------------------------------------------- taille des dossiers

#[derive(Default)]
struct Wanted {
    dirs: Vec<PathBuf>,
    /// Dossier en cours, à abandonner si on change d'endroit.
    current: Option<PathBuf>,
    stop: Arc<AtomicBool>,
}

/// Calcule la taille des dossiers visibles, un à la fois, les derniers demandés d'abord.
pub struct Scale {
    wanted: Arc<(Mutex<Wanted>, Condvar)>,
}

impl Scale {
    pub fn new(out: &Outbox) -> Scale {
        let wanted: Arc<(Mutex<Wanted>, Condvar)> = Arc::default();
        let shared = wanted.clone();
        out.run(move |out| {
            loop {
                let (dir, stop) = {
                    let mut w = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        w.current = w.dirs.pop();
                        if let Some(dir) = w.current.clone() {
                            w.stop = Arc::default();
                            break (dir, w.stop.clone());
                        }
                        w = shared.1.wait(w).unwrap_or_else(|e| e.into_inner());
                    }
                };
                let weight = weigh(&dir, &stop);
                if !stop.load(Ordering::Relaxed) {
                    out.send(Msg::Weighed(dir, weight));
                }
            }
        });
        Scale { wanted }
    }

    /// Remplace les demandes en attente par celles-ci (la première sera traitée d'abord).
    pub fn ask(&self, mut dirs: Vec<PathBuf>) {
        let mut w = self.wanted.0.lock().unwrap_or_else(|e| e.into_inner());
        match dirs.iter().position(|d| Some(d) == w.current.as_ref()) {
            Some(i) => {
                dirs.remove(i);
            }
            None => w.stop.store(true, Ordering::Relaxed),
        }
        dirs.reverse();
        w.dirs = dirs;
        self.wanted.1.notify_one();
    }
}

pub fn weigh(dir: &Path, stop: &AtomicBool) -> Weight {
    let (bytes, files, dirs) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    disk::pool(vec![dir.to_path_buf()], (disk::threads() / 2).max(2), stop, |_, dir, buf, more| {
        let (mut b, mut f, mut d) = (0, 0, 0);
        let _ = disk::read_dir(&dir, buf, &mut |e| {
            if !e.is_dir() {
                b += e.weight();
                f += 1;
            } else if !e.is_link() && e.attrs & disk::REMOTE == 0 {
                d += 1;
                more.push(dir.join(disk::from_wide(e.name)));
            }
            !stop.load(Ordering::Relaxed)
        });
        bytes.fetch_add(b, Ordering::Relaxed);
        files.fetch_add(f, Ordering::Relaxed);
        dirs.fetch_add(d, Ordering::Relaxed);
    });
    Weight { bytes: bytes.into_inner(), files: files.into_inner(), dirs: dirs.into_inner() }
}

// ---------------------------------------------------------------- divers

/// Lit les dimensions des images pour la galerie, sans les décoder.
pub fn load_ratios(out: &Outbox, visit: u64, files: Vec<(u32, PathBuf)>) {
    out.run(move |out| {
        let next = AtomicU64::new(0);
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    start_com();
                    let mut ratios = Vec::new();
                    let mut sent = Instant::now();
                    while let Some((i, path)) = files.get(next.fetch_add(1, Ordering::Relaxed) as usize) {
                        if let Some((w, h)) = images::dimensions(path).filter(|d| d.0 > 0 && d.1 > 0) {
                            ratios.push((*i, w as f32 / h as f32));
                        }
                        if sent.elapsed() > Duration::from_millis(120) {
                            sent = Instant::now();
                            out.send(Msg::Ratios { visit, ratios: std::mem::take(&mut ratios) });
                        }
                    }
                    out.send(Msg::Ratios { visit, ratios });
                });
            }
        });
    });
}

/// Derniers fichiers ouverts d'après Windows. Rien de ce que contiennent les coffres.
pub fn load_recent(out: &Outbox, vaults: Vec<PathBuf>) {
    out.run(move |out| {
        let dir = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(r"Microsoft\Windows\Recent");
        let mut links = Vec::new();
        let _ = disk::read_dir(&dir, &mut Buffer::default(), &mut |e| {
            if kind::extension(e.name) == kind::pack("lnk") {
                links.push((e.modified, dir.join(disk::from_wide(e.name))));
            }
            true
        });
        links.sort_unstable_by_key(|l| std::cmp::Reverse(l.0));
        let mut known = HashSet::new();
        let mut recent = Vec::new();
        for (used, link) in links.into_iter().take(80) {
            let Some(path) = crate::shell::link_target(&link) else { continue };
            let private = vaults.iter().any(|v| ops::into_itself(std::slice::from_ref(v), &path));
            if private || !known.insert(path.to_string_lossy().to_lowercase()) || !path.is_file() {
                continue;
            }
            recent.push(Recent { path, used });
            if recent.len() == 24 {
                break;
            }
        }
        out.send(Msg::Recent(recent));
    });
}

pub fn load_places(out: &Outbox) {
    out.run(|out| {
        let all = places::drives(|some| out.send(Msg::Drives(some)));
        out.send(Msg::Drives(all));
    });
}

pub fn load_claude(out: &Outbox, home: PathBuf) {
    out.run(move |out| out.send(Msg::Claude(crate::claude::scan(&home))));
}

pub fn load_programs(out: &Outbox, ext: u64) {
    out.run(move |out| out.send(Msg::Programs(ext, crate::shell::programs(ext))));
}

pub enum Work {
    Do(Job),
    /// Même travail, en laissant Windows poser ses questions.
    Insist(Job),
    Undo(Undo),
}

pub fn run_job(out: &Outbox, id: u64, work: Work, owner: HWND, progress: Arc<Progress>) {
    let owner = owner.0 as isize;
    out.run(move |out| {
        let owner = HWND(owner as *mut _);
        let outcome = match &work {
            Work::Do(job) => ops::attempt(job, owner, &progress),
            Work::Insist(job) => ops::run(job, owner, &progress),
            Work::Undo(undo) => ops::undo(undo, owner, &progress),
        };
        out.send(Msg::Done { job: id, outcome });
    });
}

/// Compresse avec l'outil fourni par Windows.
pub fn compress(out: &Outbox, id: u64, paths: Vec<PathBuf>, target: PathBuf, progress: Arc<Progress>) {
    out.run(move |out| {
        let mut outcome = Outcome::default();
        if let Some(Err(e)) = target.parent().map(may_create) {
            outcome.error = Some(e);
            return out.send(Msg::Done { job: id, outcome });
        }
        let dir = paths[0].parent().unwrap_or(Path::new("")).to_path_buf();
        let mut c = tar();
        c.current_dir(&dir).arg("-a").arg("-c").arg("-f").arg(&target).arg("--");
        c.args(paths.iter().filter_map(|p| p.file_name()));
        match finish(c, &progress) {
            Ok(()) => {
                outcome.done = paths.len();
                outcome.undo = Some(Undo::Created(vec![target.clone()]));
                outcome.fresh = vec![target];
            }
            Err(e) => {
                let _ = std::fs::remove_file(&target);
                outcome.cancelled = progress.is_cancelled();
                outcome.error = (!outcome.cancelled).then_some(e);
            }
        }
        out.send(Msg::Done { job: id, outcome });
    });
}

/// Extrait chaque archive dans un dossier à son nom.
pub fn extract(out: &Outbox, id: u64, archives: Vec<PathBuf>, progress: Arc<Progress>) {
    out.run(move |out| {
        let mut outcome = Outcome::default();
        for a in archives {
            if let Some(Err(e)) = a.parent().map(may_create) {
                outcome.error = Some(e);
                continue;
            }
            let stem = a.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let stem = stem.strip_suffix(".tar").unwrap_or(&stem);
            if a.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
                match unzip::extract(&a, stem, &progress) {
                    Ok((dir, problem)) => {
                        outcome.done += 1;
                        outcome.fresh.push(dir);
                        outcome.error = problem.or(outcome.error);
                        continue;
                    }
                    Err(unzip::Failure::Message(e)) => {
                        outcome.error = Some(e);
                        continue;
                    }
                    Err(unzip::Failure::Unusual) => {}
                }
            }
            let dir = trash::free_name(a.parent().unwrap_or(Path::new("")), stem, true);
            let made = std::fs::create_dir_all(&dir).map_err(|e| explain(&e));
            let done = made.and_then(|()| {
                let mut c = tar();
                c.arg("-x").arg("-f").arg(&a).arg("-C").arg(&dir);
                finish(c, &progress)
            });
            match done {
                Ok(()) => {
                    outcome.done += 1;
                    outcome.fresh.push(dir);
                }
                Err(e) => {
                    // Vide seulement : ne rien perdre de ce qui a pu être extrait.
                    let _ = std::fs::remove_dir(&dir);
                    outcome.error = Some(e);
                }
            }
            if progress.is_cancelled() {
                outcome.cancelled = true;
                outcome.error = None;
                break;
            }
        }
        if !outcome.fresh.is_empty() {
            outcome.undo = Some(Undo::Created(outcome.fresh.clone()));
        }
        out.send(Msg::Done { job: id, outcome });
    });
}

fn tar() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut c = std::process::Command::new(Path::new(&root).join(r"System32\tar.exe"));
    c.creation_flags(0x0800_0000);
    c
}

/// Attend la fin de l'outil, ou l'arrête si l'opération est annulée.
fn finish(mut c: std::process::Command, progress: &Progress) -> Result<(), String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| explain(&e))?;
    let mut errors = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = errors.as_mut().map(|e| e.read_to_end(&mut text));
        text
    });
    let status = loop {
        if progress.is_cancelled() {
            let _ = child.kill();
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(e) => return Err(explain(&e)),
        }
    };
    let text = reader.join().unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&text);
    Err(text.lines().next().unwrap_or("archive illisible").trim_start_matches("tar.exe: ").to_owned())
}

pub const ARCHIVES: [&str; 8] = ["zip", "7z", "rar", "tar", "gz", "tgz", "xz", "bz2"];

pub fn is_archive(it: &Item) -> bool {
    !it.is_dir() && ARCHIVES.iter().any(|a| kind::pack(a) == it.ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("explo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/Été.txt"), "Bonjour le Monde").unwrap();
        std::fs::write(d.join("a/b/été 2.txt"), "rien").unwrap();
        std::fs::write(d.join("a/b/autre.bin"), vec![0; 5000]).unwrap();
        d
    }

    fn collect(rx: &Receiver<Msg>) -> Vec<String> {
        let mut names = Vec::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Msg::Found { batch, .. } => names.extend((0..batch.len()).map(|i| batch.name_string(i))),
                Msg::Searched { .. } => break,
                _ => {}
            }
        }
        names.sort();
        names
    }

    #[test]
    fn finds_names_and_contents() {
        let d = sandbox("cherche");
        let (out, rx) = Outbox::new(Waker::default());
        let _h = search(&out, 1, vec![d.clone()], Query::parse("ete"), None, false);
        assert_eq!(collect(&rx), ["Été.txt", "été 2.txt"]);
        let _h = search(&out, 2, vec![d.clone()], Query::default(), Some("le monde".into()), false);
        assert_eq!(collect(&rx), ["Été.txt"]);
        let w = weigh(&d, &AtomicBool::new(false));
        assert_eq!((w.files, w.dirs, w.bytes), (3, 2, 5020));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn zip_there_and_back() {
        let d = sandbox("zip");
        let (out, rx) = Outbox::new(Waker::default());
        let target = d.join("x é.zip");
        compress(&out, 1, vec![d.join("a")], target.clone(), Progress::new(""));
        let Msg::Done { outcome, .. } = rx.recv_timeout(Duration::from_secs(20)).unwrap() else { panic!() };
        assert_eq!((outcome.error, outcome.done), (None, 1));
        extract(&out, 2, vec![target], Progress::new(""));
        let Msg::Done { outcome, .. } = rx.recv_timeout(Duration::from_secs(20)).unwrap() else { panic!() };
        assert_eq!(outcome.error, None);
        assert_eq!(std::fs::read(outcome.fresh[0].join("a/b/autre.bin")).unwrap().len(), 5000);
        assert!(outcome.fresh[0].join("a/Été.txt").is_file(), "accents perdus dans l'archive");
        std::fs::remove_dir_all(d).unwrap();
    }
}
