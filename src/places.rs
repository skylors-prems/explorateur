//! Emplacements : disques, coffres et dossiers en ligne (NordLocker…), dossiers personnels.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
    FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::{GUID, HSTRING};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveKind {
    Fixed,
    Usb,
    Network,
    Disc,
    /// Coffre chiffré déclaré auprès de Windows (NordLocker…).
    Vault,
    /// Dossier synchronisé (OneDrive, Dropbox…).
    Cloud,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Drive {
    pub path: PathBuf,
    pub name: String,
    pub letter: Option<char>,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
    /// Programme dont l'icône représente l'emplacement.
    pub icon: Option<PathBuf>,
}

impl Drive {
    /// Disque où Windows est installé.
    pub fn is_system(&self) -> bool {
        self.letter.is_some_and(|l| std::env::var("SystemDrive").is_ok_and(|s| s.starts_with(l)))
    }

    /// Coffre ou dossier synchronisé : pas un vrai disque.
    pub fn online(&self) -> bool {
        matches!(self.kind, DriveKind::Vault | DriveKind::Cloud)
    }

    pub fn used(&self) -> f32 {
        if self.total == 0 { 0.0 } else { 1.0 - self.free as f32 / self.total as f32 }
    }

    pub fn title(&self) -> String {
        match self.letter {
            Some(l) => format!("{} ({l}:)", self.name),
            None => self.name.clone(),
        }
    }
}

pub fn letters() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i) as char).collect()
}

/// Disques et coffres. Chaque disque est interrogé à part : celui qui dort, ou un réseau
/// absent, ne retarde pas les autres. `early` reçoit une liste provisoire s'ils tardent.
pub fn drives(early: impl FnOnce(Vec<Drive>)) -> Vec<Drive> {
    let letters = letters();
    let (tx, rx) = channel();
    for &l in &letters {
        let tx = tx.clone();
        std::thread::spawn(move || tx.send(vec![drive(l)]));
    }
    std::thread::spawn(move || tx.send(vaults()));
    let mut found: Vec<Drive> = Vec::new();
    let complete = |found: &[Drive]| {
        let mut all: Vec<Drive> = letters.iter().map(|&l| found.iter().find(|d| d.letter == Some(l)).cloned().unwrap_or_else(|| asleep(l))).collect();
        all.extend(found.iter().filter(|d| d.letter.is_none()).cloned());
        all
    };
    let end = Instant::now() + Duration::from_millis(60);
    loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(d) => found.extend(d),
            Err(RecvTimeoutError::Timeout) => {
                early(complete(&found));
                found.extend(rx.iter().flatten());
                break;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    complete(&found)
}

/// Disque qui n'a pas encore répondu.
fn asleep(letter: char) -> Drive {
    Drive { path: format!("{letter}:\\").into(), name: "Disque".into(), letter: Some(letter), kind: DriveKind::Fixed, total: 0, free: 0, icon: None }
}

fn drive(letter: char) -> Drive {
    let root = format!("{letter}:\\");
    let wide = HSTRING::from(&root);
    let mut label = [0u16; 261];
    let (mut total, mut free) = (0u64, 0u64);
    let kind = unsafe {
        let _ = GetVolumeInformationW(&wide, Some(&mut label), None, None, None, None);
        let _ = GetDiskFreeSpaceExW(&wide, None, Some(&mut total), Some(&mut free));
        match GetDriveTypeW(&wide) {
            2 => DriveKind::Usb,
            4 => DriveKind::Network,
            5 => DriveKind::Disc,
            _ => DriveKind::Fixed,
        }
    };
    let len = label.iter().position(|&c| c == 0).unwrap_or(0);
    let mut name = String::from_utf16_lossy(&label[..len]);
    if name.is_empty() {
        name = match kind {
            DriveKind::Usb => "Clé USB",
            DriveKind::Network => "Disque réseau",
            DriveKind::Disc => "Lecteur CD/DVD",
            _ => "Disque local",
        }
        .into();
    }
    Drive { path: root.into(), name, letter: Some(letter), kind, total, free, icon: None }
}

/// Un coffre s'annonce par son nom ; le reste est un dossier synchronisé.
fn is_vault(name: &str) -> bool {
    let name = name.to_lowercase();
    ["lock", "vault", "crypt", "coffre", "cipher"].iter().any(|w| name.contains(w))
}

/// Emplacements que des logiciels ajoutent au volet de l'Explorateur, comme NordLocker.
fn vaults() -> Vec<Drive> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(spaces) = user.open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Desktop\NameSpace") else {
        return Vec::new();
    };
    spaces
        .enum_keys()
        .flatten()
        .filter_map(|id| {
            let class = user.open_subkey(format!(r"Software\Classes\CLSID\{id}")).ok()?;
            let bag = class.open_subkey(r"Instance\InitPropertyBag").ok()?;
            let target: String = bag.get_value("TargetFolderPath").ok()?;
            let path = PathBuf::from(expand(&target));
            if !path.is_dir() {
                return None;
            }
            let icon = class.open_subkey("DefaultIcon").and_then(|k| k.get_value::<String, _>("")).ok();
            let icon = icon.map(|i| i.rsplit_once(',').map_or(i.clone(), |(file, _)| file.trim_matches('"').to_owned()));
            let name = class.get_value::<String, _>("").ok().filter(|n| !n.is_empty())?;
            let kind = if is_vault(&name) { DriveKind::Vault } else { DriveKind::Cloud };
            Some(Drive {
                path,
                name,
                letter: None,
                kind,
                total: 0,
                free: 0,
                icon: icon.map(|i| PathBuf::from(expand(&i))).filter(|p| p.is_file()),
            })
        })
        .collect()
}

/// Remplace `%VARIABLE%` par sa valeur.
pub fn expand(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(a) = rest.find('%') {
        let Some(b) = rest[a + 1..].find('%') else { break };
        out.push_str(&rest[..a]);
        let name = &rest[a + 1..a + 1 + b];
        match std::env::var(name) {
            Ok(v) => out.push_str(&v),
            Err(_) => out.push_str(&rest[a..a + b + 2]),
        }
        rest = &rest[a + b + 2..];
    }
    out + rest
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Known {
    Home,
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Videos,
    Music,
}

impl Known {
    pub const ALL: [Known; 7] = [
        Known::Home,
        Known::Desktop,
        Known::Downloads,
        Known::Documents,
        Known::Pictures,
        Known::Videos,
        Known::Music,
    ];

    fn id(self) -> GUID {
        match self {
            Known::Home => FOLDERID_Profile,
            Known::Desktop => FOLDERID_Desktop,
            Known::Downloads => FOLDERID_Downloads,
            Known::Documents => FOLDERID_Documents,
            Known::Pictures => FOLDERID_Pictures,
            Known::Videos => FOLDERID_Videos,
            Known::Music => FOLDERID_Music,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Known::Home => "Dossier personnel",
            Known::Desktop => "Bureau",
            Known::Downloads => "Téléchargements",
            Known::Documents => "Documents",
            Known::Pictures => "Images",
            Known::Videos => "Vidéos",
            Known::Music => "Musique",
        }
    }

    pub fn glyph(self) -> char {
        match self {
            Known::Home => '\u{E77B}',
            Known::Desktop => '\u{E7F4}',
            Known::Downloads => '\u{E896}',
            Known::Documents => '\u{E8A5}',
            Known::Pictures => '\u{E8B9}',
            Known::Videos => '\u{E714}',
            Known::Music => '\u{E8D6}',
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Known::Home => 0x8C9BB5,
            Known::Desktop => 0x38BDF8,
            Known::Downloads => 0x34C98E,
            Known::Documents => 0x5B9DFF,
            Known::Pictures => 0x2FC6D0,
            Known::Videos => 0xA974FF,
            Known::Music => 0xFF6FA8,
        }
    }

    /// Emplacement réel : ces dossiers ont pu être déplacés (OneDrive, autre disque).
    pub fn path(self) -> Option<PathBuf> {
        unsafe {
            let p = SHGetKnownFolderPath(&self.id(), KF_FLAG_DEFAULT, None).ok()?;
            let path = p.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(p.0.cast()));
            path.filter(|p| p.is_dir())
        }
    }
}

pub fn known_folders() -> Vec<(Known, PathBuf)> {
    Known::ALL.into_iter().filter_map(|k| Some((k, k.path()?))).collect()
}

/// Même emplacement, sans tenir compte des majuscules ni de la barre finale.
pub fn same(a: &Path, b: &Path) -> bool {
    let clean = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    clean(a) == clean(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drives_and_folders() {
        let all = drives(|_| {});
        let c = all.iter().find(|d| d.letter == Some('C')).unwrap();
        assert!(c.total > 0 && c.used() > 0.0 && c.used() < 1.0 && c.kind == DriveKind::Fixed);
        assert!(known_folders().iter().any(|(k, _)| *k == Known::Desktop));
        for v in all.iter().filter(|d| d.kind == DriveKind::Vault) {
            println!("coffre : {} icône={}", v.name, v.icon.is_some());
        }
    }

    #[test]
    fn variables_and_comparison() {
        assert_eq!(expand("a%PAS_LA_DU_TOUT%b"), "a%PAS_LA_DU_TOUT%b");
        assert!(expand(r"%SystemRoot%\x").to_lowercase().ends_with(r"windows\x"));
        assert!(same(Path::new("c:\\"), Path::new("C:")) && !same(Path::new("C:\\a"), Path::new("C:\\b")));
    }
}
