//! Explorateur de fichiers. `app` est indépendant de la fenêtre : il se pilote et se
//! dessine aussi en mémoire, ce qui permet de l'essayer sans rien afficher.

pub mod app;
pub mod backdrop;
pub mod claude;
pub mod cmd;
pub mod disk;
pub mod drops;
pub mod field;
pub mod format;
pub mod gfx;
pub mod home;
pub mod images;
pub mod input;
pub mod integration;
pub mod kind;
pub mod layout;
pub mod listing;
pub mod locks;
pub mod ops;
pub mod over;
pub mod paint;
pub mod pane;
pub mod places;
pub mod preview;
pub mod settings;
pub mod setup;
pub mod setup_window;
pub mod shell;
pub mod space;
pub mod tasks;
pub mod theme;
pub mod transfer;
pub mod trash;
pub mod unzip;
pub mod ui;
pub mod views;
pub mod wake;
pub mod watch;
pub mod window;

/// Note un problème dans `erreurs.txt`, à côté des réglages.
pub fn log(text: &str) {
    use std::io::Write;
    let dir = settings::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("erreurs.txt")) {
        let _ = writeln!(f, "{} {text}", format::stamp(format::now()));
    }
}
