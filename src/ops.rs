//! Copier, déplacer, supprimer, renommer. Le moteur rapide (`transfer`) fait l'essentiel ;
//! celui de Windows prend le relais pour ce qui résiste (fichier occupé, droits
//! administrateur) et pour la corbeille. De quoi annuler est noté à chaque fois.

use crate::images::start_com;
use crate::integration::may_create;
use crate::locks;
use crate::transfer::{self, Rules};
use crate::trash;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::PropertiesSystem::{PDOPS_CANCELLED, PDOPS_PAUSED, PDOPS_RUNNING, PDOPSTATUS};
use windows::Win32::UI::Shell::*;
use windows::core::{HRESULT, PCWSTR, Ref, Result, implement};

/// Que faire si un nom est déjà pris à l'arrivée.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clash {
    /// Remplacer les fichiers et fusionner les dossiers.
    Replace,
    /// Garder les deux, le nouveau sous un autre nom.
    KeepBoth,
}

#[derive(Clone, Debug)]
pub enum Job {
    Copy { sources: Vec<PathBuf>, dest: PathBuf, clash: Clash },
    Move { sources: Vec<PathBuf>, dest: PathBuf, clash: Clash },
    /// Déplacements et renommages un par un, vers un chemin précis.
    Exact(Vec<(PathBuf, PathBuf)>),
    /// Ce qu'un transfert n'a pas pu finir, et les dossiers à retirer une fois vides.
    Rest { pairs: Vec<(PathBuf, PathBuf)>, rules: Rules, emptied: Vec<PathBuf> },
    Recycle(Vec<PathBuf>),
    Erase(Vec<PathBuf>),
}

impl Job {
    pub fn title(&self) -> &'static str {
        match self {
            Job::Copy { .. } => "Copie",
            Job::Move { .. } => "Déplacement",
            Job::Rest { rules, .. } => if rules.moving { "Déplacement" } else { "Copie" },
            Job::Exact(_) => "Renommage",
            Job::Recycle(_) => "Mise à la corbeille",
            Job::Erase(_) => "Suppression",
        }
    }
}

/// De quoi revenir en arrière.
#[derive(Clone, Debug, PartialEq)]
pub enum Undo {
    /// (avant, après)
    Moved(Vec<(PathBuf, PathBuf)>),
    Created(Vec<PathBuf>),
    Recycled(Vec<PathBuf>),
}

const RUN: u8 = 0;
const PAUSE: u8 = 1;
const CANCEL: u8 = 2;

/// Avancement partagé avec l'interface.
pub struct Progress {
    pub title: &'static str,
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub items: AtomicU64,
    pub items_total: AtomicU64,
    pub current: Mutex<String>,
    pub started: Instant,
    state: AtomicU8,
}

impl Progress {
    pub fn new(title: &'static str) -> Arc<Self> {
        Arc::new(Progress {
            title,
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            items: AtomicU64::new(0),
            items_total: AtomicU64::new(0),
            current: Mutex::default(),
            started: Instant::now(),
            state: AtomicU8::new(RUN),
        })
    }

    pub fn cancel(&self) {
        self.state.store(CANCEL, Ordering::Relaxed);
    }

    pub fn toggle_pause(&self) {
        let next = if self.is_paused() { RUN } else { PAUSE };
        let _ = self.state.try_update(Ordering::Relaxed, Ordering::Relaxed, |s| (s != CANCEL).then_some(next));
    }

    pub fn is_paused(&self) -> bool {
        self.state.load(Ordering::Relaxed) == PAUSE
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.load(Ordering::Relaxed) == CANCEL
    }

    /// Attend pendant une pause. `false` si tout est annulé.
    pub fn breathe(&self) -> bool {
        while self.is_paused() {
            std::thread::sleep(Duration::from_millis(40));
        }
        !self.is_cancelled()
    }

    pub fn ratio(&self) -> f32 {
        let part = |d: &AtomicU64, t: &AtomicU64| {
            let t = t.load(Ordering::Relaxed);
            (t > 0).then(|| (d.load(Ordering::Relaxed) as f64 / t as f64).clamp(0.0, 1.0) as f32)
        };
        part(&self.done, &self.total).or_else(|| part(&self.items, &self.items_total)).unwrap_or(0.0)
    }

    pub fn set_current(&self, name: String) {
        *self.current.lock().unwrap_or_else(|e| e.into_inner()) = name;
    }

    pub fn current(&self) -> String {
        self.current.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[implement(IOperationsProgressDialog)]
struct Dialog(Arc<Progress>);

impl IOperationsProgressDialog_Impl for Dialog_Impl {
    fn StartProgressDialog(&self, _: HWND, _: u32) -> Result<()> {
        Ok(())
    }
    fn StopProgressDialog(&self) -> Result<()> {
        Ok(())
    }
    fn SetOperation(&self, _: SPACTION) -> Result<()> {
        Ok(())
    }
    fn SetMode(&self, _: u32) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u64, _: u64, size: u64, total: u64, items: u64, count: u64) -> Result<()> {
        let p = &self.0;
        p.done.store(size, Ordering::Relaxed);
        p.total.store(total, Ordering::Relaxed);
        p.items.store(items, Ordering::Relaxed);
        p.items_total.store(count, Ordering::Relaxed);
        Ok(())
    }
    fn UpdateLocations(&self, _: Ref<IShellItem>, _: Ref<IShellItem>, item: Ref<IShellItem>) -> Result<()> {
        if let Some(name) = item.as_ref().and_then(|i| display(i, SIGDN_NORMALDISPLAY)) {
            self.0.set_current(name);
        }
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
    fn GetMilliseconds(&self, elapsed: *mut u64, remaining: *mut u64) -> Result<()> {
        unsafe {
            if !elapsed.is_null() {
                *elapsed = self.0.started.elapsed().as_millis() as u64;
            }
            if !remaining.is_null() {
                *remaining = 0;
            }
        }
        Ok(())
    }
    fn GetOperationStatus(&self) -> Result<PDOPSTATUS> {
        Ok(match self.0.state.load(Ordering::Relaxed) {
            PAUSE => PDOPS_PAUSED,
            CANCEL => PDOPS_CANCELLED,
            _ => PDOPS_RUNNING,
        })
    }
}

/// Note ce qui est parti à la corbeille et ce qui a échoué.
#[derive(Default)]
struct Log {
    recycled: Vec<PathBuf>,
    failed: Vec<(String, HRESULT)>,
}

#[implement(IFileOperationProgressSink)]
struct Sink(Arc<Mutex<Log>>);

impl Sink {
    fn note(&self, item: Ref<IShellItem>, hr: HRESULT, ok: impl FnOnce(&mut Log)) {
        let mut log = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if hr.is_ok() {
            ok(&mut log);
        } else {
            let name = item.as_ref().and_then(|i| display(i, SIGDN_NORMALDISPLAY)).unwrap_or_default();
            log.failed.push((name, hr));
        }
    }
}

fn path_of(item: &Ref<IShellItem>) -> Option<PathBuf> {
    item.as_ref().and_then(|i| display(i, SIGDN_FILESYSPATH)).map(PathBuf::from)
}

fn display(item: &IShellItem, kind: SIGDN) -> Option<String> {
    unsafe {
        let p = item.GetDisplayName(kind).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

type Item<'a> = Ref<'a, IShellItem>;

impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, item: Item, _: &PCWSTR, hr: HRESULT, _: Item) -> Result<()> {
        self.note(item, hr, |_| {});
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(&self, _: u32, item: Item, _: Item, _: &PCWSTR, hr: HRESULT, _: Item) -> Result<()> {
        self.note(item, hr, |_| {});
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(&self, _: u32, item: Item, _: Item, _: &PCWSTR, hr: HRESULT, _: Item) -> Result<()> {
        self.note(item, hr, |_| {});
        Ok(())
    }
    fn PreDeleteItem(&self, _: u32, _: Item) -> Result<()> {
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, item: Item, hr: HRESULT, new: Item) -> Result<()> {
        // Sans destination, l'élément est parti pour de bon : rien à annuler.
        let gone = path_of(&item).filter(|_| new.is_some());
        self.note(item, hr, |l| l.recycled.extend(gone));
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(&self, _: u32, _: Item, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Item) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

/// Chemin tel que le shell l'attend : barres inverses, sans préfixe long.
pub fn shell_name(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().map(|c| if c == b'/' as u16 { b'\\' as u16 } else { c }).chain([0]).collect()
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub done: usize,
    pub undo: Option<Undo>,
    pub error: Option<String>,
    pub cancelled: bool,
    /// Éléments apparus, à sélectionner à l'arrivée.
    pub fresh: Vec<PathBuf>,
    /// Des fichiers sont tenus par un autre programme : lesquels, et quoi refaire ensuite.
    pub blocked: Option<(Vec<PathBuf>, Job)>,
}

pub fn shell_item(path: &Path) -> Result<IShellItem> {
    let wide = shell_name(path);
    unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }
}

/// Exécute l'opération jusqu'au bout. À lancer sur un fil à part.
/// Sans fenêtre (`owner` vide), Windows ne pose aucune question.
pub fn run(job: &Job, owner: HWND, progress: &Arc<Progress>) -> Outcome {
    execute(job, owner, progress, false)
}

/// Comme `run`, mais s'arrête devant un fichier pris par un autre programme, pour dire lequel.
pub fn attempt(job: &Job, owner: HWND, progress: &Arc<Progress>) -> Outcome {
    execute(job, owner, progress, true)
}

fn execute(job: &Job, owner: HWND, progress: &Arc<Progress>, tell: bool) -> Outcome {
    start_com();
    let blocked = |paths: Vec<PathBuf>| Outcome { blocked: Some((paths, job.clone())), ..Default::default() };
    match job {
        Job::Copy { sources, dest, clash } => {
            let replace = *clash == Clash::Replace;
            deliver(&targets(sources, dest, *clash), Rules { moving: false, merge: replace, replace }, owner, progress, tell)
        }
        Job::Move { sources, .. } if sources.iter().any(|s| s.file_name().is_none()) => {
            Outcome { error: Some("un disque entier ne se déplace pas".into()), ..Default::default() }
        }
        Job::Move { sources, dest, clash } => {
            let replace = *clash == Clash::Replace;
            deliver(&targets(sources, dest, *clash), Rules { moving: true, merge: replace, replace }, owner, progress, tell)
        }
        Job::Exact(pairs) => deliver(pairs, Rules { moving: true, ..Default::default() }, owner, progress, tell),
        Job::Rest { pairs, rules, emptied } => {
            let out = deliver(pairs, *rules, owner, progress, tell);
            transfer::sweep(emptied.clone());
            out
        }
        // Un gros dossier n'attend pas la fin de cette vérification : Windows prend le relais.
        Job::Recycle(paths) if tell && locks::stuck(paths, Duration::from_millis(400)) => blocked(paths.clone()),
        Job::Recycle(paths) => {
            let (log, mut out) = windows(owner, progress, Plan::Delete(paths, true));
            out.done = log.recycled.len();
            out.undo = (!log.recycled.is_empty()).then_some(Undo::Recycled(log.recycled));
            out
        }
        Job::Erase(paths) => {
            let kept = transfer::erase(paths, progress);
            let mut out = Outcome { cancelled: progress.is_cancelled(), ..Default::default() };
            if tell && !kept.is_empty() && !out.cancelled && locks::stuck(&kept, LOOK) {
                return blocked(kept);
            }
            if !kept.is_empty() && !out.cancelled {
                out = windows(owner, progress, Plan::Delete(&kept, false)).1;
            }
            out.done = paths.iter().filter(|p| p.symlink_metadata().is_err()).count();
            out
        }
    }
}

/// Chemin d'arrivée de chaque élément. Deux éléments ne visent jamais le même nom.
fn targets(sources: &[PathBuf], dest: &Path, clash: Clash) -> Vec<(PathBuf, PathBuf)> {
    let mut given = HashSet::new();
    let key = |p: &Path| p.to_string_lossy().to_lowercase();
    sources
        .iter()
        .map(|s| {
            // Un disque entier arrive dans un dossier à son nom.
            let drive = || format!("Disque {}", s.to_string_lossy().trim_end_matches([':', '\\'])).into();
            let name = s.file_name().map_or_else(drive, ToOwned::to_owned);
            let here = s.parent().is_some_and(|p| transfer::same(p, dest));
            let taken = |p: &Path| given.contains(&key(p)) || p.symlink_metadata().is_ok();
            let mut to = dest.join(&name);
            if here || given.contains(&key(&to)) || (clash == Clash::KeepBoth && taken(&to)) {
                let name = name.to_string_lossy();
                let (stem, ext) = match name.rfind('.') {
                    Some(i) if i > 0 && !s.is_dir() => name.split_at(i),
                    _ => (&*name, ""),
                };
                let copy = if here { " - Copie" } else { "" };
                to = (1..)
                    .filter(|n| here || *n > 1)
                    .map(|n| dest.join(if n == 1 { format!("{stem}{copy}{ext}") } else { format!("{stem}{copy} ({n}){ext}") }))
                    .find(|p| !taken(p))
                    .expect("un nom libre existe toujours");
            }
            given.insert(key(&to));
            (s.clone(), to)
        })
        .collect()
}

/// Transfère, laisse à Windows ce qui résiste, puis note de quoi revenir en arrière.
fn deliver(pairs: &[(PathBuf, PathBuf)], rules: Rules, owner: HWND, progress: &Arc<Progress>, tell: bool) -> Outcome {
    if let Some(e) = pairs.iter().filter_map(|(_, to)| to.parent()).find_map(|dir| may_create(dir).err()) {
        return Outcome { error: Some(e), ..Default::default() };
    }
    // Rien d'ancien n'attend à l'arrivée : l'opération pourra être annulée proprement.
    let clean = pairs.iter().all(|(from, to)| transfer::same(from, to) || to.symlink_metadata().is_err());
    let report = transfer::deliver(pairs, rules, progress);
    let mut out = Outcome { error: report.error, cancelled: progress.is_cancelled(), ..Default::default() };
    if tell && !report.left.is_empty() && out.error.is_none() && !out.cancelled {
        out.blocked = held(&report.left, rules).map(|paths| (paths, Job::Rest { pairs: report.left.clone(), rules, emptied: report.emptied.clone() }));
    }
    if !report.left.is_empty() && out.error.is_none() && !out.cancelled && out.blocked.is_none() {
        out = windows(owner, progress, Plan::Deliver(&report.left, rules)).1;
    }
    transfer::sweep(report.emptied);
    let arrived: Vec<_> = pairs.iter().filter(|(_, to)| to.symlink_metadata().is_ok()).cloned().collect();
    out.done = arrived.len();
    out.fresh = arrived.iter().map(|p| p.1.clone()).collect();
    out.undo = match rules.moving {
        _ if !clean || arrived.is_empty() => None,
        true => Some(Undo::Moved(arrived)),
        false => Some(Undo::Created(out.fresh.clone())),
    };
    out
}

/// Temps laissé à la recherche d'un programme gênant, une fois l'opération refusée.
const LOOK: Duration = Duration::from_millis(1500);

/// Parmi ce qui a résisté, ce que d'autres programmes utilisent.
fn held(left: &[(PathBuf, PathBuf)], rules: Rules) -> Option<Vec<PathBuf>> {
    let paths: Vec<PathBuf> = left.iter().flat_map(|(from, to)| [Some(from), Some(to).filter(|t| t.is_file())]).flatten().cloned().collect();
    // Un dossier ne se déplace pas tant que quelque chose dedans est ouvert, même sans gêne.
    let dir = rules.moving && left.iter().any(|(from, _)| from.is_dir());
    let found = locks::scan(&paths, LOOK, &AtomicBool::new(false));
    found.holders.iter().any(|h| h.firm || dir).then_some(paths)
}

/// Travail confié au moteur de Windows.
enum Plan<'a> {
    Deliver(&'a [(PathBuf, PathBuf)], Rules),
    /// `true` : à la corbeille.
    Delete(&'a [PathBuf], bool),
}

fn windows(owner: HWND, progress: &Arc<Progress>, plan: Plan) -> (Log, Outcome) {
    let log = Arc::new(Mutex::new(Log::default()));
    let result = unsafe { perform(plan, owner, progress, &log) };
    let log = std::mem::take(&mut *log.lock().unwrap_or_else(|e| e.into_inner()));
    let cancelled = progress.is_cancelled() || matches!(result, Ok(true));
    let error = match (result, log.failed.first()) {
        _ if cancelled => None,
        (Err(e), _) => Some(e.message()),
        (_, Some((name, hr))) => Some(format!("{name} : {}", hr.message())),
        _ => None,
    };
    (log, Outcome { cancelled, error, ..Default::default() })
}

unsafe fn perform(plan: Plan, owner: HWND, progress: &Arc<Progress>, log: &Arc<Mutex<Log>>) -> Result<bool> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        let mut flags = FOF_NOCONFIRMMKDIR | FOFX_SHOWELEVATIONPROMPT;
        flags |= match plan {
            Plan::Deliver(_, r) if r.replace => FOF_NOCONFIRMATION,
            // Un nom pris entre-temps : Windows demande quoi faire.
            Plan::Deliver(..) => FILEOPERATION_FLAGS(0),
            // La corbeille n'existe pas partout : Windows prévient avant d'effacer pour de bon.
            Plan::Delete(_, true) => FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING,
            Plan::Delete(_, false) => FOF_NOCONFIRMATION,
        };
        if owner.is_invalid() {
            flags |= FOF_NO_UI;
        } else {
            op.SetOwnerWindow(owner)?;
        }
        op.SetOperationFlags(flags)?;
        let dialog: IOperationsProgressDialog = Dialog(progress.clone()).into();
        op.SetProgressDialog(&dialog)?;
        let sink: IFileOperationProgressSink = Sink(log.clone()).into();
        op.Advise(&sink)?;
        match plan {
            Plan::Deliver(pairs, rules) => {
                for (from, to) in pairs {
                    let name = shell_name(Path::new(to.file_name().unwrap_or_default()));
                    let name = PCWSTR(name.as_ptr());
                    let item = shell_item(from)?;
                    if rules.moving && from.parent() == to.parent() {
                        op.RenameItem(&item, name, None)?;
                        continue;
                    }
                    let dest = shell_item(to.parent().unwrap_or(Path::new("")))?;
                    if rules.moving {
                        op.MoveItem(&item, &dest, name, None)?;
                    } else {
                        op.CopyItem(&item, &dest, name, None)?;
                    }
                }
            }
            Plan::Delete(paths, _) => {
                for p in paths {
                    op.DeleteItem(&shell_item(p)?, None)?;
                }
            }
        }
        op.PerformOperations()?;
        Ok(op.GetAnyOperationsAborted()?.as_bool())
    }
}

/// Annule une opération terminée.
pub fn undo(u: &Undo, owner: HWND, progress: &Arc<Progress>) -> Outcome {
    match u {
        Undo::Moved(pairs) => {
            start_com();
            let back: Vec<_> = pairs.iter().rev().map(|(before, after)| (after.clone(), before.clone())).collect();
            // Un déplacement interrompu a pu laisser une partie au départ : on y reverse le reste.
            deliver(&back, Rules { moving: true, merge: true, replace: false }, owner, progress, false)
        }
        Undo::Created(paths) => run(&Job::Recycle(paths.clone()), owner, progress),
        Undo::Recycled(origins) => {
            let mut roots: Vec<PathBuf> = origins.iter().filter_map(|p| p.ancestors().last()).map(Into::into).collect();
            roots.sort();
            roots.dedup();
            let mut out = Outcome::default();
            for item in trash::find(&roots, origins) {
                match trash::restore(&item) {
                    Ok(path) => {
                        out.done += 1;
                        out.fresh.push(path);
                    }
                    Err(e) => out.error = Some(e.to_string()),
                }
            }
            if out.done == 0 && out.error.is_none() {
                out.error = Some("introuvable dans la corbeille".into());
            }
            out
        }
    }
}

/// Noms déjà présents à l'arrivée.
pub fn clashes(sources: &[PathBuf], dest: &Path) -> Vec<PathBuf> {
    sources
        .iter()
        .filter(|s| s.parent() != Some(dest))
        .filter(|s| s.file_name().is_some_and(|n| dest.join(n).symlink_metadata().is_ok()))
        .cloned()
        .collect()
}

/// Un dossier ne peut pas aller dans lui-même ni dans un de ses sous-dossiers.
pub fn into_itself(sources: &[PathBuf], dest: &Path) -> bool {
    let clean = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    let dest = clean(dest);
    sources.iter().any(|s| {
        let s = clean(s);
        dest == s || dest.starts_with(&(s + "\\"))
    })
}

/// Raison pour laquelle Windows refuserait ce nom.
pub fn bad_name(name: &str) -> Option<&'static str> {
    const RESERVED: [&str; 4] = ["con", "prn", "aux", "nul"];
    let stem = name.split('.').next().unwrap_or("").trim_end().to_lowercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    if name.trim().is_empty() {
        Some("Le nom est vide")
    } else if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) || name.chars().any(|c| c < ' ') {
        Some("Caractères interdits : \\ / : * ? \" < > |")
    } else if name.ends_with(['.', ' ']) {
        Some("Un nom ne peut pas finir par un point ou une espace")
    } else if RESERVED.contains(&stem.as_str()) || numbered("com") || numbered("lpt") {
        Some("Ce nom est réservé par Windows")
    } else if name.encode_utf16().count() > 255 {
        Some("Ce nom est trop long")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sandbox(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("explo-ops-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a/sous")).unwrap();
        fs::create_dir_all(dir.join("b")).unwrap();
        fs::write(dir.join("a/sous/f.txt"), "neuf").unwrap();
        fs::write(dir.join("a/été.txt"), "accent").unwrap();
        dir
    }

    fn go(job: Job) -> Outcome {
        run(&job, HWND::default(), &Progress::new(job.title()))
    }

    fn back(o: &Outcome) -> Outcome {
        undo(o.undo.as_ref().unwrap(), HWND::default(), &Progress::new("Annulation"))
    }

    #[test]
    fn copy_keep_both_then_undo() {
        let d = sandbox("copie");
        fs::write(d.join("b/f.txt"), "ancien").unwrap();
        let out = go(Job::Copy { sources: vec![d.join("a/sous/f.txt")], dest: d.join("b"), clash: Clash::KeepBoth });
        assert!(out.error.is_none() && out.done == 1, "{out:?}");
        assert_eq!(fs::read_to_string(d.join("b/f.txt")).unwrap(), "ancien");
        assert_eq!(fs::read_dir(d.join("b")).unwrap().count(), 2);
        assert_eq!(fs::read_to_string(&out.fresh[0]).unwrap(), "neuf");
        let u = back(&out);
        assert!(u.error.is_none(), "{u:?}");
        assert_eq!(fs::read_dir(d.join("b")).unwrap().count(), 1);
        assert!(!out.fresh[0].exists() && d.join("b/f.txt").exists());
        for t in trash::find(&[d.ancestors().last().unwrap().into()], &out.fresh) {
            trash::purge(&t).unwrap();
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn replace_merges_folders() {
        let d = sandbox("remplace");
        fs::create_dir_all(d.join("b/sous")).unwrap();
        fs::write(d.join("b/sous/f.txt"), "ancien").unwrap();
        fs::write(d.join("b/sous/garde.txt"), "x").unwrap();
        let sources = vec![d.join("a/sous")];
        assert_eq!(clashes(&sources, &d.join("b")).len(), 1);
        let out = go(Job::Copy { sources, dest: d.join("b"), clash: Clash::Replace });
        assert!(out.error.is_none() && out.undo.is_none(), "{out:?}");
        assert_eq!(fs::read_to_string(d.join("b/sous/f.txt")).unwrap(), "neuf");
        assert!(d.join("b/sous/garde.txt").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn move_rename_and_undo() {
        let d = sandbox("deplace");
        let out = go(Job::Move { sources: vec![d.join("a/sous")], dest: d.join("b"), clash: Clash::KeepBoth });
        assert!(out.error.is_none() && d.join("b/sous/f.txt").exists() && !d.join("a/sous").exists(), "{out:?}");
        assert!(back(&out).error.is_none() && d.join("a/sous/f.txt").exists());
        let out = go(Job::Exact(vec![(d.join("a/été.txt"), d.join("a/Hiver.txt"))]));
        assert!(out.error.is_none() && d.join("a/Hiver.txt").exists(), "{out:?}");
        assert!(back(&out).error.is_none() && d.join("a/été.txt").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn recycle_then_restore() {
        let d = sandbox("corbeille");
        let out = go(Job::Recycle(vec![d.join("a/été.txt"), d.join("a/sous")]));
        assert!(out.error.is_none() && out.done == 2 && !d.join("a/sous").exists(), "{out:?}");
        let u = back(&out);
        assert!(u.error.is_none() && u.done == 2, "{u:?}");
        assert_eq!(fs::read_to_string(d.join("a/sous/f.txt")).unwrap(), "neuf");
        assert_eq!(fs::read_to_string(d.join("a/été.txt")).unwrap(), "accent");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn guards() {
        assert!(into_itself(&["C:\\a".into()], Path::new("c:\\A\\b")) && into_itself(&["C:\\a".into()], Path::new("C:\\a")));
        assert!(!into_itself(&["C:\\a".into()], Path::new("C:\\ab")));
        for bad in ["", " ", "a/b", "a:b", "fin.", "CON", "com1.txt", "nul.txt"] {
            assert!(bad_name(bad).is_some(), "{bad}");
        }
        for good in ["a.txt", "été 2026", ".gitignore", "console.log", "com10"] {
            assert!(bad_name(good).is_none(), "{good}");
        }
    }
}
