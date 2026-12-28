//! Repère les dossiers où Claude a travaillé, d'après les sessions de Claude Code.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Default)]
pub struct Claude {
    /// Dossiers depuis lesquels des sessions ont été lancées.
    pub roots: Vec<PathBuf>,
    /// Projets rangés dans le dossier le plus utilisé, les plus récents d'abord.
    pub projects: Vec<PathBuf>,
    known: HashSet<String>,
}

fn key(path: &Path) -> String {
    path.to_string_lossy().trim_end_matches('\\').to_lowercase()
}

impl Claude {
    pub fn contains(&self, path: &Path) -> bool {
        self.known.contains(&key(path))
    }
}

/// Valeur du premier champ `"cwd":"…"` d'un journal de session.
fn cwd_of(log: &str) -> Option<String> {
    let rest = &log[log.find("\"cwd\":\"")? + 7..];
    let mut value = String::new();
    let mut chars = rest.chars();
    loop {
        match chars.next()? {
            '"' => return Some(value),
            '\\' => value.push(chars.next()?),
            c => value.push(c),
        }
    }
}

fn session_folder(project: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(project).ok()?.flatten() {
        let log = entry.path();
        if log.extension().is_some_and(|e| e == "jsonl") {
            let mut start = Vec::new();
            fs::File::open(log).ok()?.take(64 * 1024).read_to_end(&mut start).ok()?;
            if let Some(cwd) = cwd_of(&String::from_utf8_lossy(&start)) {
                return Some(crate::app::tidy(Path::new(&cwd)));
            }
        }
    }
    None
}

/// Claude Code a-t-il déjà servi ici ?
pub fn is_used() -> bool {
    std::env::var_os("USERPROFILE").is_some_and(|h| Path::new(&h).join(r".claude\projects").is_dir())
}

pub fn scan(home: &Path) -> Claude {
    let mut found = Claude::default();
    let temp = key(&std::env::temp_dir());
    let Ok(sessions) = fs::read_dir(home.join(r".claude\projects")) else {
        return found;
    };
    // Le dossier qui compte le plus de sessions passe en premier.
    let mut used: Vec<(usize, PathBuf)> = sessions
        .flatten()
        .filter_map(|e| {
            let count = fs::read_dir(e.path()).ok()?.count();
            Some((count, session_folder(&e.path())?))
        })
        .collect();
    used.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, dir) in used {
        let k = key(&dir);
        // Ni l'accueil, ni un lecteur entier, ni les dossiers temporaires ou internes.
        let too_wide = k == key(home) || dir.parent().is_none();
        if too_wide || k.starts_with(&temp) || k.contains(r"\.claude") || !dir.is_dir() {
            continue;
        }
        if found.known.insert(k) {
            found.roots.push(dir);
        }
    }
    let mut projects: Vec<(Option<SystemTime>, PathBuf)> = Vec::new();
    if let Some(root) = found.roots.first() {
        for e in fs::read_dir(root).into_iter().flatten().flatten() {
            let name = e.file_name();
            if e.file_type().is_ok_and(|t| t.is_dir()) && !name.to_string_lossy().starts_with(['.', '_']) {
                projects.push((e.metadata().and_then(|m| m.modified()).ok(), e.path()));
            }
        }
    }
    projects.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in projects {
        if found.known.insert(key(&path)) {
            found.projects.push(path);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cwd_from_log() {
        let log = r#"{"type":"x"}
{"cwd":"d:\\mes projets","v":1}"#;
        assert_eq!(cwd_of(log).as_deref(), Some(r"d:\mes projets"));
        assert_eq!(cwd_of("{}"), None);
    }
}
