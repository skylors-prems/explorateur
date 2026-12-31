//! Installation pour l'utilisateur courant, sans droits d'administrateur : programme,
//! raccourcis, désinstallation, et remplacement de l'Explorateur Windows si on le demande.
//! Rien n'est supprimé de Windows : `restore` retire les clés ajoutées.

use crate::places::Known;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHCNE_ASSOCCHANGED, SHCNE_CREATE, SHCNE_DELETE, SHCNF_IDLIST, SHCNF_PATHW, SHChangeNotify, ShellLink,
};
use windows::core::{HSTRING, Interface, PWSTR};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SITE: &str = env!("CARGO_PKG_HOMEPAGE");

const CLASSES: &str = r"Software\Classes";
const OWN: &str = r"Software\Explorateur";
/// Entrée des « Applications installées » de Windows.
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Explorateur";
/// Ce que lance Windows+E.
const WIN_E: &str = r"CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
const EXE: &str = "explorateur.exe";
const KINDS: [&str; 2] = ["Directory", "Drive"];

/// Épingles « Explorateur de fichiers » de la barre des tâches et du menu Démarrer.
const PINS: [(&str, &str); 2] = [
    ("barre.lnk", r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\File Explorer.lnk"),
    ("demarrer.lnk", r"Microsoft\Windows\Start Menu\Programs\File Explorer.lnk"),
];
/// Noms donnés au programme remplacé ; le second sert si le premier tourne encore.
const OLD: [&str; 2] = ["explorateur.old.exe", "explorateur.old2.exe"];
const MENU: &str = r"Microsoft\Windows\Start Menu\Programs\Explorateur.lnk";

/// Ce qui se choisit à l'installation.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Choices {
    /// Ouvrir ici les dossiers et Windows+E.
    pub replace: bool,
    pub desktop: bool,
}

/// Emplacements où l'installation écrit.
pub struct Spot {
    pub dir: PathBuf,
    appdata: PathBuf,
    desktop: PathBuf,
    /// Placé devant chaque clé du registre : vide, sauf pour les essais.
    keys: String,
}

fn ignore_missing(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

impl Spot {
    /// Les vrais emplacements. En développement, `EXPLORATEUR_RACINE` les détourne vers un dossier d'essai.
    pub fn here() -> Spot {
        if cfg!(debug_assertions)
            && let Some(root) = std::env::var_os("EXPLORATEUR_RACINE")
        {
            return Spot::under(Path::new(&root), "essai");
        }
        let var = |name| PathBuf::from(std::env::var_os(name).unwrap_or_default());
        let appdata = var("APPDATA");
        let desktop = Known::Desktop.path().unwrap_or_else(|| var("USERPROFILE").join("Desktop"));
        Spot { dir: var("LOCALAPPDATA").join(r"Programs\Explorateur"), appdata, desktop, keys: String::new() }
    }

    /// Installation d'essai, entièrement contenue dans `root` et dans une clé à part.
    fn under(root: &Path, name: &str) -> Spot {
        Spot { dir: root.join("programme"), appdata: root.join("appdata"), desktop: root.join("bureau"), keys: format!(r"Software\Explorateur-{name}\") }
    }

    pub fn exe(&self) -> PathBuf {
        self.dir.join(EXE)
    }

    fn key(&self, path: &str) -> String {
        format!("{}{path}", self.keys)
    }

    fn create(&self, path: &str) -> io::Result<RegKey> {
        Ok(RegKey::predef(HKEY_CURRENT_USER).create_subkey(self.key(path))?.0)
    }

    pub fn is_installed(&self) -> bool {
        self.exe().is_file()
    }

    /// Les dossiers s'ouvrent-ils avec `exe` ? Une partie de son chemin suffit, en minuscules.
    fn opens_with(&self, exe: &str) -> bool {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(self.key(&format!(r"{CLASSES}\Directory\shell\open\command")))
            .and_then(|k| k.get_value::<String, _>(""))
            .is_ok_and(|c| c.to_lowercase().contains(exe))
    }

    pub fn is_active(&self) -> bool {
        self.opens_with(EXE)
    }

    /// Choix en place, ou ceux proposés à une première installation.
    pub fn choices(&self) -> Choices {
        let desktop = !self.is_installed() || self.desktop.join("Explorateur.lnk").is_file();
        Choices { replace: self.is_active(), desktop }
    }

    // ------------------------------------------------ installer

    /// Copie le programme à un emplacement stable, avec ses raccourcis et sa désinstallation.
    pub fn install(&self, choices: Choices, step: &mut dyn FnMut(f32, &str)) -> io::Result<()> {
        step(0.1, "Copie du programme");
        put_program(&self.dir)?;
        step(0.45, "Raccourcis");
        let link = self.dir.join("explorateur.lnk");
        make_link(&link, &self.exe())?;
        self.put_link(&link, &self.appdata.join(MENU))?;
        let desktop = self.desktop.join("Explorateur.lnk");
        if choices.desktop {
            self.put_link(&link, &desktop)?;
        } else {
            self.drop_link(&desktop)?;
        }
        step(0.65, "Désinstallation");
        std::fs::write(self.dir.join("restaurer.cmd"), restore_script())?;
        self.declare()?;
        step(0.8, "Ouverture des dossiers");
        if choices.replace {
            self.register()?;
            self.swap_pins(true)?;
        } else if self.is_active() {
            self.restore()?;
        }
        step(1.0, "Terminé");
        Ok(())
    }

    fn put_link(&self, from: &Path, to: &Path) -> io::Result<()> {
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::copy(from, to)?;
        tell(SHCNE_CREATE, to);
        Ok(())
    }

    fn drop_link(&self, at: &Path) -> io::Result<()> {
        ignore_missing(std::fs::remove_file(at))?;
        tell(SHCNE_DELETE, at);
        Ok(())
    }

    /// Fait apparaître le programme dans les « Applications installées » de Windows.
    fn declare(&self) -> io::Result<()> {
        let exe = self.exe();
        let size = std::fs::metadata(&exe).map_or(0, |m| m.len() / 1024) as u32;
        let key = self.create(UNINSTALL)?;
        for (name, value) in [
            ("DisplayName", "Explorateur".to_owned()),
            ("DisplayVersion", VERSION.to_owned()),
            ("Publisher", env!("CARGO_PKG_AUTHORS").to_owned()),
            ("DisplayIcon", exe.display().to_string()),
            ("InstallLocation", self.dir.display().to_string()),
            ("UninstallString", format!("\"{}\" --desinstaller", exe.display())),
            ("URLInfoAbout", SITE.to_owned()),
        ] {
            key.set_value(name, &value)?;
        }
        key.set_value("EstimatedSize", &size)?;
        key.set_value("NoModify", &1u32)?;
        key.set_value("NoRepair", &1u32)
    }

    /// Remplace les épingles par `explorateur.lnk`, ou remet les originales.
    fn swap_pins(&self, ours: bool) -> io::Result<()> {
        let replacement = self.dir.join("explorateur.lnk");
        let backup = self.dir.join("sauvegarde");
        for (saved, place) in PINS {
            let (saved, place) = (backup.join(saved), self.appdata.join(place));
            if !ours {
                if saved.is_file() {
                    std::fs::copy(&saved, &place)?;
                }
            } else if replacement.is_file() && place.is_file() {
                // La première sauvegarde est la bonne : ne jamais l'écraser.
                if !saved.is_file() {
                    std::fs::create_dir_all(&backup)?;
                    std::fs::copy(&place, &saved)?;
                }
                std::fs::copy(&replacement, &place)?;
            }
        }
        Ok(())
    }

    /// Fait ouvrir les dossiers par ce programme.
    fn register(&self) -> io::Result<()> {
        let exe = self.exe();
        let classes = self.create(CLASSES)?;
        let own = self.create(OWN)?;
        let command = format!("\"{}\" \"%1\"", exe.display());
        for kind in KINDS {
            let shell = classes.create_subkey(format!(r"{kind}\shell"))?.0;
            let previous: String = shell.get_value("").unwrap_or_default();
            if previous != "open" {
                own.set_value(kind, &previous)?;
            }
            shell.create_subkey(r"open\command")?.0.set_value("", &command)?;
            shell.set_value("", &"open")?;
        }
        let key = classes.create_subkey(format!(r"{WIN_E}\shell\opennewwindow\command"))?.0;
        key.set_value("", &format!("\"{}\"", exe.display()))?;
        key.set_value("DelegateExecute", &"")?;
        refresh();
        Ok(())
    }

    pub fn restore(&self) -> io::Result<()> {
        let classes = self.create(CLASSES)?;
        let own = self.create(OWN)?;
        for kind in KINDS {
            let shell = classes.create_subkey(format!(r"{kind}\shell"))?.0;
            ignore_missing(shell.delete_subkey_all("open"))?;
            let previous: String = own.get_value(kind).unwrap_or_default();
            if previous.is_empty() {
                ignore_missing(shell.delete_value(""))?;
            } else {
                shell.set_value("", &previous)?;
            }
        }
        ignore_missing(classes.delete_subkey_all(WIN_E))?;
        self.swap_pins(false)?;
        refresh();
        Ok(())
    }

    // ------------------------------------------------ désinstaller

    /// Rend sa place à l'Explorateur Windows et retire tout ce que l'installation a posé.
    /// Seuls les fichiers connus sont effacés : rien d'autre ne peut disparaître avec eux.
    pub fn uninstall(&self, settings: bool) -> io::Result<()> {
        if self.is_active() {
            self.restore()?;
        }
        self.drop_link(&self.desktop.join("Explorateur.lnk"))?;
        self.drop_link(&self.appdata.join(MENU))?;
        let user = RegKey::predef(HKEY_CURRENT_USER);
        ignore_missing(user.delete_subkey_all(self.key(UNINSTALL)))?;
        ignore_missing(user.delete_subkey_all(self.key(OWN)))?;
        for name in ["explorateur.lnk", "restaurer.cmd", OLD[0], OLD[1], "explorateur.nouveau.exe", r"sauvegarde\barre.lnk", r"sauvegarde\demarrer.lnk"] {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        let _ = std::fs::remove_dir(self.dir.join("sauvegarde"));
        if settings {
            let data = crate::settings::data_dir();
            for name in ["reglages.ini", "erreurs.txt", "fond.bin"] {
                let _ = std::fs::remove_file(data.join(name));
            }
            let _ = std::fs::remove_dir(&data);
        }
        // Un programme ne peut pas s'effacer lui-même : il le demande pour après sa fermeture.
        if std::fs::remove_file(self.exe()).is_err() && self.exe().is_file() {
            erase_later(&self.exe(), &self.dir)?;
        }
        let _ = std::fs::remove_dir(&self.dir);
        Ok(())
    }
}

/// Copie le programme ouvert dans `dir`, à la place de l'ancien s'il y en a un.
fn put_program(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let exe = dir.join(EXE);
    let current = std::env::current_exe()?;
    if current.canonicalize().ok() == exe.canonicalize().ok() {
        return Ok(());
    }
    // Copié à côté puis échangé : une coupure laisse l'ancien programme intact.
    let fresh = dir.join("explorateur.nouveau.exe");
    std::fs::copy(&current, &fresh)?;
    // La copie n'est plus un fichier « venu d'internet » : le téléchargement a déjà été accepté.
    let _ = std::fs::remove_file(dir.join("explorateur.nouveau.exe:Zone.Identifier"));
    // Un exe en cours d'utilisation peut être renommé, pas écrasé.
    let mut old = dir.join(OLD[0]);
    let had = exe.is_file();
    if had {
        let places = OLD.map(|name| dir.join(name));
        let free = places.iter().find(|p| std::fs::remove_file(p).is_ok() || !p.exists());
        old = free.unwrap_or(&places[0]).clone();
        std::fs::rename(&exe, &old)?;
    }
    std::fs::rename(&fresh, &exe).inspect_err(|_| {
        if had {
            let _ = std::fs::rename(&old, &exe);
        }
    })?;
    // Refusé si l'ancien tourne encore : il partira à la prochaine mise à jour.
    let _ = std::fs::remove_file(&old);
    Ok(())
}

pub fn is_active() -> bool {
    // À côté d'une version installée depuis le site, celle du Store ne parle que d'elle.
    let spot = Spot::here();
    if store().is_some() { spot.store_active(false) } else { spot.is_active() }
}

// ---------------------------------------------------------------- Microsoft Store
//
// Ce que cette version écrit dans le registre reste enfermé avec elle, et Microsoft lui a refusé
// le droit d'en sortir (règle 10.6.3, décembre 2026). Pour remplacer l'Explorateur Windows, elle
// demande donc à Windows d'importer un fichier de réglages lisible, livré dans le paquet : il pose
// sa propre question, et l'utilisateur décide.
//
// L'éditeur du Registre est lancé comme un programme ordinaire, sans droits d'administrateur : ces
// réglages n'en demandent pas, et c'est ainsi qu'il sort de l'enclos du paquet. Avec ces droits
// (la 2.3.1), c'est Windows qui le crée à notre place, et il le laisse dans l'enclos : l'import
// répondait « ajouté » et restait invisible du vrai Windows. Mesuré avec `examples/magasin.rs`.
//
// Cette version peut donc lire chez elle des commandes que Windows n'a pas. Quand elle en lit, elle
// fait confirmer par `reg.exe` : lancé d'ici, lui aussi lit le vrai registre.

/// Commande que Windows crée pour la version du Store, et retire avec elle.
const ALIAS: &str = r"\microsoft\windowsapps\explorateur.exe";
const TAKE: &str = "Ouvrir-les-dossiers-avec-Explorateur.reg";
const GIVE: &str = "Rendre-les-dossiers-a-Windows.reg";
/// Aucune fenêtre noire pour un programme en mode texte.
const NO_WINDOW: u32 = 0x0800_0000;

/// Ce que la version du Store lisait elle-même, et ce que le vrai Windows répondait alors.
static SEEN: Mutex<Option<(bool, bool)>> = Mutex::new(None);

/// Fait poser la question par Windows, puis attend la réponse. Rend l'état obtenu.
pub fn ask_windows(on: bool) -> io::Result<bool> {
    let spot = Spot::here();
    // Pas de vraie question sur le PC de développement, hors des essais qui ont leurs clés à part.
    if cfg!(debug_assertions) && spot.keys.is_empty() {
        return Ok(on);
    }
    let shipped = std::env::current_exe()?.with_file_name(if on { TAKE } else { GIVE });
    let file = if spot.keys.is_empty() { shipped.clone() } else { spot.aimed(&shipped)? };
    if !file.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    // « RunAsInvoker » : avec les droits de l'utilisateur, sans en demander d'autres.
    let asked = Command::new(windows_tool("regedit.exe")).arg(&file).env("__COMPAT_LAYER", "RunAsInvoker").status();
    if file != shipped {
        let _ = std::fs::remove_file(&file);
    }
    asked?;
    refresh();
    Ok(spot.store_active(true))
}

impl Spot {
    /// Version du Store : le vrai Windows ouvre-t-il les dossiers avec elle ? `ask` : le lui redemander.
    fn store_active(&self, ask: bool) -> bool {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        settle(&mut seen, self.opens_with(ALIAS), ask, || self.windows_opens_with(ALIAS))
    }

    /// La lecture d'`opens_with`, refaite par `reg.exe`.
    fn windows_opens_with(&self, exe: &str) -> Option<bool> {
        let key = format!(r"HKCU\{}", self.key(&format!(r"{CLASSES}\Directory\shell\open\command")));
        let mut reg = Command::new(windows_tool(r"System32\reg.exe"));
        reg.args(["query", &key, "/ve"]).creation_flags(NO_WINDOW).stdin(Stdio::null()).stderr(Stdio::null());
        let said = reg.output().ok()?;
        // Clé absente : il répond 1, sans rien écrire.
        Some(said.status.success() && String::from_utf8_lossy(&said.stdout).to_lowercase().contains(exe))
    }

    /// Essais : copie d'un fichier de réglages qui vise les clés d'essai, jamais les vraies.
    fn aimed(&self, shipped: &Path) -> io::Result<PathBuf> {
        let name = shipped.file_name().unwrap_or_default().to_string_lossy();
        let to = std::env::temp_dir().join(format!("explorateur-essai-{name}"));
        std::fs::write(&to, aim(&std::fs::read(shipped)?, &self.keys))?;
        Ok(to)
    }
}

/// État à afficher. `own` : ce que cette version lit elle-même ; `seen` : sa lecture d'avant et la
/// réponse du vrai Windows à ce moment ; `real` interroge le vrai Windows, s'il veut bien répondre.
fn settle(seen: &mut Option<(bool, bool)>, own: bool, ask: bool, real: impl FnOnce() -> Option<bool>) -> bool {
    match *seen {
        Some((then, known)) if then == own && !ask => known,
        // Elle ne lit rien : Windows n'a rien non plus, inutile de lancer un programme.
        _ if !own && !ask => {
            *seen = None;
            false
        }
        _ => {
            let known = real().unwrap_or(own);
            *seen = Some((own, known));
            known
        }
    }
}

/// Tourne un fichier de réglages (UTF-16) vers les clés d'essai : `keys` se place devant chaque clé.
fn aim(file: &[u8], keys: &str) -> Vec<u8> {
    let wide: Vec<u16> = file.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let text = String::from_utf16_lossy(&wide).replace(r"HKEY_CURRENT_USER\", &format!(r"HKEY_CURRENT_USER\{keys}"));
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Un programme de Windows, par son chemin complet.
fn windows_tool(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join(name)
}

/// Nom de famille du paquet, si c'est la version du Store qui tourne.
pub fn store() -> Option<&'static str> {
    static STORE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let family = STORE.get_or_init(|| {
        if cfg!(debug_assertions)
            && let Ok(name) = std::env::var("EXPLORATEUR_MAGASIN")
        {
            return Some(name);
        }
        let mut len = 0;
        unsafe {
            // Hors d'un paquet, Windows répond autre chose que « place insuffisante ».
            if GetCurrentPackageFamilyName(&mut len, None) != ERROR_INSUFFICIENT_BUFFER {
                return None;
            }
            let mut name = vec![0u16; len as usize];
            let read = GetCurrentPackageFamilyName(&mut len, Some(PWSTR(name.as_mut_ptr())));
            (read == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&name).trim_end_matches('\0').to_owned())
        }
    });
    family.as_deref()
}

/// `AppData\Local` et `AppData\Roaming`, sans leurs sous-dossiers.
fn is_data_root(dir: &Path) -> bool {
    ["LOCALAPPDATA", "APPDATA"].iter().filter_map(std::env::var_os).any(|root| crate::places::same(Path::new(&root), dir))
}

/// Peut-on créer quelque chose dans ce dossier ? Ce que la version du Store crée directement dans
/// `AppData` part dans un coffre invisible des autres programmes, effacé avec elle.
pub fn may_create(dir: &Path) -> Result<(), String> {
    if store().is_some() && is_data_root(dir) {
        return Err("Windows ne laisse pas la version du Store écrire ici. Choisis un sous-dossier.".into());
    }
    Ok(())
}

/// Installe le programme s'il ne l'est pas, puis lui confie l'ouverture des dossiers.
pub fn enable() -> io::Result<()> {
    let spot = Spot::here();
    if store().is_some() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let choices = Choices { replace: true, desktop: spot.is_installed() && spot.choices().desktop };
    spot.install(choices, &mut |_, _| {})
}

pub fn restore() -> io::Result<()> {
    if store().is_some() { Ok(()) } else { Spot::here().restore() }
}

fn make_link(at: &Path, exe: &Path) -> io::Result<()> {
    // Depuis `--remplacer`, aucune fenêtre ne l'a encore fait.
    crate::images::start_com();
    let make = || -> windows::core::Result<()> {
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(exe))?;
            link.SetIconLocation(&HSTRING::from(exe), 0)?;
            link.SetDescription(&HSTRING::from("Explorateur de fichiers"))?;
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)
        }
    };
    make().map_err(|e| io::Error::other(e.message()))
}

/// Efface le programme dès qu'il est fermé, puis son dossier s'il est vide.
fn erase_later(exe: &Path, dir: &Path) -> io::Result<()> {
    let (e, d) = (exe.display(), dir.display());
    let script = format!("/d /c for /l %i in (1,1,60) do @(if exist \"{e}\" (del /f /q \"{e}\" & ping -n 2 127.0.0.1) else (rmdir \"{d}\" & exit))");
    let mut c = Command::new("cmd.exe");
    c.raw_arg(script).creation_flags(NO_WINDOW).current_dir(std::env::temp_dir());
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.spawn().map(drop)
}

/// Secours utilisable même si le programme ne démarre plus.
fn restore_script() -> String {
    let mut script = String::from("@echo off\r\n");
    for kind in KINDS {
        let shell = format!(r"HKCU\{CLASSES}\{kind}\shell");
        script += &format!("reg delete \"{shell}\\open\" /f\r\nreg delete \"{shell}\" /ve /f\r\n");
    }
    script += &format!("reg delete \"HKCU\\{CLASSES}\\{WIN_E}\" /f\r\n");
    for (saved, place) in PINS {
        script += &format!("if exist \"%~dp0sauvegarde\\{saved}\" copy /y \"%~dp0sauvegarde\\{saved}\" \"%APPDATA%\\{place}\"\r\n");
    }
    script += "echo L'Explorateur Windows est de nouveau celui par defaut.\r\npause\r\n";
    script
}

fn tell(what: windows::Win32::UI::Shell::SHCNE_ID, path: &Path) {
    let wide = HSTRING::from(path);
    unsafe { SHChangeNotify(what, SHCNF_PATHW, Some(wide.as_ptr().cast()), None) }
}

fn refresh() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_roots_only() {
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        assert!(is_data_root(&local) && is_data_root(&PathBuf::from(std::env::var_os("APPDATA").unwrap())));
        assert!(!is_data_root(&local.join("Temp")) && !is_data_root(local.parent().unwrap()));
        assert!(may_create(&local).is_ok());
    }

    /// Les fichiers livrés avec la version du Store disent bien ce que le programme attend.
    #[test]
    fn store_files() {
        let take = include_str!("../magasin/Ouvrir-les-dossiers-avec-Explorateur.reg").replace("\\\n  ", "");
        let give = include_str!("../magasin/Rendre-les-dossiers-a-Windows.reg");
        let mut found = Vec::new();
        for block in take.split("\n[").skip(1) {
            let (key, values) = block.split_once("]\n").unwrap();
            if let Some(hex) = values.lines().find_map(|l| l.strip_prefix("@=hex(2):")) {
                let bytes: Vec<u8> = hex.split(',').map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
                let wide: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
                found.push((key.to_owned(), String::from_utf16(&wide).unwrap()));
            }
        }
        let exe = r#""%LOCALAPPDATA%\Microsoft\WindowsApps\explorateur.exe""#;
        let root = format!(r"HKEY_CURRENT_USER\{CLASSES}");
        let folder = |kind: &str| (format!(r"{root}\{kind}\shell\open\command"), format!("{exe} \"%1\"\0"));
        assert_eq!(found, [folder("Directory"), folder("Drive"), (format!(r"{root}\{WIN_E}\shell\opennewwindow\command"), format!("{exe}\0"))]);
        assert!(exe.to_lowercase().contains(ALIAS));
        // Rendre retire tout ce qui a été ajouté.
        for kind in KINDS {
            assert!(take.contains(&format!("[{root}\\{kind}\\shell]\n@=\"open\"\n")));
            assert!(give.contains(&format!("[{root}\\{kind}\\shell]\n@=-\n\n[-{root}\\{kind}\\shell\\open]\n")));
        }
        assert!(give.contains(&format!("[-{root}\\{WIN_E}]")));
    }

    /// Pendant les essais, un fichier de réglages ne peut viser que les clés d'essai.
    #[test]
    fn trial_files_never_touch_real_keys() {
        let utf16 = |t: &str| -> Vec<u8> { "\u{FEFF}".encode_utf16().chain(t.encode_utf16()).flat_map(u16::to_le_bytes).collect() };
        for file in [include_str!("../magasin/Ouvrir-les-dossiers-avec-Explorateur.reg"), include_str!("../magasin/Rendre-les-dossiers-a-Windows.reg")] {
            let aimed = aim(&utf16(file), r"Software\Explorateur-essai\");
            let wide: Vec<u16> = aimed.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            let text = String::from_utf16(&wide).unwrap();
            assert!(text.starts_with("\u{FEFF}Windows Registry Editor Version 5.00"));
            let keys: Vec<&str> = text.lines().filter(|l| l.starts_with('[')).collect();
            assert_eq!(keys.len(), 5);
            assert!(keys.iter().all(|k| k.trim_start_matches(['[', '-']).starts_with(r"HKEY_CURRENT_USER\Software\Explorateur-essai\Software\Classes\")), "{keys:?}");
        }
    }

    /// Version du Store : ce qu'elle lit chez elle ne suffit pas, le vrai Windows a le dernier mot.
    #[test]
    fn windows_has_the_last_word() {
        let asked = std::cell::Cell::new(0);
        let windows = |says: Option<bool>| {
            asked.set(asked.get() + 1);
            says
        };
        let mut seen = None;
        // Rien chez elle : personne n'est dérangé.
        assert!(!settle(&mut seen, false, false, || windows(Some(true))));
        // Elle lit des commandes que Windows n'a pas (import de la 2.3.1, resté dans l'enclos).
        assert!(!settle(&mut seen, true, false, || windows(Some(false))));
        assert!(!settle(&mut seen, true, false, || windows(Some(true))), "une seule question tant que rien ne bouge");
        assert_eq!((asked.get(), seen), (1, Some((true, false))));
        // Après un vrai import, la question est reposée.
        assert!(settle(&mut seen, true, true, || windows(Some(true))));
        assert!(settle(&mut seen, true, false, || windows(Some(false))));
        // Place rendue pour de bon, alors qu'elle lit toujours ses vieilles commandes.
        assert!(!settle(&mut seen, true, true, || windows(Some(false))));
        assert_eq!(asked.get(), 3);
        // Windows ne répond pas : elle se fie à sa propre lecture.
        assert!(settle(&mut seen, true, true, || windows(None)));
        // Plus rien chez elle : tout est oublié, et la prochaine lecture reposera la question.
        assert!(!settle(&mut seen, false, false, || windows(Some(true))));
        assert_eq!(seen, None);
    }

    /// `reg.exe` lit la même clé que le programme, clés d'essai comprises.
    #[test]
    fn windows_reads_the_same_key() {
        let root = std::env::temp_dir().join(format!("explorateur-lecture-{}", std::process::id()));
        let spot = Spot::under(&root, &format!("lecture-{}", std::process::id()));
        assert_eq!(spot.windows_opens_with(ALIAS), Some(false), "clé absente");
        let command = spot.create(&format!(r"{CLASSES}\Directory\shell\open\command")).unwrap();
        command.set_value("", &r#""C:\Ailleurs\explorateur.exe" "%1""#).unwrap();
        assert_eq!(spot.windows_opens_with(ALIAS), Some(false), "un autre programme");
        command.set_value("", &r#""%LOCALAPPDATA%\Microsoft\WindowsApps\explorateur.exe" "%1""#).unwrap();
        assert_eq!(spot.windows_opens_with(ALIAS), Some(true));
        assert!(spot.opens_with(ALIAS));
        RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(spot.keys.trim_end_matches('\\')).unwrap();
    }

    /// Tout se passe dans un dossier temporaire et une clé à part.
    #[test]
    fn install_update_remove() {
        let id = std::process::id().to_string();
        let root = std::env::temp_dir().join(format!("explorateur-installation-{id}"));
        let spot = Spot::under(&root, &id);
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let read = |path: &str, name: &str| user.open_subkey(spot.key(path)).and_then(|k| k.get_value::<String, _>(name)).ok();
        let bar = spot.appdata.join(PINS[0].1);
        std::fs::create_dir_all(bar.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&spot.desktop).unwrap();
        std::fs::write(&bar, "épingle de Windows").unwrap();
        // Un autre logiciel avait déjà choisi comment ouvrir les dossiers.
        spot.create(r"Software\Classes\Directory\shell").unwrap().set_value("", &"autre").unwrap();

        assert_eq!(spot.choices(), Choices { replace: false, desktop: true });
        let mut steps = Vec::new();
        spot.install(Choices { replace: false, desktop: true }, &mut |r, _| steps.push(r)).unwrap();
        assert!(steps.is_sorted() && steps.last() == Some(&1.0));
        assert!(spot.is_installed() && !spot.is_active());
        assert_eq!(crate::shell::link_target(&spot.desktop.join("Explorateur.lnk")), Some(spot.exe()));
        assert!(spot.appdata.join(MENU).is_file());
        assert_eq!(read(UNINSTALL, "DisplayVersion").as_deref(), Some(VERSION));
        assert_eq!(std::fs::read(&bar).unwrap(), "épingle de Windows".as_bytes());

        // Mise à jour, avec d'autres choix. Deux fois : la sauvegarde de l'épingle doit rester l'originale.
        for _ in 0..2 {
            spot.install(Choices { replace: true, desktop: false }, &mut |_, _| {}).unwrap();
        }
        assert!(spot.is_active() && !spot.desktop.join("Explorateur.lnk").exists());
        assert_eq!(spot.choices(), Choices { replace: true, desktop: false });
        assert_eq!(read(r"Software\Classes\Directory\shell", "").as_deref(), Some("open"));
        assert_eq!(crate::shell::link_target(&bar), Some(spot.exe()));

        // Un fichier étranger dans le dossier survit à la désinstallation.
        std::fs::write(spot.dir.join("à moi.txt"), "x").unwrap();
        spot.uninstall(false).unwrap();
        assert!(!spot.is_installed() && !spot.is_active());
        assert_eq!(read(r"Software\Classes\Directory\shell", "").as_deref(), Some("autre"));
        assert_eq!(read(UNINSTALL, "DisplayName"), None);
        assert_eq!(std::fs::read(&bar).unwrap(), "épingle de Windows".as_bytes());
        assert!(!spot.appdata.join(MENU).exists());
        let left: Vec<_> = std::fs::read_dir(&spot.dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["à moi.txt"]);

        user.delete_subkey_all(spot.keys.trim_end_matches('\\')).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
