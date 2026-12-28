//! Copie, déplacement et effacement rapides, plusieurs fichiers à la fois : le moteur de
//! Windows ne traite qu'une trentaine de petits fichiers par seconde.
//! Rien n'est forcé : ce qui résiste (fichier occupé, droits, lien, chiffrement) est rendu
//! à l'appelant, qui le confie à Windows et à ses questions.

use crate::disk::{self, wide, win32};
use crate::ops::Progress;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::PCWSTR;

/// À partir de cette taille, plusieurs copies en même temps se gêneraient.
const BIG: u64 = 32 << 20;

const DENIED: i32 = 5;
const OTHER_DISK: i32 = 17;
const FULL: [i32; 3] = [39, 112, 1295];
const EXISTS: [i32; 2] = [80, 183];

#[derive(Clone, Copy, Default, Debug)]
pub struct Rules {
    pub moving: bool,
    /// Verser un dossier dans celui qui porte déjà son nom.
    pub merge: bool,
    /// Écraser les fichiers du même nom.
    pub replace: bool,
}

#[derive(Default)]
pub struct Report {
    /// Ce qui n'a pas pu être fait : (départ, arrivée exacte).
    pub left: Vec<(PathBuf, PathBuf)>,
    /// Dossiers de départ d'un déplacement, à retirer une fois vides.
    pub emptied: Vec<PathBuf>,
    /// Inutile d'insister : le disque est plein.
    pub error: Option<String>,
}

enum Work {
    Dir(PathBuf, PathBuf),
    File(PathBuf, PathBuf, u64),
}

pub fn same(a: &Path, b: &Path) -> bool {
    a == b || a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Transfère chaque élément vers son chemin d'arrivée exact.
pub fn deliver(pairs: &[(PathBuf, PathBuf)], rules: Rules, progress: &Progress) -> Report {
    let mut report = Report::default();
    let mut todo = Vec::new();
    let mut heavier = !rules.moving;
    progress.items_total.store(pairs.len() as u64, Ordering::Relaxed);
    for (from, to) in pairs {
        if !progress.breathe() {
            return report;
        }
        let Ok(meta) = from.symlink_metadata() else {
            report.left.push((from.clone(), to.clone()));
            continue;
        };
        let (dir, link) = (meta.is_dir(), meta.file_type().is_symlink());
        if rules.moving {
            // Sur le même disque, déplacer un dossier entier est immédiat.
            match rename(from, to, rules.replace && !dir && !link) {
                Ok(()) => {
                    progress.items.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                Err(OTHER_DISK) if !link => heavier = true,
                Err(DENIED | 80 | 183) if dir && rules.merge && !same(from, to) && to.is_dir() => {}
                Err(_) => {
                    report.left.push((from.clone(), to.clone()));
                    continue;
                }
            }
        } else if link {
            report.left.push((from.clone(), to.clone()));
            continue;
        }
        todo.push(if dir { Work::Dir(from.clone(), to.clone()) } else { Work::File(from.clone(), to.clone(), meta.len()) });
    }
    if todo.is_empty() {
        return report;
    }

    let threads = threads(pairs.iter().flat_map(|p| [p.0.as_path(), p.1.as_path()]));
    let size = measure(&todo, threads, progress);
    let room = todo.first().and_then(|w| free_space(&w.to()));
    if heavier && room.is_some_and(|r| r < size) {
        // Windows explique quoi libérer, et connaît les cas où cela tient quand même.
        report.left.extend(todo.into_iter().map(Work::pair));
        return report;
    }

    let stop = AtomicBool::new(false);
    let shared = Mutex::new(report);
    let gates = [Mutex::new(()), Mutex::new(())];
    disk::pool(todo, threads, &stop, |id, work, buffer, more| {
        if !progress.breathe() {
            stop.store(true, Ordering::Relaxed);
            return;
        }
        let report = || shared.lock().unwrap_or_else(|e| e.into_inner());
        match work {
            Work::Dir(from, to) => match open_dir(&from, &to, rules, buffer) {
                Ok(Some((children, links))) => {
                    more.extend(children);
                    let mut r = report();
                    r.left.extend(links);
                    if rules.moving {
                        r.emptied.push(from);
                    }
                }
                Ok(None) => {}
                Err(_) => report().left.push((from, to)),
            },
            Work::File(from, to, size) => {
                progress.set_current(from.file_name().unwrap_or_default().to_string_lossy().into_owned());
                let _alone = (size >= BIG).then(|| gates[id % 2].lock().unwrap_or_else(|e| e.into_inner()));
                match carry(&from, &to, size, rules, progress) {
                    Ok(()) => {
                        progress.items.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) if progress.is_cancelled() => {}
                    Err(code) if FULL.contains(&code) && free_space(&to).is_some_and(|f| f < size) => {
                        report().error = Some("plus assez de place sur le disque".into());
                        stop.store(true, Ordering::Relaxed);
                    }
                    Err(_) => report().left.push((from, to)),
                }
            }
        }
    });
    shared.into_inner().unwrap_or_else(|e| e.into_inner())
}

impl Work {
    fn pair(self) -> (PathBuf, PathBuf) {
        match self {
            Work::Dir(a, b) | Work::File(a, b, _) => (a, b),
        }
    }

    fn to(&self) -> PathBuf {
        match self {
            Work::Dir(_, b) | Work::File(_, b, _) => b.clone(),
        }
    }
}

type Pairs = Vec<(PathBuf, PathBuf)>;

/// Crée le dossier d'arrivée et liste ce qu'il recevra : (à transférer, liens laissés à Windows).
/// `None` : le dossier est parti en entier.
fn open_dir(from: &Path, to: &Path, rules: Rules, buffer: &mut disk::Buffer) -> std::io::Result<Option<(Vec<Work>, Pairs)>> {
    if rules.moving && rename(from, to, false).is_ok() {
        return Ok(None);
    }
    let (mut children, mut links) = (Vec::new(), Vec::new());
    disk::read_dir(from, buffer, &mut |e| {
        let name = disk::from_wide(e.name);
        let pair = (from.join(&name), to.join(&name));
        if e.is_link() {
            links.push(pair);
        } else if e.is_dir() {
            children.push(Work::Dir(pair.0, pair.1));
        } else {
            children.push(Work::File(pair.0, pair.1, e.size));
        }
        true
    })?;
    let name = wide(to);
    let name = PCWSTR(name.as_ptr());
    unsafe {
        match CreateDirectoryW(name, None) {
            Ok(()) => {
                // Dossier caché, ou à l'icône personnalisée.
                let source = wide(from);
                let kept = GetFileAttributesW(PCWSTR(source.as_ptr())) & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM).0;
                if kept != 0 && kept != INVALID_FILE_ATTRIBUTES {
                    let _ = SetFileAttributesW(name, FILE_FLAGS_AND_ATTRIBUTES(kept));
                }
            }
            Err(e) if EXISTS.contains(&win32(&e)) && rules.merge && to.is_dir() => {}
            Err(e) => return Err(std::io::Error::from_raw_os_error(win32(&e))),
        }
    }
    Ok(Some((children, links)))
}

fn rename(from: &Path, to: &Path, replace: bool) -> Result<(), i32> {
    let (a, b) = (wide(from), wide(to));
    let flags = if replace { MOVEFILE_REPLACE_EXISTING } else { MOVE_FILE_FLAGS(0) };
    unsafe { MoveFileExW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr()), flags).map_err(|e| win32(&e)) }
}

/// Octets déjà comptés pour le fichier en cours.
struct Meter<'a> {
    progress: &'a Progress,
    size: u64,
    seen: u64,
}

unsafe extern "system" fn step(
    _: i64,
    sent: i64,
    _: i64,
    _: i64,
    _: u32,
    _: LPPROGRESS_ROUTINE_CALLBACK_REASON,
    _: HANDLE,
    _: HANDLE,
    data: *const c_void,
) -> COPYPROGRESSROUTINE_PROGRESS {
    let meter = unsafe { &mut *data.cast_mut().cast::<Meter>() };
    // Les flux annexes ne font pas partie de la taille annoncée.
    let sent = (sent as u64).min(meter.size);
    meter.progress.done.fetch_add(sent.saturating_sub(meter.seen), Ordering::Relaxed);
    meter.seen = meter.seen.max(sent);
    if meter.progress.breathe() { PROGRESS_CONTINUE } else { PROGRESS_CANCEL }
}

/// Transfère un fichier avec ses dates, attributs et flux annexes. Interrompu, il ne laisse rien.
fn carry(from: &Path, to: &Path, size: u64, rules: Rules, progress: &Progress) -> Result<(), i32> {
    if same(from, to) {
        return Ok(());
    }
    let (a, b) = (wide(from), wide(to));
    let (a, b) = (PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr()));
    let mut meter = Meter { progress, size, seen: 0 };
    let data = Some((&raw mut meter).cast::<c_void>().cast_const());
    let result = unsafe {
        if rules.moving {
            let replace = if rules.replace { MOVEFILE_REPLACE_EXISTING } else { MOVE_FILE_FLAGS(0) };
            MoveFileWithProgressW(a, b, Some(step), data, MOVEFILE_COPY_ALLOWED | replace)
        } else {
            CopyFileExW(a, b, Some(step), data, None, if rules.replace { COPYFILE_FLAGS(0) } else { COPY_FILE_FAIL_IF_EXISTS })
        }
    };
    match result {
        Ok(()) => {
            progress.done.fetch_add(size - meter.seen, Ordering::Relaxed);
            // Arrivé sur un autre disque, mais l'original est resté : protégé, ou retenu par un logiciel.
            if rules.moving && from.symlink_metadata().is_ok() {
                delete_file(from).inspect_err(|_| {
                    progress.done.fetch_sub(size, Ordering::Relaxed);
                    if !rules.replace {
                        let _ = delete_file(to);
                    }
                })?;
            }
            Ok(())
        }
        Err(e) => {
            progress.done.fetch_sub(meter.seen, Ordering::Relaxed);
            Err(win32(&e))
        }
    }
}

/// Compte ce qu'il y a à transférer. Retourne la taille totale.
fn measure(todo: &[Work], threads: usize, progress: &Progress) -> u64 {
    let (mut dirs, mut size, mut items) = (Vec::new(), 0, 0);
    for w in todo {
        match w {
            Work::Dir(from, _) => dirs.push(from.clone()),
            Work::File(_, _, s) => (size, items) = (size + s, items + 1),
        }
    }
    let done = progress.items.load(Ordering::Relaxed);
    progress.total.store(size, Ordering::Relaxed);
    progress.items_total.store(done + items, Ordering::Relaxed);
    count(dirs, threads, progress);
    progress.total.load(Ordering::Relaxed)
}

fn count(dirs: Vec<PathBuf>, threads: usize, progress: &Progress) {
    let stop = AtomicBool::new(false);
    disk::pool(dirs, threads, &stop, |_, dir: PathBuf, buffer, more| {
        if progress.is_cancelled() {
            stop.store(true, Ordering::Relaxed);
        }
        let (mut size, mut items) = (0, 0);
        let _ = disk::read_dir(&dir, buffer, &mut |e| {
            if !e.is_dir() {
                (size, items) = (size + e.size, items + 1);
            } else if !e.is_link() {
                more.push(dir.join(disk::from_wide(e.name)));
            }
            true
        });
        progress.total.fetch_add(size, Ordering::Relaxed);
        progress.items_total.fetch_add(items, Ordering::Relaxed);
    });
}

/// Efface pour de bon, sans jamais suivre un lien. Retourne ce qui a résisté.
pub fn erase(paths: &[PathBuf], progress: &Progress) -> Vec<PathBuf> {
    enum Task {
        Dir(PathBuf),
        Files(Vec<PathBuf>),
    }
    let (mut dirs, mut files, mut kept) = (Vec::new(), Vec::new(), Vec::new());
    for p in paths {
        match p.symlink_metadata() {
            _ if !erasable(p) => kept.push(p.clone()),
            Ok(m) if m.is_dir() => dirs.push(p.clone()),
            Ok(_) => files.push(p.clone()),
            Err(_) => kept.push(p.clone()),
        }
    }
    let threads = threads(paths.iter().map(PathBuf::as_path));
    progress.items_total.store(files.len() as u64, Ordering::Relaxed);
    count(dirs.clone(), threads, progress);
    // L'avancement se lit en nombre de fichiers, pas en octets.
    progress.total.store(0, Ordering::Relaxed);

    let (stop, seen) = (AtomicBool::new(false), Mutex::new(Vec::new()));
    let mut todo: Vec<Task> = dirs.into_iter().map(Task::Dir).collect();
    todo.extend(files.chunks(64).map(|c| Task::Files(c.to_vec())));
    disk::pool(todo, threads, &stop, |_, task, buffer, more| {
        if !progress.breathe() {
            stop.store(true, Ordering::Relaxed);
            return;
        }
        match task {
            Task::Dir(dir) => {
                let mut files = Vec::new();
                let _ = disk::read_dir(&dir, buffer, &mut |e| {
                    let path = dir.join(disk::from_wide(e.name));
                    if e.is_dir() && !e.is_link() {
                        more.push(Task::Dir(path));
                    } else {
                        files.push(path);
                    }
                    true
                });
                more.extend(files.chunks(64).map(|c| Task::Files(c.to_vec())));
                seen.lock().unwrap_or_else(|e| e.into_inner()).push(dir);
            }
            Task::Files(files) => {
                if let Some(name) = files.first().and_then(|f| f.file_name()) {
                    progress.set_current(name.to_string_lossy().into_owned());
                }
                for f in files {
                    if !progress.breathe() {
                        return;
                    }
                    let _ = delete_file(&f);
                    progress.items.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });
    sweep(seen.into_inner().unwrap_or_else(|e| e.into_inner()));
    if !progress.is_cancelled() {
        kept.extend(paths.iter().filter(|p| erasable(p) && p.symlink_metadata().is_ok()).cloned());
    }
    kept
}

/// Jamais un disque ou un partage entier.
fn erasable(path: &Path) -> bool {
    path.is_absolute() && path.parent().is_some()
}

/// Retire les dossiers devenus vides, des plus profonds aux plus hauts. Un dossier plein reste.
pub fn sweep(mut dirs: Vec<PathBuf>) {
    dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
    for d in dirs {
        let _ = remove_dir(&d);
    }
}

fn remove_dir(path: &Path) -> Result<(), i32> {
    let name = wide(path);
    unlock_and_retry(&name, |n| unsafe { RemoveDirectoryW(n) })
}

fn delete_file(path: &Path) -> Result<(), i32> {
    let name = wide(path);
    match unlock_and_retry(&name, |n| unsafe { DeleteFileW(n) }) {
        // Un lien vers un dossier se retire comme un dossier vide ; sa cible reste intacte.
        Err(DENIED) if path.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) => remove_dir(path),
        r => r,
    }
}

/// Un élément en lecture seule refuse de partir : retire cette protection, puis réessaie.
fn unlock_and_retry(name: &[u16], act: impl Fn(PCWSTR) -> windows::core::Result<()>) -> Result<(), i32> {
    let name = PCWSTR(name.as_ptr());
    act(name).map_err(|e| win32(&e)).or_else(|code| unsafe {
        let attrs = GetFileAttributesW(name);
        if code != DENIED || attrs == INVALID_FILE_ATTRIBUTES || attrs & FILE_ATTRIBUTE_READONLY.0 == 0 {
            return Err(code);
        }
        let _ = SetFileAttributesW(name, FILE_FLAGS_AND_ATTRIBUTES(attrs & !FILE_ATTRIBUTE_READONLY.0));
        act(name).map_err(|e| {
            let _ = SetFileAttributesW(name, FILE_FLAGS_AND_ATTRIBUTES(attrs));
            win32(&e)
        })
    })
}

pub fn free_space(path: &Path) -> Option<u64> {
    let dir = path.ancestors().find(|p| p.is_dir())?;
    let mut name = wide(dir);
    // Les partages réseau veulent une barre finale.
    if name.len() > 1 && name[name.len() - 2] != b'\\' as u16 {
        name.insert(name.len() - 1, b'\\' as u16);
    }
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(PCWSTR(name.as_ptr()), Some(&mut free), None, None).ok()? };
    Some(free)
}

/// Fils utiles pour ces chemins : un seul si un disque à plateaux ou une clé USB est en jeu.
pub fn threads<'a>(paths: impl Iterator<Item = &'a Path>) -> usize {
    let mut roots: Vec<PathBuf> = paths.filter_map(|p| p.ancestors().last()).map(Into::into).collect();
    roots.sort();
    roots.dedup();
    roots.iter().map(|r| lanes(r)).min().unwrap_or(1).min(disk::threads())
}

fn lanes(root: &Path) -> usize {
    let &[letter, b':', ..] = root.to_string_lossy().as_bytes() else { return 4 };
    let name: Vec<u16> = format!("{}:\\\0", letter as char).encode_utf16().collect();
    match unsafe { GetDriveTypeW(PCWSTR(name.as_ptr())) } {
        4 => 4, // réseau
        3 if !spins(letter as char) => 8,
        _ => 1,
    }
}

/// Disque à plateaux : lire à deux endroits à la fois le ralentit.
fn spins(letter: char) -> bool {
    const QUERY: u32 = 0x2D_1400;
    let name: Vec<u16> = format!("\\\\.\\{letter}:\0").encode_utf16().collect();
    unsafe {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let Ok(h) = CreateFileW(PCWSTR(name.as_ptr()), 0, share, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) else {
            return false;
        };
        // Demande la propriété 7 : « temps de déplacement de la tête ».
        let (ask, mut answer, mut read) = ([7u32, 0, 0], [0u32; 3], 0);
        let asked = DeviceIoControl(h, QUERY, Some(ask.as_ptr().cast()), 12, Some(answer.as_mut_ptr().cast()), 12, Some(&mut read), None);
        let _ = CloseHandle(h);
        asked.is_ok() && answer[2] & 0xff != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    fn sandbox(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("explo-transfert-{name}-{}", std::process::id()));
        fs::create_dir_all(d.join("a")).unwrap();
        fs::create_dir_all(d.join("b")).unwrap();
        d
    }

    fn clean(d: &Path) {
        assert!(erase(&[d.to_path_buf()], &Progress::new("")).is_empty() && !d.exists());
    }

    fn put(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn copies_a_tree_faithfully() {
        let d = sandbox("arbre");
        let a = d.join("a");
        put(a.join("été/ñ 漢字.txt"), "accents");
        put(a.join("vide.txt"), "");
        fs::create_dir_all(a.join("dossier vide")).unwrap();
        put(a.join("fermé.txt"), "lecture seule");
        let mut p = fs::metadata(a.join("fermé.txt")).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(a.join("fermé.txt"), p).unwrap();
        // Flux annexe : la marque « vient d'Internet ».
        fs::write(a.join("vide.txt:Zone.Identifier"), "[ZoneTransfer]").unwrap();
        // Bien plus long que 260 caractères.
        let deep = (0..8).fold(PathBuf::new(), |p, i| p.join(format!("{i}{}", "x".repeat(50))));
        let far = disk::from_wide(&wide(&a.join(&deep)).split_last().unwrap().1);
        fs::create_dir_all(&far).unwrap();
        fs::write(far.join("fond.txt"), "loin").unwrap();
        for i in 0..300 {
            put(a.join(format!("tas/{i}.bin")), &"z".repeat(i * 37));
        }

        let progress = Progress::new("");
        let to = d.join("b/copie");
        let r = deliver(&[(a.clone(), to.clone())], Rules::default(), &progress);
        assert!(r.left.is_empty() && r.error.is_none() && r.emptied.is_empty(), "{:?} {:?}", r.left, r.error);
        assert_eq!(fs::read_to_string(to.join("été/ñ 漢字.txt")).unwrap(), "accents");
        assert_eq!(fs::read_to_string(to.join("vide.txt:Zone.Identifier")).unwrap(), "[ZoneTransfer]");
        assert!(to.join("dossier vide").is_dir() && fs::metadata(to.join("fermé.txt")).unwrap().permissions().readonly());
        let far = disk::from_wide(&wide(&to.join(&deep).join("fond.txt")).split_last().unwrap().1);
        assert_eq!(fs::read_to_string(far).unwrap(), "loin");
        for i in 0..300 {
            let (x, y) = (a.join(format!("tas/{i}.bin")), to.join(format!("tas/{i}.bin")));
            assert_eq!(fs::read(&x).unwrap(), fs::read(&y).unwrap());
            assert_eq!(fs::metadata(&x).unwrap().last_write_time(), fs::metadata(&y).unwrap().last_write_time());
        }
        let (done, total) = (progress.done.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed));
        assert!(done == total && total > 1_600_000, "{done} sur {total}");
        assert_eq!(progress.items.load(Ordering::Relaxed), progress.items_total.load(Ordering::Relaxed));
        clean(&d);
    }

    #[test]
    fn a_busy_file_stays_and_the_rest_goes() {
        let d = sandbox("occupe");
        for i in 0..20 {
            put(d.join(format!("a/x/{i}.txt")), "x");
        }
        put(d.join("b/x/3.txt"), "ancien");
        put(d.join("b/x/garde.txt"), "garde");
        let busy = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(d.join("a/x/7.txt")).unwrap();
        let rules = Rules { moving: true, merge: true, replace: true };
        let r = deliver(&[(d.join("a/x"), d.join("b/x"))], rules, &Progress::new(""));
        assert_eq!(r.left, [(d.join("a/x/7.txt"), d.join("b/x/7.txt"))]);
        sweep(r.emptied);
        assert_eq!(fs::read_dir(d.join("a/x")).unwrap().count(), 1);
        assert_eq!(fs::read_dir(d.join("b/x")).unwrap().count(), 20);
        assert_eq!(fs::read_to_string(d.join("b/x/3.txt")).unwrap(), "x");
        assert_eq!(fs::read_to_string(d.join("b/x/garde.txt")).unwrap(), "garde");
        drop(busy);
        // Sans la règle de fusion, un dossier déjà là n'est pas touché.
        let r = deliver(&[(d.join("a/x"), d.join("b/x"))], Rules { moving: true, ..Rules::default() }, &Progress::new(""));
        assert!(r.left.len() == 1 && d.join("a/x/7.txt").exists() && !d.join("b/x/7.txt").exists());
        // Ni un fichier sans celle de remplacement.
        let r = deliver(&[(d.join("a/x/7.txt"), d.join("b/x/3.txt"))], Rules::default(), &Progress::new(""));
        assert!(r.left.len() == 1 && fs::read_to_string(d.join("b/x/3.txt")).unwrap() == "x");
        clean(&d);
    }

    #[test]
    fn stopping_leaves_only_whole_files() {
        let d = sandbox("arret");
        for i in 0..400 {
            put(d.join(format!("a/{i}.txt")), &"y".repeat(5000));
        }
        let progress = Progress::new("");
        std::thread::scope(|s| {
            s.spawn(|| {
                while progress.items.load(Ordering::Relaxed) < 40 {
                    std::thread::yield_now();
                }
                progress.cancel();
            });
            deliver(&[(d.join("a"), d.join("b/c"))], Rules::default(), &progress);
        });
        let arrived: Vec<u64> = fs::read_dir(d.join("b/c")).unwrap().map(|e| e.unwrap().metadata().unwrap().len()).collect();
        assert!((40..400).contains(&arrived.len()) && arrived.iter().all(|&n| n == 5000), "{}", arrived.len());
        clean(&d);
    }

    #[test]
    fn erasing_never_follows_a_link() {
        let d = sandbox("lien");
        put(d.join("b/précieux.txt"), "à garder");
        put(d.join("a/sous/f.txt"), "x");
        let link = d.join("a").join("sous").join("lien");
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(d.join("b")).output().unwrap();
        assert!(made.status.success() && link.join("précieux.txt").exists());
        // Copier laisse le lien à Windows, sans copier son contenu.
        let r = deliver(&[(d.join("a"), d.join("c"))], Rules::default(), &Progress::new(""));
        assert_eq!(r.left, [(link, d.join("c").join("sous").join("lien"))]);
        assert!(erase(&[d.join("a")], &Progress::new("")).is_empty() && !d.join("a").exists());
        assert_eq!(fs::read_to_string(d.join("b/précieux.txt")).unwrap(), "à garder");
        clean(&d);
    }

    #[test]
    fn whole_disks_cannot_be_erased() {
        for bad in ["C:\\", "C:", "\\\\serveur\\partage", "\\\\serveur\\partage\\", "", "relatif\\a"] {
            assert!(!erasable(Path::new(bad)), "{bad}");
        }
        assert!(erasable(Path::new("C:\\a")) && erasable(Path::new("\\\\serveur\\partage\\a")));
    }
}
