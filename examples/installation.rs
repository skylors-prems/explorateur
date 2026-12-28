//! Dessine les pages de l'installation en mémoire : `installation <dossier des captures> [clair]`.
//! À lancer avec `EXPLORATEUR_RACINE` et `EXPLORATEUR_DONNEES` vers un dossier d'essai.

use explorateur::gfx::Gfx;
use explorateur::setup::{Page, SIZE, Setup};
use explorateur::theme::Mode;
use explorateur::wake::Waker;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    explorateur::images::start_com();
    let scale: f32 = std::env::var("ECHELLE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.25);
    let light = a.len() > 1;
    let tag = if light { "-clair" } else { "" };
    let mut g = Gfx::offscreen((SIZE.0 * scale) as u32, (SIZE.1 * scale) as u32, scale).unwrap();
    for (name, removing, page) in [
        ("choix", false, Page::Choose),
        ("cours", false, Page::Working),
        ("fini", false, Page::Done),
        ("retrait", true, Page::Remove),
        ("retire", true, Page::Removed),
        ("echec", false, Page::Failed("Accès refusé. (os error 5)".into())),
    ] {
        let mut s = Setup::new(removing, Waker::default(), true);
        s.mode = if light { Mode::Light } else { Mode::Dark };
        s.restyle();
        s.page = page;
        s.paint(&mut g);
        g.save_png(&format!("{}\\installation-{name}{tag}.png", a[0])).unwrap();
    }
}
