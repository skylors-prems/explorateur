//! Installation pour l'utilisateur courant, sans droits d'administrateur : programme,
//! raccourcis, désinstallation, et remplacement de l'Explorateur Windows si on le demande.
//! Rien n'est supprimé de Windows : `restore` retire les clés ajoutées.

use crate::places::Known;
use std::io;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
use windows::Win32::Storage::Packaging::Appx::{GetCurrentPackageFamilyName, GetPackagesByPackageFamily};
use windows::Win32::System::Com::{CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoAllowSetForegroundWindow, CoCreateInstance, IPersistFile};
use windows::Win32::UI::Shell::{
    AO_NONE, ApplicationActivationManager, IApplicationActivationManager, IShellLinkW, SHCNE_ASSOCCHANGED, SHCNE_CREATE, SHCNE_DELETE, SHCNF_IDLIST, SHCNF_PATHW, SHChangeNotify, ShellLink,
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
    /// Version du Microsoft Store : dossier du relais, hors du paquet.
    relay: PathBuf,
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
        Spot { dir: var("LOCALAPPDATA").join(r"Programs\Explorateur"), relay: var("LOCALAPPDATA").join("ExplorateurRelais"), appdata, desktop, keys: String::new() }
    }

    /// Installation d'essai, entièrement contenue dans `root` et dans une clé à part.
    fn under(root: &Path, name: &str) -> Spot {
        Spot { dir: root.join("programme"), relay: root.join("relais"), appdata: root.join("appdata"), desktop: root.join("bureau"), keys: format!(r"Software\Explorateur-{name}\") }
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

    pub fn is_active(&self) -> bool {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(self.key(&format!(r"{CLASSES}\Directory\shell\open\command")))
            .and_then(|k| k.get_value::<String, _>(""))
            .is_ok_and(|c| c.to_lowercase().contains("explorateur.exe"))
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
            self.register(&self.exe(), "")?;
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

    /// Fait ouvrir les dossiers par `exe`, avec `first` devant leur nom.
    fn register(&self, exe: &Path, first: &str) -> io::Result<()> {
        let classes = self.create(CLASSES)?;
        let own = self.create(OWN)?;
        let command = format!("\"{}\" {first}\"%1\"", exe.display());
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
        key.set_value("", &format!("\"{}\" {first}", exe.display()).trim_end())?;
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
    Spot::here().is_active()
}

// ---------------------------------------------------------------- Microsoft Store
//
// Windows installe et enlève seul la version du Store, sans la prévenir : si les dossiers lui
// étaient confiés directement, ils ne s'ouvriraient plus une fois désinstallée. Un relais posé
// hors du paquet les reçoit donc. Il réveille l'application, ou rend sa place à l'Explorateur
// Windows si elle n'est plus là.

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

/// Ce paquet est-il encore installé ? En cas de doute, oui.
fn is_there(family: &str) -> bool {
    let (mut count, mut len) = (0, 0);
    let answer = unsafe { GetPackagesByPackageFamily(&HSTRING::from(family), &mut count, None, &mut len, None) };
    answer != ERROR_SUCCESS || count > 0
}

/// Ouvre l'application du Store sur `target`.
fn wake_store(family: &str, target: Option<&Path>) -> windows::core::Result<()> {
    crate::images::start_com();
    let args = target.map_or(String::new(), |p| format!("\"{}\"", p.display()));
    unsafe {
        let manager: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_ALL)?;
        let _ = CoAllowSetForegroundWindow(&manager, None);
        manager.ActivateApplication(&HSTRING::from(format!("{family}!Explorateur")), &HSTRING::from(args), AO_NONE)?;
    }
    Ok(())
}

/// Travail du relais. `false` : c'est à l'Explorateur Windows d'ouvrir.
pub fn relay(family: &str, target: Option<&Path>) -> bool {
    if is_there(family) {
        return wake_store(family, target).inspect_err(|e| crate::log(&format!("version du Store : {e}"))).is_ok();
    }
    if let Err(e) = Spot::here().retire_relay() {
        crate::log(&format!("relais : {e}"));
    }
    false
}

impl Spot {
    fn enable_relay(&self, family: &str) -> io::Result<()> {
        put_program(&self.relay)?;
        self.register(&self.relay.join(EXE), &format!("--relais {family} "))
    }

    /// Tout remettre comme avant, et enlever le relais.
    fn retire_relay(&self) -> io::Result<()> {
        self.restore()?;
        ignore_missing(RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(self.key(OWN)))?;
        for name in OLD {
            let _ = std::fs::remove_file(self.relay.join(name));
        }
        let exe = self.relay.join(EXE);
        if std::fs::remove_file(&exe).is_err() && exe.is_file() {
            return erase_later(&exe, &self.relay);
        }
        let _ = std::fs::remove_dir(&self.relay);
        Ok(())
    }
}

/// Après une mise à jour par le Store, le relais suit.
pub fn renew_relay() {
    if store().is_none() {
        return;
    }
    let dir = Spot::here().relay;
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    let (Some(old), Ok(me)) = (size(&dir.join(EXE)), std::env::current_exe()) else { return };
    if Some(old) != size(&me)
        && let Err(e) = put_program(&dir)
    {
        crate::log(&format!("relais : {e}"));
    }
}

/// Installe le programme s'il ne l'est pas, puis lui confie l'ouverture des dossiers.
pub fn enable() -> io::Result<()> {
    let spot = Spot::here();
    if let Some(family) = store() {
        return spot.enable_relay(family);
    }
    let choices = Choices { replace: true, desktop: spot.is_installed() && spot.choices().desktop };
    spot.install(choices, &mut |_, _| {})
}

pub fn restore() -> io::Result<()> {
    if store().is_some() { Spot::here().retire_relay() } else { Spot::here().restore() }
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
    use std::os::windows::process::CommandExt;
    let (e, d) = (exe.display(), dir.display());
    let script = format!("/d /c for /l %i in (1,1,60) do @(if exist \"{e}\" (del /f /q \"{e}\" & ping -n 2 127.0.0.1) else (rmdir \"{d}\" & exit))");
    let mut c = std::process::Command::new("cmd.exe");
    c.raw_arg(script).creation_flags(0x0800_0000).current_dir(std::env::temp_dir());
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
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

    /// Version du Store : les dossiers passent par le relais, qui s'efface quand elle disparaît.
    #[test]
    fn store_relay_gives_folders_back() {
        let id = format!("relais-{}", std::process::id());
        let root = std::env::temp_dir().join(format!("explorateur-{id}"));
        let spot = Spot::under(&root, &id);
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let read = |path: &str| user.open_subkey(spot.key(path)).and_then(|k| k.get_value::<String, _>("")).ok();
        spot.create(r"Software\Classes\Directory\shell").unwrap().set_value("", &"autre").unwrap();

        spot.enable_relay("Essai.Explorateur_abc").unwrap();
        let exe = spot.relay.join(EXE);
        assert!(spot.is_active() && exe.is_file());
        assert_eq!(read(r"Software\Classes\Directory\shell\open\command").unwrap(), format!("\"{}\" --relais Essai.Explorateur_abc \"%1\"", exe.display()));
        assert_eq!(read(&format!(r"{CLASSES}\{WIN_E}\shell\opennewwindow\command")).unwrap(), format!("\"{}\" --relais Essai.Explorateur_abc", exe.display()));

        assert!(!is_there("Essai.Explorateur_8wekyb3d8bbwe"));
        assert!(is_there("Microsoft.Windows.ShellExperienceHost_cw5n1h2txyewy"));
        spot.retire_relay().unwrap();
        assert!(!spot.is_active() && !spot.relay.exists());
        assert_eq!(read(r"Software\Classes\Directory\shell").as_deref(), Some("autre"));

        user.delete_subkey_all(spot.keys.trim_end_matches('\\')).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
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
