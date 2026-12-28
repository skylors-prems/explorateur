//! Lecture brute des dossiers et parcours parallèle de l'arborescence.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
use windows::core::PCWSTR;

pub const DIRECTORY: u32 = 0x10;
pub const HIDDEN: u32 = 0x2;
pub const SYSTEM: u32 = 0x4;
const REPARSE: u32 = 0x400;
/// Fichier creux (disque virtuel de WSL ou Docker…) ou compressé.
const THIN: u32 = 0x200 | 0x800;
/// Fichier présent en ligne seulement : le lire le téléchargerait (OneDrive, NordLocker…).
pub const REMOTE: u32 = 0x1000 | 0x4_0000 | 0x40_0000;

pub struct Raw<'a> {
    pub name: &'a [u16],
    pub attrs: u32,
    pub tag: u32,
    pub size: u64,
    /// Place allouée sur le disque.
    pub stored: u64,
    pub modified: i64,
    pub created: i64,
}

impl Raw<'_> {
    pub fn is_dir(&self) -> bool {
        self.attrs & DIRECTORY != 0
    }

    /// Place réellement prise : un fichier creux, compressé ou resté en ligne annonce bien plus.
    pub fn weight(&self) -> u64 {
        if self.attrs & (THIN | REMOTE) != 0 { self.size.min(self.stored) } else { self.size }
    }

    /// Lien symbolique ou jonction : à ne jamais suivre dans un parcours.
    pub fn is_link(&self) -> bool {
        self.attrs & REPARSE != 0 && self.tag & 0x2000_0000 != 0
    }
}

/// Chemin pour les fonctions Windows, au format long s'il dépasse la limite classique.
pub fn wide(path: &Path) -> Vec<u16> {
    let (back, slash, colon) = (b'\\' as u16, b'/' as u16, b':' as u16);
    // Au format long, Windows ne reconnaît plus les barres obliques.
    let mut w: Vec<u16> = path.as_os_str().encode_wide().map(|c| if c == slash { back } else { c }).collect();
    let b = |i: usize| w.get(i).copied().unwrap_or(0);
    if w.len() >= 240 {
        if b(1) == colon {
            w.splice(0..0, "\\\\?\\".encode_utf16());
        } else if b(0) == back && b(1) == back && b(2) != b'?' as u16 && b(2) != b'.' as u16 {
            w.splice(0..2, "\\\\?\\UNC\\".encode_utf16());
        }
    }
    w.push(0);
    w
}

pub fn from_wide(w: &[u16]) -> PathBuf {
    PathBuf::from(OsString::from_wide(w))
}

/// Ajoute `name` à un chemin en UTF-16 sans zéro final.
pub fn push(dir: &[u16], name: &[u16]) -> Vec<u16> {
    let mut p = Vec::with_capacity(dir.len() + name.len() + 1);
    p.extend_from_slice(dir);
    if p.last() != Some(&(b'\\' as u16)) {
        p.push(b'\\' as u16);
    }
    p.extend_from_slice(name);
    p
}

/// Code d'erreur Windows classique contenu dans une erreur COM.
pub fn win32(e: &windows::core::Error) -> i32 {
    let code = e.code().0;
    if (code as u32) >> 16 == 0x8007 { code & 0xffff } else { code }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Tampon de lecture réutilisable, aligné sur 8 octets.
pub struct Buffer(Vec<u64>);

impl Default for Buffer {
    fn default() -> Self {
        Buffer(vec![0; 64 * 1024 / 8])
    }
}

/// Lit un dossier par gros blocs. `each` renvoie `false` pour arrêter.
pub fn read_dir(path: &Path, buffer: &mut Buffer, each: &mut dyn FnMut(&Raw) -> bool) -> io::Result<()> {
    let name = wide(path);
    unsafe {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let opened = CreateFileW(
            PCWSTR(name.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            share,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        );
        let handle = Handle(opened.map_err(|e| io::Error::from_raw_os_error(win32(&e)))?);
        let bytes = buffer.0.len() * 8;
        let mut first = true;
        loop {
            let class = if first { FileFullDirectoryRestartInfo } else { FileFullDirectoryInfo };
            if let Err(e) = GetFileInformationByHandleEx(handle.0, class, buffer.0.as_mut_ptr().cast(), bytes as u32) {
                return match win32(&e) {
                    18 => Ok(()), // plus rien à lire
                    2 if first => Ok(()),
                    // Certains disques réseau ou virtuels ne gèrent que l'ancienne méthode.
                    _ if first => read_dir_simple(path, each),
                    code => Err(io::Error::from_raw_os_error(code)),
                };
            }
            first = false;
            let base = buffer.0.as_ptr().cast::<u8>();
            let mut at = 0usize;
            loop {
                let info = &*base.add(at).cast::<FILE_FULL_DIR_INFO>();
                let name = std::slice::from_raw_parts(info.FileName.as_ptr(), info.FileNameLength as usize / 2);
                let dots = matches!(name, [46] | [46, 46]);
                if !dots {
                    let raw = Raw {
                        name,
                        attrs: info.FileAttributes,
                        tag: if info.FileAttributes & REPARSE != 0 { info.EaSize } else { 0 },
                        size: info.EndOfFile as u64,
                        stored: info.AllocationSize as u64,
                        modified: info.LastWriteTime,
                        created: info.CreationTime,
                    };
                    if !each(&raw) {
                        return Ok(());
                    }
                }
                if info.NextEntryOffset == 0 {
                    break;
                }
                at += info.NextEntryOffset as usize;
            }
        }
    }
}

fn read_dir_simple(path: &Path, each: &mut dyn FnMut(&Raw) -> bool) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    for entry in std::fs::read_dir(path)?.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let name: Vec<u16> = entry.file_name().encode_wide().collect();
        let link = meta.file_type().is_symlink();
        let raw = Raw {
            name: &name,
            attrs: meta.file_attributes(),
            tag: if link { 0xA000_000C } else { 0 },
            size: meta.file_size(),
            stored: if meta.file_attributes() & REMOTE != 0 { 0 } else { meta.file_size() },
            modified: meta.last_write_time() as i64,
            created: meta.creation_time() as i64,
        };
        if !each(&raw) {
            break;
        }
    }
    Ok(())
}

/// Rend sa place à un travail même s'il échoue brutalement : sinon les autres attendraient pour toujours.
struct Turn<'a, W> {
    state: &'a Mutex<(Vec<W>, usize)>,
    ready: &'a Condvar,
    more: Vec<W>,
}

impl<W> Drop for Turn<'_, W> {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let added = self.more.len();
        s.0.append(&mut self.more);
        s.1 -= 1;
        let finished = s.1 == 0 && s.0.is_empty();
        drop(s);
        if finished || added > 1 {
            self.ready.notify_all();
        }
    }
}

/// Traite une pile de travaux sur plusieurs fils ; chaque travail peut en ajouter d'autres.
pub fn pool<W: Send>(
    start: Vec<W>,
    threads: usize,
    stop: &AtomicBool,
    work: impl Fn(usize, W, &mut Buffer, &mut Vec<W>) + Sync,
) {
    let state = Mutex::new((start, 0usize));
    let ready = Condvar::new();
    std::thread::scope(|scope| {
        for id in 0..threads {
            let (state, ready, work) = (&state, &ready, &work);
            scope.spawn(move || {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let mut buffer = Buffer::default();
                loop {
                    let job = {
                        let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if stop.load(Ordering::Relaxed) {
                                ready.notify_all();
                                return;
                            }
                            if let Some(job) = s.0.pop() {
                                s.1 += 1;
                                break job;
                            }
                            if s.1 == 0 {
                                ready.notify_all();
                                return;
                            }
                            s = match ready.wait_timeout(s, Duration::from_millis(40)) {
                                Ok(w) => w.0,
                                Err(e) => e.into_inner().0,
                            };
                        }
                    };
                    let mut turn = Turn { state, ready, more: Vec::new() };
                    work(id, job, &mut buffer, &mut turn.more);
                }
            });
        }
    });
}

pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn long_paths_get_the_prefix() {
        let long = format!("C:/{}", "a".repeat(260));
        assert!(String::from_utf16_lossy(&wide(Path::new(&long))).starts_with("\\\\?\\C:\\"));
        let net = format!("\\\\srv\\part\\{}", "a".repeat(260));
        assert!(String::from_utf16_lossy(&wide(Path::new(&net))).starts_with("\\\\?\\UNC\\srv\\part"));
        assert_eq!(wide(Path::new("C:\\")), "C:\\\0".encode_utf16().collect::<Vec<_>>());
    }

    #[test]
    fn walk_matches_the_standard_library() {
        let root = std::env::temp_dir().join(format!("explo-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for i in 0..7 {
            let d = root.join(format!("d{i}/sous é"));
            std::fs::create_dir_all(&d).unwrap();
            for j in 0..5 {
                std::fs::write(d.join(format!("f{j}.txt")), vec![0u8; 10 * j]).unwrap();
            }
        }
        let (files, bytes) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let stop = AtomicBool::new(false);
        pool(vec![root.clone()], 4, &stop, |_, dir, buf, more| {
            read_dir(&dir, buf, &mut |e| {
                if e.is_dir() {
                    more.push(dir.join(from_wide(e.name)));
                } else {
                    files.fetch_add(1, Ordering::Relaxed);
                    bytes.fetch_add(e.size as usize, Ordering::Relaxed);
                }
                true
            })
            .unwrap();
        });
        assert_eq!((files.into_inner(), bytes.into_inner()), (35, 700));
        assert!(read_dir(&root.join("absent"), &mut Buffer::default(), &mut |_| true).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
