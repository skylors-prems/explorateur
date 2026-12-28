#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use explorateur::app::tidy;
use explorateur::cmd::Place;
use explorateur::window::{self, Turn};
use explorateur::{integration, log, setup, setup_window, shell};
use std::ffi::OsString;
use std::path::PathBuf;

fn main() {
    std::panic::set_hook(Box::new(|info| log(&format!("erreur interne : {info}"))));
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let first = args.first().map(|a| a.to_string_lossy().into_owned()).unwrap_or_default();
    let exit = |r: std::io::Result<()>| {
        if let Err(e) = &r {
            log(&format!("{first} : {e}"));
        }
        std::process::exit(r.is_err() as i32)
    };
    match first.as_str() {
        "--remplacer" => exit(integration::enable()),
        "--restaurer" => exit(integration::restore()),
        "--desinstaller" => exit(setup_window::run(true).map_err(std::io::Error::other)),
        "--installer" => exit(setup_window::run(false).map_err(std::io::Error::other)),
        "" if setup::is_wanted() => exit(setup_window::run(false).map_err(std::io::Error::other)),
        "--sans-installer" => drop(args.remove(0)),
        "--menu" => {
            let rest: Vec<String> = args[1..].iter().map(|a| a.to_string_lossy().into_owned()).collect();
            if let Err(e) = shell::run_menu(&rest) {
                log(&format!("menu de Windows : {e}"));
            }
            return;
        }
        _ => {}
    }
    // Relais de la version du Store : `--relais <paquet> [dossier]`.
    let relay = (first == "--relais" && args.len() > 1).then(|| args.drain(..2).nth(1).unwrap_or_default().to_string_lossy().into_owned());
    let extra = first == "--fenetre";
    if extra {
        args.remove(0);
    }
    let raw = args.first().map(|a| a.to_string_lossy().trim_end_matches('"').to_owned()).unwrap_or_default();
    let mut start = match raw.to_uppercase().as_str() {
        "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}" => Some(Place::Pc),
        "::{645FF040-5081-101B-9F08-00AA002F954E}" => Some(Place::Trash),
        // Les autres dossiers virtuels de Windows restent à l'Explorateur d'origine.
        other if other.starts_with("::") || other.starts_with("SHELL:") => return shell::windows_explorer(&raw),
        _ => None,
    };
    // `C:"` vient d'un disque ouvert par Windows : la barre finale a mangé le guillemet.
    let path = (!raw.is_empty() && start.is_none()).then(|| {
        let p = tidy(&PathBuf::from(&raw));
        std::path::absolute(&p).unwrap_or(p)
    });
    // Ne pas garder le dossier de lancement ouvert : il ne pourrait plus être renommé ni supprimé.
    let _ = std::env::set_current_dir(std::env::temp_dir());

    let turn = Turn::take();
    let wanted = path.clone().or_else(|| start.as_ref().map(|p| p.encode().into()));
    if !extra && window::hand_over(wanted.as_deref()) {
        return;
    }
    if let Some(family) = relay {
        // L'application du Store prend son tour elle-même.
        drop(turn);
        if !integration::relay(&family, wanted.as_deref()) {
            shell::windows_explorer(&raw);
        }
        return;
    }
    let file = path.clone().filter(|p| p.is_file());
    if let Some(p) = &path {
        let dir = if file.is_some() { p.parent().unwrap_or(p) } else { p };
        start = Some(Place::Dir(dir.to_path_buf()));
    }
    if let Err(e) = window::run(start, file, extra, turn) {
        // Ouvrir un dossier doit toujours marcher, même si quelque chose ne va pas ici.
        log(&format!("démarrage impossible : {e}"));
        shell::windows_explorer(&path.map(|p| p.display().to_string()).unwrap_or_default());
    }
}
