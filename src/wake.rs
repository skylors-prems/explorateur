//! Réveille l'interface quand un fil d'arrière-plan a terminé quelque chose.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_WAKE: u32 = WM_APP + 1;

#[derive(Clone, Default)]
pub struct Waker {
    window: Arc<AtomicIsize>,
    pending: Arc<AtomicBool>,
}

impl Waker {
    pub fn attach(&self, window: HWND) {
        self.window.store(window.0 as isize, Ordering::Release);
        // Un réveil a pu arriver avant que la fenêtre existe.
        if self.pending.swap(false, Ordering::AcqRel) {
            self.wake();
        }
    }

    pub fn wake(&self) {
        // Un seul message en attente à la fois : inutile d'en empiler des milliers.
        if self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let window = self.window.load(Ordering::Acquire);
        if window != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(window as *mut _)), WM_WAKE, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// À appeler en traitant le réveil, avant de lire les résultats.
    pub fn take(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }
}
