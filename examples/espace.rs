//! Chronomètre l'analyse d'un disque : espace.exe C:\
use explorateur::tasks::{Msg, Outbox};
use explorateur::{space, wake::Waker};
use std::time::Instant;

fn main() {
    let root = std::env::args().nth(1).expect("un dossier");
    let (out, rx) = Outbox::new(Waker::default());
    let t = Instant::now();
    let _survey = space::survey(&out, 1, root.into());
    let mut first = None;
    while let Ok(msg) = rx.recv() {
        let Msg::Map { map, finished, .. } = msg else { continue };
        first.get_or_insert(t.elapsed().as_secs_f64());
        if finished {
            let n = &map.nodes[0];
            println!("{:.1} s (premier aperçu {:.1} s), {} fichiers, {} Go", t.elapsed().as_secs_f64(), first.unwrap(), n.files, n.size >> 30);
            break;
        }
    }
}
