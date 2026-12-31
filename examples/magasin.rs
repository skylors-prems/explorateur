//! Essais de la version du Store, à lancer dans un paquet d'essai : ce qu'un programme lancé
//! par l'appli écrit dans le registre arrive-t-il dans le vrai Windows ?
//!
//! `magasin <journal> lance <programme> <arguments>` : par Windows, comme la 2.3.1 lançait l'éditeur du Registre.
//! `magasin <journal> invite <programme> <arguments…>` : sans droits d'administrateur, comme depuis la 2.3.2.
//! `magasin <journal> enfant <programme> <arguments…>` : un programme lancé tel quel, sans fenêtre.
//! `magasin <journal> lit <clé sous HKCU> [valeur]` : ce que l'appli voit du registre.
//! `magasin <journal> pose <clé sous HKCU> <valeur> <texte>` : ce que l'appli écrit elle-même.
//! `magasin <journal> demande <clé sous HKCU> [valeur]` : la même lecture, faite par `reg.exe`.
//! `magasin <journal> ecrit <dossier>` : crée un fichier, pour voir où il arrive vraiment.
//! `magasin <journal> travail` : le programme est-il enfermé dans un « travail » de Windows ?
//! `magasin <journal> bureau` : sur quel bureau de Windows ses fenêtres s'ouvriraient.
//! `magasin <journal> attend <millisecondes>` : reste ouvert, pour servir de parent à un autre essai.
//! `magasin <dossier>` : lancé par Windows à la place de l'appli ; note le dossier reçu dans `TempState`.
//!
//! Chaque essai ajoute une ligne au journal, à placer hors d'`AppData`.

#![windows_subsystem = "windows"]

use explorateur::{integration, shell};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// Aucune fenêtre noire pour les programmes en mode texte.
const NO_WINDOW: u32 = 0x0800_0000;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetCurrentThreadId() -> u32;
    fn IsProcessInJob(process: isize, job: isize, result: *mut i32) -> i32;
    fn QueryInformationJobObject(job: isize, class: i32, info: *mut u8, len: u32, returned: *mut u32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetThreadDesktop(thread: u32) -> isize;
    fn GetUserObjectInformationW(object: isize, index: i32, info: *mut u16, len: u32, needed: *mut u32) -> i32;
}

/// Nom du bureau de Windows où ce programme ouvrirait ses fenêtres.
fn desktop() -> String {
    let mut name = [0u16; 128];
    unsafe {
        // 2 : le nom de l'objet.
        GetUserObjectInformationW(GetThreadDesktop(GetCurrentThreadId()), 2, name.as_mut_ptr(), 256, std::ptr::null_mut());
    }
    String::from_utf16_lossy(&name).trim_end_matches('\0').to_owned()
}

/// Dans un « travail » ? Et avec quelles limites (0x800 : sortie permise, 0x1000 : enfants dehors d'office) ?
fn job() -> String {
    let mut inside = 0;
    // JOBOBJECT_EXTENDED_LIMIT_INFORMATION : les limites sont au seizième octet.
    let mut info = [0u8; 144];
    unsafe {
        IsProcessInJob(GetCurrentProcess(), 0, &mut inside);
        if inside == 0 {
            return "hors de tout travail".into();
        }
        let read = QueryInformationJobObject(0, 9, info.as_mut_ptr(), info.len() as u32, std::ptr::null_mut());
        let limits = u32::from_le_bytes([info[16], info[17], info[18], info[19]]);
        format!("dans un travail (lu : {read}, limites {limits:#x})")
    }
}

/// Dossier temporaire du paquet : un vrai dossier, que les autres programmes voient.
fn temp_state() -> PathBuf {
    match integration::store() {
        Some(family) => PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Packages").join(family).join("TempState"),
        None => std::env::temp_dir(),
    }
}

fn note(log: &Path, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = writeln!(f, "{line}");
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let Some((log, rest)) = a.split_first() else { return };
    if rest.is_empty() {
        let _ = std::fs::create_dir_all(temp_state());
        return note(&temp_state().join("magasin-vu.txt"), &format!("ouvert avec {log}"));
    }
    let arg = |i: usize| rest.get(i).map(String::as_str).unwrap_or_default();
    let more = &rest[2.min(rest.len())..];
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let said = match arg(0) {
        "lance" => format!("{:?}", shell::run_and_wait(Path::new(arg(1)), arg(2))),
        "invite" => format!("{:?}", Command::new(arg(1)).args(more).env("__COMPAT_LAYER", "RunAsInvoker").creation_flags(NO_WINDOW).status().map(|s| s.code())),
        "enfant" => format!("{:?}", Command::new(arg(1)).args(more).creation_flags(NO_WINDOW).status().map(|s| s.code())),
        "lit" => match user.open_subkey(arg(1)) {
            Ok(k) => format!("{:?}", k.get_value::<String, _>(arg(2)).map_err(|e| e.to_string())),
            Err(e) => format!("clé absente ({e})"),
        },
        "pose" => format!("{:?}", user.create_subkey(arg(1)).and_then(|(k, _)| k.set_value(arg(2), &arg(3))).map_err(|e| e.to_string())),
        "demande" => {
            let value = if arg(2).is_empty() { vec!["/ve"] } else { vec!["/v", arg(2)] };
            let windir = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
            let asked = Command::new(Path::new(&windir).join(r"System32\reg.exe")).arg("query").arg(format!(r"HKCU\{}", arg(1))).args(value).creation_flags(NO_WINDOW).output();
            match asked {
                Ok(o) => format!("code {:?} : {}", o.status.code(), String::from_utf8_lossy(&o.stdout).split_whitespace().collect::<Vec<_>>().join(" ")),
                Err(e) => format!("pas lancé ({e})"),
            }
        }
        "ecrit" => format!("{:?}", std::fs::write(Path::new(arg(1)).join("essai-magasin.txt"), "x").map_err(|e| e.to_string())),
        "travail" => String::new(),
        "bureau" => desktop(),
        "attend" => {
            std::thread::sleep(std::time::Duration::from_millis(arg(1).parse().unwrap_or(0)));
            "fini".into()
        }
        other => format!("essai inconnu : {other}"),
    };
    note(Path::new(log), &format!("paquet {:?} | {} | {} | {said}", integration::store(), job(), rest.join(" ")));
}
