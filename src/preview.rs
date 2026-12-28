//! Aperçu d'un fichier : image, texte coloré, contenu d'un dossier ou d'une archive.

use crate::disk::{self, Buffer};
use crate::gfx::{Image, Pixels};
use crate::images;
use crate::kind::{self, Kind};
use crate::listing::Item;
use crate::shell;
use crate::tasks::{Msg, Outbox};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use windows::Win32::UI::Shell::SIIGBF_THUMBNAILONLY;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Plain,
    Comment,
    Quote,
    Number,
    Word,
    Mark,
}

#[derive(Clone, Debug)]
pub struct Span {
    pub text: Vec<u16>,
    pub col: usize,
    pub tone: Tone,
}

pub struct Entry {
    pub name: String,
    pub size: u64,
    pub kind: Kind,
}

pub enum Body {
    Nothing,
    /// En ligne : ouvrir l'aperçu téléchargerait le fichier.
    Remote,
    Picture { pixels: Option<Pixels>, image: Option<Image> },
    Text { lines: Vec<Vec<Span>>, cut: bool },
    /// Contenu d'un dossier ou d'une archive.
    List { entries: Vec<Entry>, total: usize },
}

pub struct Preview {
    pub path: PathBuf,
    pub modified: i64,
    pub max: (u32, u32),
    pub body: Body,
    pub facts: Vec<(&'static str, String)>,
}

/// Prépare l'aperçu de `path`, tenant dans `max` pixels.
pub fn load(out: &Outbox, path: PathBuf, item: Item, max: (u32, u32)) {
    out.run(move |out| {
        let (body, facts) = std::panic::catch_unwind(|| read(&path, &item, max)).unwrap_or((Body::Nothing, Vec::new()));
        out.send(Msg::Preview(Box::new(Preview { path, modified: item.modified, max, body, facts })));
    });
}

fn read(path: &Path, item: &Item, max: (u32, u32)) -> (Body, Vec<(&'static str, String)>) {
    let mut facts = Vec::new();
    if item.remote() {
        return (Body::Remote, facts);
    }
    if item.is_dir() {
        let body = folder(path);
        return (body, facts);
    }
    if item.ext == kind::pack("lnk")
        && let Some(target) = shell::link_target(path)
    {
        facts.push(("Cible", target.display().to_string()));
    }
    if matches!(item.kind, Kind::Image)
        && let Some(d) = images::decode(path, max)
    {
        facts.push(("Dimensions", format!("{} × {}", d.full.0, d.full.1)));
        facts.extend(shell::details(path).into_iter().filter(|f| matches!(f.0, "Appareil" | "Prise le")));
        return (Body::Picture { pixels: Some(d.pixels), image: None }, facts);
    }
    if kind::is_text(item.ext) || item.ext == 0 && item.size < 200_000 {
        if let Some((lines, cut)) = text(path, item.ext) {
            return (Body::Text { lines, cut }, facts);
        }
    }
    if let Some((entries, total)) = zip(path) {
        return (Body::List { entries, total }, facts);
    }
    facts.extend(shell::details(path));
    let px = max.0.min(max.1).min(1024);
    let picture = images::from_shell(path, px, SIIGBF_THUMBNAILONLY);
    (picture.map_or(Body::Nothing, |p| Body::Picture { pixels: Some(p), image: None }), facts)
}

const MAX_ENTRIES: usize = 60;

fn folder(path: &Path) -> Body {
    let (mut entries, mut total) = (Vec::new(), 0);
    let _ = disk::read_dir(path, &mut Buffer::default(), &mut |e| {
        if e.attrs & (disk::HIDDEN | disk::SYSTEM) == 0 {
            total += 1;
            if entries.len() < 400 {
                let kind = if e.is_dir() { Kind::Folder } else { kind::of_extension(kind::extension(e.name)) };
                entries.push(Entry { name: String::from_utf16_lossy(e.name), size: if e.is_dir() { 0 } else { e.size }, kind });
            }
        }
        total < 50_000
    });
    entries.sort_by_key(|e| e.kind != Kind::Folder);
    entries.truncate(MAX_ENTRIES);
    Body::List { entries, total }
}

/// Table des matières d'un fichier zip (et de ses cousins : jar, docx, mrpack…).
fn zip(path: &Path) -> Option<(Vec<Entry>, usize)> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).ok()?;
    if &magic != b"PK\x03\x04" {
        return None;
    }
    let len = f.seek(SeekFrom::End(0)).ok()?;
    let tail = len.min(66_000);
    f.seek(SeekFrom::Start(len - tail)).ok()?;
    let mut end = Vec::new();
    f.read_to_end(&mut end).ok()?;
    let at = end.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let short = |d: &[u8], i: usize| d.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let long = |d: &[u8], i: usize| d.get(i..i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as u64);
    let total = short(&end, at + 10)?;
    let (size, start) = (long(&end, at + 12)?.min(4 << 20), long(&end, at + 16)?);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut table = Vec::new();
    f.take(size).read_to_end(&mut table).ok()?;
    let mut entries = Vec::new();
    let mut i = 0;
    while entries.len() < MAX_ENTRIES && table.get(i..i + 4) == Some(b"PK\x01\x02") {
        let (name, extra, note) = (short(&table, i + 28)?, short(&table, i + 30)?, short(&table, i + 32)?);
        let text = String::from_utf8_lossy(table.get(i + 46..i + 46 + name)?).into_owned();
        let kind = if text.ends_with('/') {
            Kind::Folder
        } else {
            let file: Vec<u16> = text.rsplit('/').next().unwrap_or("").encode_utf16().collect();
            kind::of_extension(kind::extension(&file))
        };
        entries.push(Entry { size: long(&table, i + 24)?, name: text, kind });
        i += 46 + name + extra + note;
    }
    Some((entries, total))
}

const MAX_BYTES: u64 = 160 << 10;
const MAX_LINES: usize = 600;

fn text(path: &Path, ext: u64) -> Option<(Vec<Vec<Span>>, bool)> {
    let mut data = Vec::new();
    std::fs::File::open(path).ok()?.take(MAX_BYTES).read_to_end(&mut data).ok()?;
    let whole = (data.len() as u64) < MAX_BYTES;
    let text = decode_text(&data)?;
    let lines: Vec<&str> = text.lines().take(MAX_LINES + 1).collect();
    let cut = !whole || lines.len() > MAX_LINES;
    let style = Style::of(&kind::unpack(ext));
    let mut block = false;
    Some((lines.into_iter().take(MAX_LINES).map(|l| style.line(l, &mut block)).collect(), cut))
}

/// Reconnaît l'encodage ; `None` si ce n'est pas du texte.
fn decode_text(data: &[u8]) -> Option<String> {
    let utf16 = |d: &[u8], f: fn([u8; 2]) -> u16| {
        String::from_utf16_lossy(&d.chunks_exact(2).map(|b| f([b[0], b[1]])).collect::<Vec<_>>())
    };
    match data {
        [0xFF, 0xFE, rest @ ..] => return Some(utf16(rest, u16::from_le_bytes)),
        [0xFE, 0xFF, rest @ ..] => return Some(utf16(rest, u16::from_be_bytes)),
        _ => {}
    }
    let data = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
    if data.iter().take(4000).any(|&b| b == 0) {
        return None;
    }
    Some(match std::str::from_utf8(data) {
        Ok(t) => t.to_owned(),
        // La lecture a pu couper le dernier caractère en deux.
        Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&data[..e.valid_up_to()]).into_owned(),
        Err(_) => data.iter().map(|&b| b as char).collect(),
    })
}

struct Style {
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    words: bool,
}

const WORDS: &[&str] = &[
    "abstract", "and", "as", "async", "auto", "await", "bool", "boolean", "break", "case", "catch", "char", "class", "const",
    "continue", "crate", "def", "default", "defer", "del", "delete", "do", "double", "dyn", "echo", "elif", "else", "end", "enum",
    "except", "export", "extends", "false", "False", "final", "finally", "float", "fn", "for", "from", "func", "function", "goto",
    "if", "impl", "implements", "import", "in", "include", "int", "interface", "internal", "is", "lambda", "let", "local", "long",
    "loop", "match", "mod", "module", "move", "mut", "namespace", "new", "nil", "none", "None", "not", "null", "object", "or",
    "override", "package", "param", "pass", "private", "protected", "pub", "public", "raise", "readonly", "ref", "return",
    "self", "Self", "set", "short", "signed", "sizeof", "static", "str", "string", "struct", "super", "switch", "template", "then",
    "this", "throw", "throws", "trait", "true", "True", "try", "type", "typedef", "typeof", "undefined", "union", "unsafe",
    "unsigned", "use", "using", "var", "virtual", "void", "where", "while", "with", "yield",
];

impl Style {
    fn of(ext: &str) -> Style {
        let (line, block, words): (&[&str], _, _) = match ext {
            "py" | "sh" | "yml" | "yaml" | "toml" | "rb" | "ps1" | "conf" | "gitignore" | "properties" => (&["#"], None, true),
            "ini" | "cfg" | "inf" | "reg" => (&[";", "#"], None, false),
            "bat" | "cmd" => (&["rem ", "REM ", "::"], None, true),
            "sql" | "lua" => (&["--"], None, true),
            "html" | "htm" | "xml" | "svg" | "xaml" => (&[], Some(("<!--", "-->")), false),
            "css" => (&[], Some(("/*", "*/")), false),
            "txt" | "md" | "log" | "csv" | "" | "srt" => (&[], None, false),
            _ => (&["//"], Some(("/*", "*/")), true),
        };
        Style { line, block, words }
    }

    fn line(&self, text: &str, block: &mut bool) -> Vec<Span> {
        let text: String = text.chars().take(400).collect::<String>().replace('\t', "    ");
        let c: Vec<char> = text.chars().collect();
        let mut spans: Vec<Span> = Vec::new();
        let mut col = 0;
        let mut push = |from: &[char], tone: Tone| {
            let wide: Vec<u16> = from.iter().collect::<String>().encode_utf16().collect();
            let at = col;
            col += from.len();
            match spans.last_mut() {
                Some(s) if s.tone == tone => s.text.extend(wide),
                _ => spans.push(Span { text: wide, col: at, tone }),
            }
        };
        let starts = |i: usize, s: &str| s.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x));
        let code = self.words || self.block.is_some() || !self.line.is_empty();
        let mut i = 0;
        while i < c.len() {
            let from = i;
            if let Some((open, close)) = self.block
                && (*block || starts(i, open))
            {
                if !*block {
                    i += open.len();
                }
                *block = true;
                while i < c.len() && !starts(i, close) {
                    i += 1;
                }
                if i < c.len() {
                    i += close.len();
                    *block = false;
                }
                push(&c[from..i], Tone::Comment);
            } else if self.line.iter().any(|m| starts(i, m)) {
                i = c.len();
                push(&c[from..i], Tone::Comment);
            } else if code && matches!(c[i], '"' | '\'' | '`') && c[i + 1..].contains(&c[i]) {
                i += 1;
                while i < c.len() && c[i] != c[from] {
                    i += if c[i] == '\\' { 2 } else { 1 };
                }
                i = (i + 1).min(c.len());
                push(&c[from..i], Tone::Quote);
            } else if code && c[i].is_ascii_digit() {
                while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '.') {
                    i += 1;
                }
                push(&c[from..i], Tone::Number);
            } else if c[i].is_alphanumeric() || c[i] == '_' {
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                    i += 1;
                }
                let word: String = c[from..i].iter().collect();
                let known = self.words && WORDS.contains(&word.as_str());
                push(&c[from..i], if known { Tone::Word } else { Tone::Plain });
            } else {
                i += 1;
                let mark = code && !c[from].is_whitespace();
                push(&c[from..i], if mark { Tone::Mark } else { Tone::Plain });
            }
        }
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tones(ext: &str, line: &str) -> Vec<(String, Tone)> {
        let spans = Style::of(ext).line(line, &mut false);
        spans.into_iter().map(|s| (String::from_utf16_lossy(&s.text), s.tone)).filter(|s| !s.0.trim().is_empty()).collect()
    }

    #[test]
    fn colors_code() {
        let t = tones("rs", "let x = \"a\\\"b\"; // fin");
        assert_eq!(t[0], ("let".into(), Tone::Word));
        assert!(t.contains(&("\"a\\\"b\"".into(), Tone::Quote)));
        assert_eq!(t.last().unwrap(), &("// fin".into(), Tone::Comment));
        assert_eq!(tones("txt", "l'été, c'est 3 mois").len(), 1);
        let mut block = false;
        Style::of("css").line("a /* b", &mut block);
        assert!(block);
        assert_eq!(decode_text(b"\xe9t\xe9").as_deref(), Some("été"));
        assert_eq!(decode_text(&[0, 1, 2]), None);
    }
}
