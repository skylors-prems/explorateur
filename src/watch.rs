//! Surveille un dossier affiché pour le mettre à jour tout seul.

use crate::disk::wide;
use crate::wake::Waker;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};
use windows::core::PCWSTR;

/// Un seul par dossier visible. Le dossier est libéré quand la valeur est détruite.
pub struct Watch {
    pub path: PathBuf,
    changed: Arc<AtomicBool>,
    stop: Event,
    thread: Option<JoinHandle<()>>,
}

struct Event(HANDLE);

// Un événement Windows s'utilise sans risque depuis n'importe quel fil.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Watch {
    pub fn new(path: &Path, wake: &Waker) -> Option<Watch> {
        unsafe {
            let name = wide(path);
            let dir = CreateFileW(
                PCWSTR(name.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
            .ok()?;
            let dir = Event(dir);
            let stop = Event(CreateEventW(None, true, false, None).ok()?);
            let changed = Arc::new(AtomicBool::new(false));
            let (flag, wake, stop_raw) = (changed.clone(), wake.clone(), Event(stop.0));
            let (ready, started) = std::sync::mpsc::channel();
            let thread = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
                let stop = std::mem::ManuallyDrop::new(stop_raw);
                run(&dir, stop.0, &flag, &wake, ready);
            });
            let thread = Some(thread.ok()?);
            // Windows ne retient les changements qu'à partir de la première écoute.
            let _ = started.recv();
            Some(Watch { path: path.to_path_buf(), changed, stop, thread })
        }
    }

    /// Quelque chose a changé depuis le dernier appel ?
    pub fn take(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(self.stop.0);
        }
        // Attendre la fermeture : un dossier surveillé ne peut pas être renommé.
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(dir: &Event, stop: HANDLE, changed: &AtomicBool, wake: &Waker, ready: Sender<()>) {
    unsafe {
        let Ok(event) = CreateEventW(None, false, false, None) else { return };
        let event = Event(event);
        let mut buffer = vec![0u32; 2048];
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE
            | FILE_NOTIFY_CHANGE_ATTRIBUTES;
        loop {
            let mut io = OVERLAPPED { hEvent: event.0, ..Default::default() };
            let size = (buffer.len() * 4) as u32;
            let started =
                ReadDirectoryChangesW(dir.0, buffer.as_mut_ptr().cast(), size, false, filter, None, Some(&mut io), None);
            if started.is_err() {
                break;
            }
            let _ = ready.send(());
            let which = WaitForMultipleObjects(&[event.0, stop], false, INFINITE);
            let mut read = 0;
            if which != WAIT_OBJECT_0 {
                // Le tampon appartient à Windows tant que la lecture n'est pas vraiment annulée.
                let _ = CancelIoEx(dir.0, Some(&io));
                let _ = GetOverlappedResult(dir.0, &io, &mut read, true);
                return;
            }
            if GetOverlappedResult(dir.0, &io, &mut read, false).is_err() {
                break;
            }
            changed.store(true, Ordering::Release);
            wake.wake();
        }
        // Dossier supprimé ou disque retiré : l'interface doit le découvrir.
        changed.store(true, Ordering::Release);
        wake.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn sees_changes_and_releases_the_folder() {
        let d = std::env::temp_dir().join(format!("explo-watch-{}", std::process::id()));
        std::fs::create_dir_all(d.join("vu")).unwrap();
        let wake = Waker::default();
        let w = Watch::new(&d.join("vu"), &wake).unwrap();
        assert!(!w.take());
        std::fs::write(d.join("vu/x.txt"), "1").unwrap();
        let t = Instant::now();
        while !w.take() {
            assert!(t.elapsed() < Duration::from_secs(5), "changement non vu");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(w);
        // Une fois libéré, le dossier parent se renomme sans erreur.
        let new = d.with_extension("renomme");
        std::fs::rename(&d, &new).unwrap();
        std::fs::remove_dir_all(new).unwrap();
        assert!(Watch::new(Path::new("C:\\dossier absent"), &wake).is_none());
    }
}
