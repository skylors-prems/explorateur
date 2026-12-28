//! Quels programmes utilisent un fichier ou un dossier, et empêchent de le déplacer ou de le supprimer.
//! Windows donne la liste sans droits d'administrateur, et sans rien demander aux programmes.

use crate::disk::{self, from_wide, wide, win32};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use windows::Wdk::Storage::FileSystem::{FILE_INFORMATION_CLASS, NtQueryInformationFile};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR};

/// Classe « programmes qui utilisent ce fichier ».
const USERS: FILE_INFORMATION_CLASS = FILE_INFORMATION_CLASS(47);
const TOO_SMALL: NTSTATUS = NTSTATUS(0xC000_0004_u32 as i32);

/// Refus dus à un autre programme : partage, verrou, fichier chargé en mémoire.
const BUSY: [i32; 3] = [32, 33, 1224];

/// Fichiers que Windows garde ouverts tant que le programme tourne.
const LOADED: [&str; 8] = ["exe", "dll", "sys", "ocx", "node", "pyd", "cpl", "scr"];

/// Morceaux de Windows lui-même : les arrêter ferait plus de mal que le fichier bloqué.
const SHELL: [&str; 14] = [
    "explorer.exe", "dwm.exe", "winlogon.exe", "csrss.exe", "sihost.exe", "fontdrvhost.exe", "ctfmon.exe", "taskhostw.exe", "logonui.exe",
    "startmenuexperiencehost.exe", "shellexperiencehost.exe", "searchhost.exe", "textinputhost.exe", "runtimebroker.exe",
];

/// Ce qu'on peut faire d'un programme.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    /// Il a une fenêtre : on lui demande de se fermer, comme avec sa croix.
    Ask,
    /// Pas de fenêtre à fermer : il ne peut qu'être arrêté.
    Stop,
    /// L'Explorateur Windows : seule sa fenêtre est en cause.
    Folder,
    /// Windows ou un service.
    Never,
}

#[derive(Clone, Debug)]
pub struct Holder {
    pub pids: Vec<u32>,
    pub name: String,
    pub exe: Option<PathBuf>,
    /// Combien d'éléments il utilise, et l'un d'eux.
    pub files: usize,
    pub sample: PathBuf,
    /// Il empêche vraiment de déplacer ou de supprimer.
    pub firm: bool,
    pub end: End,
}

#[derive(Clone, Debug, Default)]
pub struct Users {
    pub holders: Vec<Holder>,
    /// Le temps a manqué pour tout regarder.
    pub partial: bool,
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Ouvre sans gêner personne ; un lien est regardé lui-même, jamais sa cible.
fn open(path: &Path, access: u32) -> Result<Handle, i32> {
    let name = wide(path);
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    unsafe { CreateFileW(PCWSTR(name.as_ptr()), access, share, None, OPEN_EXISTING, flags, None).map(Handle).map_err(|e| win32(&e)) }
}

/// Un autre programme empêche-t-il de supprimer ce fichier ?
fn is_firm(path: &Path) -> bool {
    let busy = |access| open(path, access).is_err_and(|e| BUSY.contains(&e));
    let loaded = || path.extension().is_some_and(|e| LOADED.iter().any(|l| e.eq_ignore_ascii_case(l)));
    busy(DELETE.0) || (loaded() && busy(FILE_WRITE_DATA.0))
}

/// Numéros des programmes qui utilisent ce fichier ou ce dossier, sauf le nôtre.
fn users(path: &Path) -> Vec<u32> {
    let Ok(file) = open(path, FILE_READ_ATTRIBUTES.0) else { return Vec::new() };
    let own = std::process::id() as usize;
    let mut list = vec![0usize; 64];
    loop {
        let mut io = IO_STATUS_BLOCK::default();
        let size = (list.len() * size_of::<usize>()) as u32;
        let s = unsafe { NtQueryInformationFile(file.0, &mut io, list.as_mut_ptr().cast::<c_void>(), size, USERS) };
        if s == TOO_SMALL && list.len() < 1 << 16 {
            list = vec![0; list.len() * 4];
            continue;
        }
        if s.is_err() {
            return Vec::new();
        }
        let n = (list[0] as u32 as usize).min(list.len() - 1);
        return list[1..=n].iter().filter(|p| **p != own && **p != 0).map(|p| *p as u32).collect();
    }
}

enum Task {
    Dir(PathBuf),
    Files(Vec<PathBuf>),
}

/// Passe tout en revue, sans suivre les liens. `each` renvoie `false` pour arrêter. Retourne `true` si tout a été vu.
fn walk(paths: &[PathBuf], limit: Duration, stop: &AtomicBool, each: impl Fn(&Path) -> bool + Sync) -> bool {
    let end = Instant::now() + limit;
    let (over, halt) = (AtomicBool::new(false), AtomicBool::new(false));
    let is_dir = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_dir());
    let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(|p| is_dir(p));
    let mut todo: Vec<Task> = dirs.into_iter().map(Task::Dir).collect();
    todo.extend(files.chunks(64).map(|c| Task::Files(c.to_vec())));
    let look = |p: &Path| {
        if stop.load(Ordering::Relaxed) || Instant::now() > end {
            over.store(true, Ordering::Relaxed);
            halt.store(true, Ordering::Relaxed);
        } else if !each(p) {
            halt.store(true, Ordering::Relaxed);
        }
        !halt.load(Ordering::Relaxed)
    };
    disk::pool(todo, disk::threads(), &halt, |_, task, buffer, more| match task {
        Task::Dir(dir) => {
            if !look(&dir) {
                return;
            }
            let mut files = Vec::new();
            let _ = disk::read_dir(&dir, buffer, &mut |e| {
                let path = dir.join(from_wide(e.name));
                if e.is_dir() && !e.is_link() {
                    more.push(Task::Dir(path));
                } else {
                    files.push(path);
                }
                true
            });
            more.extend(files.chunks(64).map(|c| Task::Files(c.to_vec())));
        }
        Task::Files(files) => {
            for f in files {
                if !look(&f) {
                    return;
                }
            }
        }
    });
    !over.load(Ordering::Relaxed)
}

/// Quelque chose, là-dedans, refuserait-il d'être supprimé ? Réponse rapide, avant de commencer.
pub fn stuck(paths: &[PathBuf], limit: Duration) -> bool {
    let found = AtomicBool::new(false);
    walk(paths, limit, &AtomicBool::new(false), |p| {
        if is_firm(p) {
            found.store(true, Ordering::Relaxed);
        }
        !found.load(Ordering::Relaxed)
    });
    found.into_inner()
}

/// Cherche qui utilise ces fichiers, et tout ce que contiennent ces dossiers.
pub fn scan(paths: &[PathBuf], limit: Duration, stop: &AtomicBool) -> Users {
    struct Use {
        files: usize,
        sample: PathBuf,
        firm: bool,
    }
    let seen: Mutex<HashMap<u32, Use>> = Mutex::default();
    let looked = AtomicUsize::new(0);
    let whole = walk(paths, limit, stop, |p| {
        looked.fetch_add(1, Ordering::Relaxed);
        let pids = users(p);
        if !pids.is_empty() {
            let firm = is_firm(p);
            let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
            for pid in pids {
                let u = seen.entry(pid).or_insert_with(|| Use { files: 0, sample: p.to_owned(), firm });
                u.files += 1;
                if firm && !u.firm {
                    (u.firm, u.sample) = (true, p.to_owned());
                }
            }
        }
        true
    });
    let running = running();
    let mut holders: Vec<Holder> = Vec::new();
    for (pid, u) in seen.into_inner().unwrap_or_else(|e| e.into_inner()) {
        let exe = image_of(pid);
        let short = running.get(&pid).cloned().unwrap_or_default();
        // Un navigateur ou un éditeur, ce sont dix processus pour un seul programme.
        if let Some(h) = holders.iter_mut().find(|h| exe.is_some() && h.exe == exe) {
            h.pids.push(pid);
            h.files = h.files.max(u.files);
            if u.firm && !h.firm {
                (h.firm, h.sample) = (true, u.sample);
            }
            continue;
        }
        let name = exe.as_deref().and_then(title).unwrap_or_else(|| match &short {
            _ if pid == 4 => "Windows".into(),
            s if s.is_empty() => format!("Programme n° {pid}"),
            s => s.trim_end_matches(".exe").to_owned(),
        });
        holders.push(Holder { pids: vec![pid], name, exe, files: u.files, sample: u.sample, firm: u.firm, end: End::Never });
    }
    let shown = windows_of();
    for h in &mut holders {
        let file = h.exe.as_deref().and_then(Path::file_name).map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        h.end = match () {
            _ if file == "explorer.exe" => End::Folder,
            _ if h.exe.is_none() || SHELL.contains(&&*file) || h.pids.iter().any(|p| is_service(*p)) => End::Never,
            _ if h.pids.iter().any(|p| shown.iter().any(|(_, q)| q == p)) => End::Ask,
            _ => End::Stop,
        };
    }
    holders.sort_by(|a, b| b.firm.cmp(&a.firm).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Users { holders, partial: !whole }
}

/// Nom court de chaque programme ouvert.
fn running() -> HashMap<u32, String> {
    let mut all = HashMap::new();
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map(Handle) else { return all };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(list.0, &mut e).is_ok();
        while more {
            let end = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            all.insert(e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..end]));
            more = Process32NextW(list.0, &mut e).is_ok();
        }
    }
    all
}

/// Fichier du programme. Rien pour ceux que Windows protège.
fn image_of(pid: u32) -> Option<PathBuf> {
    unsafe {
        let h = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut name = [0u16; 1024];
        let mut len = name.len() as u32;
        QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut len).ok()?;
        Some(from_wide(&name[..len as usize]))
    }
}

fn is_service(pid: u32) -> bool {
    let mut session = 0;
    unsafe { ProcessIdToSessionId(pid, &mut session).is_err() || session == 0 }
}

/// Nom que le programme se donne : « Microsoft Word » plutôt que « winword ».
fn title(exe: &Path) -> Option<String> {
    let name = HSTRING::from(exe);
    unsafe {
        let size = GetFileVersionInfoSizeW(&name, None);
        let mut data = vec![0u8; size as usize];
        if size > 0 && GetFileVersionInfoW(&name, None, size, data.as_mut_ptr().cast()).is_ok() {
            let query = |path: &str| {
                let (mut at, mut len) = (std::ptr::null_mut(), 0u32);
                let found = VerQueryValueW(data.as_ptr().cast(), &HSTRING::from(path), &mut at, &mut len).as_bool();
                (found && len > 0 && !at.is_null()).then_some((at, len))
            };
            let lang = query(r"\VarFileInfo\Translation").filter(|(_, l)| *l >= 4).map_or(0x0409_04B0, |(p, _)| {
                let p = p as *const u16;
                (*p as u32) << 16 | *p.add(1) as u32
            });
            if let Some((p, len)) = query(&format!(r"\StringFileInfo\{lang:08x}\FileDescription")) {
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(p as *const u16, len as usize));
                let s = s.trim_end_matches('\0').trim();
                if !s.is_empty() && s.chars().count() < 60 {
                    return Some(s.to_owned());
                }
            }
        }
    }
    exe.file_stem().map(|s| s.to_string_lossy().into_owned())
}

/// Fenêtres visibles, avec leur programme.
fn windows_of() -> Vec<(HWND, u32)> {
    unsafe extern "system" fn each(h: HWND, to: LPARAM) -> BOOL {
        unsafe {
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            if IsWindowVisible(h).as_bool() && !owned {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                (*(to.0 as *mut Vec<(HWND, u32)>)).push((h, pid));
            }
        }
        true.into()
    }
    let mut all: Vec<(HWND, u32)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut all as isize));
    }
    all
}

/// Demande au programme de se fermer, ou l'arrête net si `force`. Attend un peu qu'il parte ; `true` s'il est parti.
pub fn end(h: &Holder, force: bool) -> bool {
    if matches!(h.end, End::Never | End::Folder) {
        return false;
    }
    unsafe {
        // Le numéro d'un programme parti peut resservir : on vérifie que c'est toujours le même.
        let same: Vec<u32> = h.pids.iter().copied().filter(|p| image_of(*p) == h.exe).collect();
        let open: Vec<Handle> = same.iter().filter_map(|p| OpenProcess(PROCESS_SYNCHRONIZE | if force { PROCESS_TERMINATE } else { PROCESS_SYNCHRONIZE }, false, *p).ok().map(Handle)).collect();
        if force {
            open.iter().for_each(|p| drop(TerminateProcess(p.0, 1)));
        } else {
            for (w, pid) in windows_of() {
                if same.contains(&pid) {
                    let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        let end = Instant::now() + Duration::from_secs(3);
        open.len() == same.len() && open.iter().all(|p| WaitForSingleObject(p.0, end.saturating_duration_since(Instant::now()).as_millis() as u32) == WAIT_OBJECT_0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::process::{Child, Command, Stdio};

    const LONG: Duration = Duration::from_secs(20);

    fn sandbox(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("explo-verrou-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        for f in ["a/libre.txt", "a/b/pris.txt", "a/b/lu.txt"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        d
    }

    /// Autre programme, lancé par ces essais : il garde un fichier ouvert, puis s'arrête seul.
    #[test]
    fn helper_that_keeps_a_file() {
        let Some(path) = std::env::var_os("VERROU_FICHIER") else { return };
        let share = std::env::var("VERROU_PARTAGE").unwrap().parse().unwrap();
        let _f = std::fs::OpenOptions::new().read(true).share_mode(share).open(&path).unwrap();
        std::fs::write(std::env::var_os("VERROU_PRET").unwrap(), "").unwrap();
        std::thread::sleep(LONG);
    }

    struct Keeper(Child);

    impl Drop for Keeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn keep(d: &Path, exe: &Path, file: &str, share: u32) -> Keeper {
        let ready = d.join(format!("pret{share}"));
        let mut c = Command::new(exe);
        c.args(["locks::tests::helper_that_keeps_a_file", "--exact"]).current_dir(std::env::temp_dir());
        c.env("VERROU_FICHIER", d.join(file)).env("VERROU_PARTAGE", share.to_string()).env("VERROU_PRET", &ready);
        let k = Keeper(c.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        let end = Instant::now() + LONG;
        while !ready.exists() {
            assert!(Instant::now() < end, "l'aide n'a pas démarré");
            std::thread::sleep(Duration::from_millis(5));
        }
        k
    }

    #[test]
    fn names_the_program_and_frees_the_file() {
        let d = sandbox("nom");
        let me = std::env::current_exe().unwrap();
        // Le programme d'aide tourne depuis le dossier : son propre fichier est pris aussi.
        let copy = d.join("a/aide.exe");
        std::fs::copy(&me, &copy).unwrap();
        assert!(!stuck(&[d.join("a")], LONG));
        let _hard = keep(&d, &copy, "a/b/pris.txt", 1);
        let _soft = keep(&d, &me, "a/b/lu.txt", 7);
        assert!(stuck(&[d.join("a")], LONG) && stuck(&[d.join("a/b/pris.txt")], LONG) && stuck(std::slice::from_ref(&copy), LONG));
        assert!(!stuck(&[d.join("a/libre.txt"), d.join("a/b/lu.txt")], LONG));

        let stop = AtomicBool::new(false);
        let f = scan(&[d.join("a")], LONG, &stop);
        assert!(!f.partial);
        let hard = f.holders.iter().find(|h| h.exe.as_deref() == Some(&copy)).expect("programme bloquant absent");
        assert!(hard.firm && hard.files >= 2, "{hard:?}");
        let soft = f.holders.iter().find(|h| h.exe.as_deref() == Some(&me)).expect("programme lecteur absent");
        assert!(!soft.firm && soft.end == End::Stop && soft.sample.ends_with("lu.txt"), "{soft:?}");
        assert!(f.holders[0].firm, "les bloquants d'abord");
        // Sans fenêtre, demander ne sert à rien ; l'arrêter libère tout.
        assert!(end(hard, true));
        assert!(!stuck(&[d.join("a")], LONG));
        std::fs::remove_file(d.join("a/b/pris.txt")).unwrap();
        assert!(scan(&[d.join("a/libre.txt")], LONG, &stop).holders.is_empty());
        drop(_soft);
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Un déplacement s'arrête sur le fichier pris, dit lequel, puis finit sans rien perdre.
    #[test]
    fn a_blocked_move_can_be_finished() {
        use crate::ops::{Clash, Job, Progress, attempt};
        let d = sandbox("reprise");
        let me = std::env::current_exe().unwrap();
        let k = keep(&d, &me, "a/b/pris.txt", 1);
        let go = |job: &Job| attempt(job, HWND::default(), &Progress::new(""));
        let out = go(&Job::Recycle(vec![d.join("a/b/pris.txt")]));
        assert!(out.blocked.is_some() && out.done == 0 && d.join("a/b/pris.txt").exists());
        let out = go(&Job::Erase(vec![d.join("a/b/pris.txt")]));
        assert_eq!(out.blocked.unwrap().0, [d.join("a/b/pris.txt")]);
        // Le renommage du dossier est refusé tant que le fichier est ouvert.
        let out = go(&Job::Exact(vec![(d.join("a/b"), d.join("a/c"))]));
        assert!(out.blocked.is_some() && d.join("a/b").exists());
        std::fs::create_dir(d.join("z")).unwrap();
        std::fs::create_dir(d.join("z/a")).unwrap();
        let out = go(&Job::Move { sources: vec![d.join("a")], dest: d.join("z"), clash: Clash::Replace });
        let (paths, rest) = out.blocked.expect("déplacement non arrêté");
        assert!(paths.contains(&d.join("a/b/pris.txt")) || paths.contains(&d.join("a/b")), "{paths:?}");
        assert!(d.join("a/b/pris.txt").exists());
        drop(k);
        let out = go(&rest);
        assert!(out.blocked.is_none() && out.error.is_none(), "{out:?}");
        assert!(!d.join("a").exists(), "dossier vide oublié");
        for f in ["a/libre.txt", "a/b/pris.txt", "a/b/lu.txt"] {
            assert!(d.join("z").join(f).exists(), "{f}");
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_terminal_open_in_a_folder_is_found() {
        let d = sandbox("terminal");
        let mut c = Command::new("cmd.exe");
        let k = Keeper(c.args(["/d", "/k"]).current_dir(d.join("a/b")).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap());
        std::thread::sleep(Duration::from_millis(300));
        let f = scan(&[d.join("a")], LONG, &AtomicBool::new(false));
        let h = f.holders.iter().find(|h| h.pids.contains(&k.0.id())).expect("terminal absent");
        assert!(h.firm && h.sample.ends_with("b"), "{h:?}");
        drop(k);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn windows_itself_is_never_offered() {
        // Fichiers que Windows garde toujours ouverts.
        let f = scan(&[r"C:\Windows\System32\config".into(), r"C:\Windows\System32\ntdll.dll".into()], Duration::from_secs(5), &AtomicBool::new(false));
        for h in f.holders.iter().filter(|h| h.pids.iter().any(|p| is_service(*p))) {
            assert!(h.end == End::Never && !end(h, true), "{h:?}");
        }
        assert!(!f.holders.is_empty(), "ntdll est chargée partout");
    }

    #[test]
    fn time_is_limited() {
        let t = Instant::now();
        let f = scan(&[r"C:\Windows\System32".into()], Duration::from_millis(60), &AtomicBool::new(false));
        assert!(f.partial && t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    }
}
