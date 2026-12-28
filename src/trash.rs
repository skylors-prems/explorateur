//! Corbeille de Windows, lue directement : contenu, restauration, vidage.
//!
//! Chaque élément supprimé y est un couple `$Rxxxx` (le contenu) et `$Ixxxx`
//! (nom d'origine, taille et date de suppression).

use crate::disk::{self, Buffer};
use crate::integration::may_create;
use crate::places::same;
use std::io;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{
    SHCNE_UPDATEDIR, SHCNF_PATHW, SHChangeNotify, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
    SHEmptyRecycleBinW,
};
use windows::core::PWSTR;

#[derive(Clone, Debug)]
pub struct Trashed {
    /// Contenu, dans la corbeille.
    pub stored: PathBuf,
    /// Où il se trouvait.
    pub origin: PathBuf,
    pub size: u64,
    pub deleted: i64,
    pub is_dir: bool,
}

impl Trashed {
    fn record(&self) -> PathBuf {
        let name = self.stored.file_name().unwrap_or_default().to_string_lossy();
        self.stored.with_file_name(name.replacen("$R", "$I", 1))
    }
}

/// Identifiant de l'utilisateur : chacun a sa corbeille sur chaque disque.
fn user_id() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut data = vec![0u64; 64];
        let mut len = 0;
        let read = GetTokenInformation(token, TokenUser, Some(data.as_mut_ptr().cast()), 512, &mut len);
        let _ = CloseHandle(token);
        read.ok()?;
        let user = &*data.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let id = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        id
    }
}

fn parse(record: &[u8]) -> Option<(u64, i64, PathBuf)> {
    let int = |at: usize| Some(i64::from_le_bytes(record.get(at..at + 8)?.try_into().ok()?));
    let (version, size, deleted) = (int(0)?, int(8)?, int(16)?);
    // Avant Windows 10, le nom occupait une place fixe, sans longueur.
    let name = if version >= 2 { record.get(28..)? } else { record.get(24..)? };
    let wide: Vec<u16> =
        name.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&c| c != 0).collect();
    (!wide.is_empty()).then(|| (size as u64, deleted, disk::from_wide(&wide)))
}

pub fn list(roots: &[PathBuf]) -> Vec<Trashed> {
    let Some(id) = user_id() else { return Vec::new() };
    let mut found = Vec::new();
    let mut buffer = Buffer::default();
    for root in roots {
        let dir = root.join("$Recycle.Bin").join(&id);
        let mut stored = Vec::new();
        let _ = disk::read_dir(&dir, &mut buffer, &mut |e| {
            if e.name.starts_with(&[b'$' as u16, b'R' as u16]) {
                stored.push((disk::from_wide(e.name), e.is_dir()));
            }
            true
        });
        for (name, is_dir) in stored {
            let mut item = Trashed { stored: dir.join(name), origin: PathBuf::new(), size: 0, deleted: 0, is_dir };
            if let Some((size, deleted, origin)) = std::fs::read(item.record()).ok().and_then(|r| parse(&r)) {
                (item.size, item.deleted, item.origin) = (size, deleted, origin);
                found.push(item);
            }
        }
    }
    found.sort_by_key(|t| std::cmp::Reverse(t.deleted));
    found
}

/// Remet un élément à sa place. Si elle est prise, il revient sous un nouveau nom.
pub fn restore(item: &Trashed) -> io::Result<PathBuf> {
    let parent = item.origin.parent().ok_or(io::ErrorKind::InvalidInput)?;
    may_create(parent).map_err(io::Error::other)?;
    std::fs::create_dir_all(parent)?;
    let name = item.origin.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let target = free_name(parent, &name, item.is_dir);
    std::fs::rename(&item.stored, &target)?;
    let _ = std::fs::remove_file(item.record());
    refresh_icon(item);
    Ok(target)
}

/// Retrouve les éléments qui viennent d'être supprimés, pour annuler.
pub fn find(roots: &[PathBuf], origins: &[PathBuf]) -> Vec<Trashed> {
    let all = list(roots);
    // La liste est triée du plus récent au plus ancien : le premier trouvé est le bon.
    origins.iter().filter_map(|o| all.iter().find(|t| same(&t.origin, o)).cloned()).collect()
}

/// Supprime définitivement un élément de la corbeille.
pub fn purge(item: &Trashed) -> io::Result<()> {
    if item.is_dir { std::fs::remove_dir_all(&item.stored)? } else { std::fs::remove_file(&item.stored)? }
    let _ = std::fs::remove_file(item.record());
    refresh_icon(item);
    Ok(())
}

pub fn empty() -> Result<(), String> {
    unsafe {
        SHEmptyRecycleBinW(None, None, SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND)
            .map_err(|e| e.message())
    }
}

/// Prévient Windows, pour que l'icône du Bureau se vide ou se remplisse.
fn refresh_icon(item: &Trashed) {
    let dir = disk::wide(item.stored.parent().unwrap_or(&item.stored));
    unsafe { SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW, Some(dir.as_ptr().cast()), None) };
}

/// Chemin libre dans `dir` : « nom.ext », puis « nom (2).ext », etc.
pub fn free_name(dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let first = dir.join(name);
    if first.symlink_metadata().is_err() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => name.split_at(i),
        _ => (name, ""),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| p.symlink_metadata().is_err())
        .expect("un nom libre existe toujours")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_record() {
        let mut r = Vec::new();
        r.extend(2i64.to_le_bytes());
        r.extend(1234i64.to_le_bytes());
        r.extend(99i64.to_le_bytes());
        r.extend(9u32.to_le_bytes());
        r.extend("C:\\é.txt\0".encode_utf16().flat_map(|c| c.to_le_bytes()));
        assert_eq!(parse(&r), Some((1234, 99, PathBuf::from("C:\\é.txt"))));
        assert_eq!(parse(&r[..20]), None);
    }

    #[test]
    fn free_names() {
        let d = std::env::temp_dir().join(format!("explo-nom-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.tar.gz"), "").unwrap();
        assert_eq!(free_name(&d, "a.tar.gz", false).file_name().unwrap(), "a.tar (2).gz");
        assert_eq!(free_name(&d, "b", true).file_name().unwrap(), "b");
        std::fs::remove_dir_all(d).unwrap();
        assert!(user_id().is_some_and(|i| i.starts_with("S-1-")));
    }
}
