//! Décompression des .zip sur plusieurs fils, avec avancement, pause et contrôle de chaque
//! fichier. Les zip inhabituels sont rendus à l'appelant, qui les confie à l'outil de Windows.

use crate::ops::{self, Progress};
use crate::{disk, format, transfer, trash};
use flate2::{Crc, Decompress, FlushDecompress, Status};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::fs::File;
use std::io::{self, Write};
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Globalization::{CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
use windows::Win32::Storage::FileSystem::LocalFileTimeToFileTime;
use windows::Win32::System::WindowsProgramming::DosDateTimeToFileTime;

pub enum Failure {
    /// Compression rare ou structure inattendue.
    Unusual,
    Message(String),
}

#[derive(Debug)]
struct Entry {
    path: PathBuf,
    dir: bool,
    stored: bool,
    at: u64,
    packed: u64,
    size: u64,
    crc: u32,
    /// Date et heure au format MS-DOS.
    time: (u16, u16),
}

/// Extensions pour lesquelles Windows se méfie de ce qui vient d'Internet.
const RISKY: &str = " exe msi msix appx bat cmd com scr pif ps1 vbs vbe js jse wsf hta cpl lnk url reg jar dll sys iso img vhd vhdx \
    doc docx docm dot dotm xls xlsx xlsm xlsb xll ppt pptx pptm rtf pdf chm one zip rar 7z cab gz ";

/// Extrait l'archive dans un nouveau dossier à côté d'elle. Retourne ce dossier, et la première
/// erreur s'il manque des fichiers.
pub fn extract(archive: &Path, stem: &str, progress: &Progress) -> Result<(PathBuf, Option<String>), Failure> {
    let file = File::open(archive).map_err(|e| Failure::Message(crate::tasks::explain(&e)))?;
    let mut entries = list(&file)?;
    // « projet.zip » qui contient « projet\… » : pas de dossier en double.
    let doubled = |e: &Entry| {
        let mut parts = e.path.components();
        parts.next().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(stem)) && (e.dir || parts.next().is_some())
    };
    if !entries.is_empty() && entries.iter().all(doubled) {
        for e in &mut entries {
            e.path = e.path.components().skip(1).collect();
        }
        entries.retain(|e| !e.path.as_os_str().is_empty());
    }

    let parent = archive.parent().unwrap_or(Path::new(""));
    let size: u64 = entries.iter().map(|e| e.size).sum();
    if let Some(missing) = transfer::free_space(parent).and_then(|f| size.checked_sub(f)).filter(|m| *m > 0) {
        return Err(Failure::Message(format!("il manque {} sur le disque", format::size(missing))));
    }
    progress.total.fetch_add(size, Ordering::Relaxed);
    progress.items_total.fetch_add(entries.len() as u64, Ordering::Relaxed);

    let root = trash::free_name(parent, stem, true);
    let mut dirs = BTreeSet::from([root.clone()]);
    let mut given = HashSet::new();
    let mut todo = Vec::new();
    for e in entries {
        let mut to = root.join(&e.path);
        dirs.extend(to.ancestors().skip(!e.dir as usize).take_while(|p| *p != root).map(Path::to_path_buf));
        if e.dir {
            continue;
        }
        // Deux noms qui ne diffèrent que par les majuscules sont le même fichier pour Windows.
        let mut n = 1;
        while !given.insert(to.to_string_lossy().to_lowercase()) {
            n += 1;
            let name = e.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            to = root.join(&e.path).with_file_name(format!("({n}) {name}"));
        }
        todo.push((to, e));
    }
    for d in &dirs {
        match std::fs::create_dir(d) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists || *d == root => {
                transfer::sweep(dirs.into_iter().collect());
                return Err(Failure::Message(crate::tasks::explain(&e)));
            }
            _ => {}
        }
    }

    // Les plus gros d'abord : les fils finissent ensemble.
    todo.sort_by_key(|(_, e)| e.size);
    let zone = std::fs::read(format!("{}:Zone.Identifier", archive.display())).ok();
    let (stop, error) = (AtomicBool::new(false), Mutex::new(None));
    let threads = transfer::threads([archive].into_iter());
    // Un accès par fil : sur un seul, Windows mettrait les lectures en file.
    let sources: io::Result<Vec<File>> = (0..threads).map(|_| File::open(archive)).collect();
    let sources = sources.map_err(|e| Failure::Message(crate::tasks::explain(&e)))?;
    disk::pool(todo, threads, &stop, |id, (to, e), _, _| {
        if !progress.breathe() {
            stop.store(true, Ordering::Relaxed);
            return;
        }
        progress.set_current(to.file_name().unwrap_or_default().to_string_lossy().into_owned());
        let done = unpack(&sources[id], &e, &to, zone.as_deref(), progress);
        progress.items.fetch_add(1, Ordering::Relaxed);
        if let Err(problem) = done
            && !progress.is_cancelled()
        {
            let full = problem.kind() == io::ErrorKind::StorageFull;
            stop.fetch_or(full, Ordering::Relaxed);
            error.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(format!("{} : {problem}", e.path.display()));
        }
    });
    Ok((root, error.into_inner().unwrap_or_else(|e| e.into_inner())))
}

fn broken() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "abîmé dans l'archive")
}

struct Tools {
    input: Vec<u8>,
    output: Vec<u8>,
    inflate: Decompress,
}

thread_local! {
    static TOOLS: RefCell<Tools> = RefCell::new(Tools { input: vec![0; 128 << 10], output: vec![0; 256 << 10], inflate: Decompress::new(false) });
}

/// Extrait un fichier et le contrôle. En cas d'échec, il n'en reste rien.
fn unpack(archive: &File, e: &Entry, to: &Path, zone: Option<&[u8]>, progress: &Progress) -> io::Result<()> {
    let mut head = [0; 30];
    read_at(archive, e.at, &mut head)?;
    if !head.starts_with(b"PK\x03\x04") {
        return Err(broken());
    }
    let start = e.at + 30 + num(&head, 26, 2).unwrap_or(0) + num(&head, 28, 2).unwrap_or(0);
    let mut file = File::options().write(true).create_new(true).open(to)?;
    let mut written = 0;
    let result = TOOLS.with_borrow_mut(|t| inflate(archive, e, start, &mut file, t, &mut written, progress)).and_then(|()| {
        let ext = to.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        if let Some(zone) = zone
            && RISKY.contains(&format!(" {ext} "))
        {
            // Garde la marque « vient d'Internet », pour que Windows continue de prévenir.
            let _ = std::fs::write(format!("{}:Zone.Identifier", to.display()), zone);
        }
        if let Some(t) = when(e.time) {
            let _ = file.set_modified(t);
        }
        Ok(())
    });
    if result.is_err() {
        drop(file);
        let _ = std::fs::remove_file(to);
        progress.done.fetch_sub(written, Ordering::Relaxed);
    }
    result
}

fn inflate(archive: &File, e: &Entry, mut at: u64, file: &mut File, t: &mut Tools, written: &mut u64, progress: &Progress) -> io::Result<()> {
    let (mut left, mut pos, mut len) = (e.packed, 0, 0);
    let mut crc = Crc::new();
    t.inflate.reset(false);
    while e.size > 0 {
        if !progress.breathe() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if pos == len && left > 0 {
            len = left.min(t.input.len() as u64) as usize;
            read_at(archive, at, &mut t.input[..len])?;
            (at, left, pos) = (at + len as u64, left - len as u64, 0);
        }
        let (chunk, end) = if e.stored {
            let chunk = &t.input[pos..len];
            pos = len;
            (chunk, left == 0)
        } else {
            let before = (t.inflate.total_in(), t.inflate.total_out());
            let state = t.inflate.decompress(&t.input[pos..len], &mut t.output, FlushDecompress::None).map_err(|_| broken())?;
            let (read, made) = ((t.inflate.total_in() - before.0) as usize, (t.inflate.total_out() - before.1) as usize);
            pos += read;
            if read == 0 && made == 0 && state != Status::StreamEnd && left == 0 {
                return Err(broken());
            }
            (&t.output[..made], state == Status::StreamEnd)
        };
        // Plus gros qu'annoncé : une archive piégée remplirait le disque.
        if *written + chunk.len() as u64 > e.size {
            return Err(broken());
        }
        crc.update(chunk);
        file.write_all(chunk)?;
        *written += chunk.len() as u64;
        progress.done.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        if end {
            break;
        }
    }
    if *written == e.size && crc.sum() == e.crc { Ok(()) } else { Err(broken()) }
}

fn read_at(f: &File, at: u64, buffer: &mut [u8]) -> io::Result<()> {
    let mut n = 0;
    while n < buffer.len() {
        match f.seek_read(&mut buffer[n..], at + n as u64)? {
            0 => return Err(broken()),
            k => n += k,
        }
    }
    Ok(())
}

/// Nombre de `size` octets rangé en `at`.
fn num(b: &[u8], at: usize, size: usize) -> Option<u64> {
    Some(b.get(at..at.checked_add(size)?)?.iter().rev().fold(0, |n, &x| n << 8 | x as u64))
}

fn list(f: &File) -> Result<Vec<Entry>, Failure> {
    let unusual = |_| Failure::Unusual;
    let len = f.metadata().map_err(unusual)?.len();
    let mut tail = vec![0; len.min(65_557) as usize];
    let base = len - tail.len() as u64;
    read_at(f, base, &mut tail).map_err(unusual)?;
    let (start, shift, size, count) = locate(f, &tail, base).ok_or(Failure::Unusual)?;
    if size > 1 << 30 {
        return Err(Failure::Unusual);
    }
    let mut table = vec![0; size as usize];
    read_at(f, start, &mut table).map_err(unusual)?;
    let (mut entries, mut rest) = (Vec::new(), &table[..]);
    while rest.starts_with(b"PK\x01\x02") {
        let (entry, used) = entry(rest, shift).ok_or(Failure::Unusual)??;
        entries.push(entry);
        rest = rest.get(used..).ok_or(Failure::Unusual)?;
    }
    // Au-delà de 65 535 fichiers, certains outils n'écrivent que la fin du nombre.
    if entries.len() as u64 & 0xffff == count & 0xffff { Ok(entries) } else { Err(Failure::Unusual) }
}

/// Place de la table des fichiers : (début, décalage des adresses, taille, nombre de fichiers).
fn locate(f: &File, tail: &[u8], base: u64) -> Option<(u64, u64, u64, u64)> {
    let at = (0..=tail.len().checked_sub(22)?).rev().find(|&i| tail[i..].starts_with(b"PK\x05\x06"))?;
    let (mut count, mut size, mut offset) = (num(tail, at + 10, 2)?, num(tail, at + 12, 4)?, num(tail, at + 16, 4)?);
    let mut end = base + at as u64;
    // Grandes archives : les vrais nombres sont dans un bloc à part.
    if let Some(link) = at.checked_sub(20).filter(|&i| tail[i..].starts_with(b"PK\x06\x07")) {
        let mut big = [0; 56];
        end = num(tail, link + 8, 8)?;
        read_at(f, end, &mut big).ok()?;
        if !big.starts_with(b"PK\x06\x06") {
            return None;
        }
        (count, size, offset) = (num(&big, 32, 8)?, num(&big, 40, 8)?, num(&big, 48, 8)?);
    }
    let start = end.checked_sub(size)?;
    Some((start, start.checked_sub(offset)?, size, count))
}

/// Un fichier de la table, et la place qu'il y prend.
fn entry(b: &[u8], shift: u64) -> Option<Result<(Entry, usize), Failure>> {
    let (flags, method) = (num(b, 8, 2)?, num(b, 10, 2)?);
    let (name, extra, note) = (num(b, 28, 2)? as usize, num(b, 30, 2)? as usize, num(b, 32, 2)? as usize);
    let (mut packed, mut size, mut at) = (num(b, 20, 4)?, num(b, 24, 4)?, num(b, 42, 4)?);
    let mut text = b.get(46..46 + name)?;
    let mut more = b.get(46 + name..46 + name + extra)?;
    let mut utf8 = flags & 0x800 != 0;
    while let (Some(id), Some(len)) = (num(more, 0, 2), num(more, 2, 2)) {
        let Some(body) = more.get(4..4 + len as usize) else { break };
        match id {
            1 => {
                let mut i = 0;
                for v in [&mut size, &mut packed, &mut at] {
                    if *v == 0xffff_ffff {
                        *v = num(body, i, 8)?;
                        i += 8;
                    }
                }
            }
            0x7075 if len > 5 => (text, utf8) = (&body[5..], true),
            _ => {}
        }
        more = &more[4 + len as usize..];
    }
    if flags & 1 != 0 {
        return Some(Err(Failure::Message("archive protégée par un mot de passe".into())));
    }
    if !matches!(method, 0 | 8) || flags & 0x20 != 0 {
        return None;
    }
    let text = decode(text, utf8);
    let Some(path) = safe(&text) else {
        return Some(Err(Failure::Message("archive dangereuse : elle écrirait hors de son dossier".into())));
    };
    let entry = Entry {
        path,
        dir: text.ends_with(['/', '\\']),
        stored: method == 0,
        at: at.checked_add(shift)?,
        packed,
        size,
        crc: num(b, 16, 4)? as u32,
        time: (num(b, 14, 2)? as u16, num(b, 12, 2)? as u16),
    };
    Some(Ok((entry, 46 + name + extra + note)))
}

fn decode(name: &[u8], utf8: bool) -> String {
    match std::str::from_utf8(name) {
        Ok(s) => s.to_owned(),
        Err(_) if utf8 => String::from_utf8_lossy(name).into_owned(),
        // Anciens outils : l'alphabet de la console.
        Err(_) => unsafe {
            let mut wide = vec![0; name.len()];
            let n = MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), name, Some(&mut wide));
            String::from_utf16_lossy(&wide[..n.max(0) as usize])
        },
    }
}

/// Chemin sûr à l'intérieur du dossier d'arrivée. `None` si l'archive essaie d'en sortir.
fn safe(name: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in name.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            return None;
        }
        let mut clean: String = part.chars().map(|c| if c < ' ' || "<>:\"|?*".contains(c) { '_' } else { c }).collect();
        if clean.ends_with(['.', ' ']) {
            clean.pop();
            clean.push('_');
        }
        if ops::bad_name(&clean).is_some() {
            clean.insert(0, '_');
        }
        path.push(clean);
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

fn when((date, time): (u16, u16)) -> Option<SystemTime> {
    let (mut local, mut t) = (FILETIME::default(), FILETIME::default());
    unsafe {
        DosDateTimeToFileTime(date, time, &mut local).ok()?;
        LocalFileTimeToFileTime(&local, &mut t).ok()?;
    }
    let ticks = (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    let since_1970 = ticks.checked_sub(116_444_736_000_000_000)?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_nanos(since_1970.checked_mul(100)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Archive minimale, sans compression.
    fn zip(files: &[(&str, &str)]) -> Vec<u8> {
        let (mut out, mut table) = (b"avant".to_vec(), Vec::new());
        for (name, text) in files {
            let mut crc = Crc::new();
            crc.update(text.as_bytes());
            let at = out.len() as u32 - 5;
            let mut common = vec![20, 0, 0, 0, 0, 0, 0, 0x60, 0x5c, 0x59];
            common.extend(crc.sum().to_le_bytes());
            common.extend((text.len() as u32).to_le_bytes());
            common.extend((text.len() as u32).to_le_bytes());
            common.extend((name.len() as u16).to_le_bytes());
            common.extend([0, 0]);
            out.extend(b"PK\x03\x04");
            out.extend(&common);
            out.extend(name.as_bytes());
            out.extend(text.as_bytes());
            table.extend(b"PK\x01\x02\x14\0");
            table.extend(&common);
            table.extend([0; 10]);
            table.extend(at.to_le_bytes());
            table.extend(name.as_bytes());
        }
        let at = out.len() as u32 - 5;
        out.extend(&table);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend([files.len() as u16; 2].map(u16::to_le_bytes).concat());
        out.extend((table.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    /// Windows examine un instant tout fichier qui vient de recevoir la marque « venu d'Internet » :
    /// pendant ce temps il refuse de l'ouvrir ou de le supprimer. On attend qu'il le rende.
    fn settled<T>(mut ask: impl FnMut() -> io::Result<T>) -> T {
        let start = std::time::Instant::now();
        loop {
            match ask() {
                Ok(found) => return found,
                Err(e) => assert!(start.elapsed() < Duration::from_secs(10), "{e}"),
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn clear(d: &Path) {
        settled(|| std::fs::remove_dir_all(d));
    }

    fn attempt(name: &str, bytes: &[u8]) -> (PathBuf, Result<(PathBuf, Option<String>), Failure>, u64) {
        let d = std::env::temp_dir().join(format!("explo-dezip-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("projet.zip");
        std::fs::write(&a, bytes).unwrap();
        let mark = d.join("projet.zip:Zone.Identifier");
        std::fs::write(&mark, "[ZoneTransfer]\r\nZoneId=3").unwrap();
        settled(|| File::open(&a));
        settled(|| std::fs::read(&mark));
        let p = Progress::new("");
        let r = extract(&a, "projet", &p);
        (d, r, p.done.load(Ordering::Relaxed))
    }

    #[test]
    fn unpacks_safely() {
        let files = [("projet/", ""), ("projet/a/Été.txt", "bonjour"), ("projet/A/été.TXT", "autre"), ("projet/con.txt", "x"), ("projet/a:b.exe", "y")];
        let (d, r, done) = attempt("sur", &zip(&files));
        let (root, note) = match r {
            Ok(found) => found,
            Err(Failure::Message(why)) => panic!("{why}"),
            Err(Failure::Unusual) => panic!("archive inattendue"),
        };
        assert_eq!(note, None);
        assert_eq!((root.clone(), done), (d.join("projet"), 14));
        assert_eq!(std::fs::read_to_string(root.join("a/Été.txt")).unwrap(), "bonjour");
        assert_eq!(std::fs::read_to_string(root.join("a/(2) été.TXT")).unwrap(), "autre");
        assert!(root.join("_con.txt").is_file() && settled(|| std::fs::metadata(root.join("a_b.exe"))).is_file());
        // La marque « vient d'Internet » suit les programmes.
        assert!(settled(|| std::fs::read_to_string(root.join("a_b.exe:Zone.Identifier"))).contains("ZoneId=3"));
        let day = std::fs::metadata(root.join("_con.txt")).unwrap().modified().unwrap();
        assert!(day > SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000), "{day:?}");
        clear(&d);
    }

    #[test]
    fn refuses_traps_and_damage() {
        let (d, r, _) = attempt("piege", &zip(&[("../dehors.txt", "x")]));
        assert!(matches!(r, Err(Failure::Message(_))) && !d.join("dehors.txt").exists() && !d.join("projet").exists());
        clear(&d);
        // Un octet changé : ce fichier est refusé, l'autre arrive.
        let mut bytes = zip(&[("bon.txt", "correct"), ("mauvais.txt", "ABCDEF")]);
        let i = bytes.windows(6).position(|w| w == b"ABCDEF").unwrap();
        bytes[i] = b'Z';
        let (d, r, done) = attempt("abime", &bytes);
        let Ok((root, Some(error))) = r else { panic!() };
        assert!(error.contains("mauvais.txt") && !root.join("mauvais.txt").exists() && root.join("bon.txt").is_file());
        assert_eq!(done, 7);
        clear(&d);
        let (d, r, _) = attempt("autre", b"pas une archive");
        assert!(matches!(r, Err(Failure::Unusual)));
        clear(&d);
    }
}
