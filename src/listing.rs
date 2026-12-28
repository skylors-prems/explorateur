//! Contenu d'un dossier ou d'une recherche, en mémoire compacte : tous les noms
//! dans un seul tampon, et des éléments de taille fixe.

use crate::disk::{self, Buffer, Raw};
use crate::format;
use crate::kind::{self, Kind};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Globalization::{LCMAP_SORTKEY, LCMapStringEx, NORM_IGNORECASE, SORT_DIGITSASNUMBERS};
use windows::core::PCWSTR;

#[derive(Clone, Copy, Debug)]
pub struct Item {
    at: u32,
    len: u16,
    pub kind: Kind,
    pub link: bool,
    pub attrs: u32,
    pub ext: u64,
    pub size: u64,
    pub modified: i64,
    pub created: i64,
    /// Indice dans `Listing::dirs`.
    pub dir: u32,
}

impl Item {
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Folder
    }

    pub fn hidden(&self) -> bool {
        self.attrs & (disk::HIDDEN | disk::SYSTEM) != 0
    }

    /// Type, tel qu'il est écrit dans la colonne.
    pub fn label(&self) -> Cow<'static, str> {
        if self.is_dir() {
            return if self.link { "Lien vers un dossier" } else { "Dossier" }.into();
        }
        match kind::label(self.ext) {
            Some(l) => l.into(),
            None if self.ext == 0 => "Fichier".into(),
            None => format!("Fichier {}", kind::unpack(self.ext).to_uppercase()).into(),
        }
    }

    /// Contenu en ligne : ne pas le lire sans que l'utilisateur le demande.
    pub fn remote(&self) -> bool {
        self.attrs & disk::REMOTE != 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Sort {
    Name,
    Date,
    Kind,
    Size,
}

impl Sort {
    pub const ALL: [Sort; 4] = [Sort::Name, Sort::Date, Sort::Kind, Sort::Size];
}

/// Tranches de dates : aujourd'hui, hier, puis en jours avant aujourd'hui.
const DAYS: [i64; 5] = [0, 1, 6, 29, 364];
const DATES: [&str; 6] = ["Aujourd'hui", "Hier", "Ces 7 derniers jours", "Ces 30 derniers jours", "Cette année", "Plus ancien"];
const SIZES: [&str; 6] = ["Plus de 1 Go", "De 100 Mo à 1 Go", "De 1 à 100 Mo", "Moins de 1 Mo", "Vides", "Dossiers"];
const LETTERS: [&str; 5] = ["0 – 9 et symboles", "A – H", "I – P", "Q – Z", "Autres alphabets"];

/// Range les éléments par tranches de date, de taille, de nom ou de type.
pub struct Slots {
    days: [i64; 5],
}

impl Slots {
    pub fn new(now: i64) -> Slots {
        Slots { days: DAYS.map(|d| format::days_ago(now, d)) }
    }

    pub fn date(&self, it: &Item) -> usize {
        self.days.iter().position(|&l| it.modified >= l).unwrap_or(5)
    }

    pub fn size(it: &Item) -> usize {
        if it.is_dir() {
            return 5;
        }
        [1 << 30, 100 << 20, 1 << 20, 1].iter().position(|&l| it.size >= l).unwrap_or(4)
    }

    /// Titre d'une tranche de date ou de taille.
    pub fn title(sort: Sort, n: usize) -> &'static str {
        match sort {
            Sort::Date => DATES[n],
            Sort::Size => SIZES[n],
            _ => LETTERS[n],
        }
    }

    /// Case où tombe un élément dans le filtre de la colonne `sort`.
    fn key(&self, sort: Sort, it: &Item, name: &[u16]) -> u64 {
        match sort {
            Sort::Date => self.date(it) as u64,
            Sort::Size => Self::size(it) as u64,
            Sort::Kind => {
                let mut h = DefaultHasher::new();
                it.label().hash(&mut h);
                h.finish()
            }
            Sort::Name => match fold(first_char(name)) {
                'a'..='h' => 1,
                'i'..='p' => 2,
                'q'..='z' => 3,
                c if c.is_alphabetic() => 4,
                _ => 0,
            },
        }
    }
}

pub fn first_char(name: &[u16]) -> char {
    char::decode_utf16(name.iter().copied()).next().and_then(Result::ok).unwrap_or(' ')
}

/// Cases cochées sous les titres des colonnes. Une colonne sans case cochée laisse tout passer.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Sieve([Vec<u64>; 4]);

impl Sieve {
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(Vec::is_empty)
    }

    pub fn on(&self, sort: Sort) -> bool {
        !self.0[sort as usize].is_empty()
    }

    pub fn has(&self, sort: Sort, key: u64) -> bool {
        self.0[sort as usize].contains(&key)
    }

    /// Coche ou décoche une case ; `None` décoche toute la colonne.
    pub fn flip(&mut self, sort: Sort, key: Option<u64>) {
        let keys = &mut self.0[sort as usize];
        match key.map(|k| (k, keys.iter().position(|&x| x == k))) {
            None => keys.clear(),
            Some((_, Some(i))) => drop(keys.remove(i)),
            Some((k, None)) => keys.push(k),
        }
    }

    fn keeps(&self, slots: &Slots, it: &Item, name: &[u16]) -> bool {
        Sort::ALL.iter().all(|&s| !self.on(s) || self.has(s, slots.key(s, it, name)))
    }
}

/// Une case proposée sous un titre de colonne.
#[derive(Clone, PartialEq, Debug)]
pub struct Choice {
    pub key: u64,
    pub label: Cow<'static, str>,
    pub count: usize,
    pub ext: u64,
    pub kind: Kind,
    /// Un élément de cette case, dont l'icône sert de modèle.
    pub sample: usize,
}

/// Ce qu'il faut montrer, et dans quel ordre.
pub struct Plan<'a> {
    pub sort: Sort,
    pub ascending: bool,
    /// Dossiers et fichiers mélangés, au lieu des dossiers en premier.
    pub mixed: bool,
    pub hidden: bool,
    pub query: &'a Query,
    pub sieve: &'a Sieve,
}

#[derive(Default)]
pub struct Listing {
    text: Vec<u16>,
    pub items: Vec<Item>,
    /// Dossiers contenant les éléments : un seul, sauf pour une recherche.
    pub dirs: Vec<PathBuf>,
    keys: Vec<u8>,
    key_at: Vec<u32>,
}

impl Listing {
    pub fn new(dir: PathBuf) -> Self {
        Listing { dirs: vec![dir], ..Default::default() }
    }

    pub fn read(dir: &Path) -> io::Result<Self> {
        let mut list = Listing::new(dir.to_path_buf());
        disk::read_dir(dir, &mut Buffer::default(), &mut |raw| {
            list.push(raw, 0);
            true
        })?;
        list.make_keys();
        Ok(list)
    }

    pub fn push(&mut self, raw: &Raw, dir: u32) {
        let ext = kind::extension(raw.name);
        let folder = raw.is_dir();
        let item = Item {
            at: self.text.len() as u32,
            len: raw.name.len() as u16,
            kind: if folder { Kind::Folder } else { kind::of_extension(ext) },
            link: raw.is_link(),
            attrs: raw.attrs,
            ext: if folder { 0 } else { ext },
            size: if folder { 0 } else { raw.size },
            modified: raw.modified,
            created: raw.created,
            dir,
        };
        self.text.extend_from_slice(raw.name);
        self.items.push(item);
    }

    /// Ajoute les résultats d'un autre fil.
    pub fn append(&mut self, other: Listing) {
        let (text, dirs) = (self.text.len() as u32, self.dirs.len() as u32);
        self.text.extend_from_slice(&other.text);
        self.dirs.extend(other.dirs);
        self.items.extend(other.items.into_iter().map(|i| Item { at: i.at + text, dir: i.dir + dirs, ..i }));
        self.keys.clear();
        self.key_at.clear();
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn name(&self, i: usize) -> &[u16] {
        let it = &self.items[i];
        &self.text[it.at as usize..it.at as usize + it.len as usize]
    }

    pub fn name_string(&self, i: usize) -> String {
        String::from_utf16_lossy(self.name(i))
    }

    pub fn path(&self, i: usize) -> PathBuf {
        self.dirs[self.items[i].dir as usize].join(disk::from_wide(self.name(i)))
    }

    /// Clés de tri dans l'ordre alphabétique français, avec « 2 » avant « 10 ».
    pub fn make_keys(&mut self) {
        self.keys = Vec::with_capacity(self.text.len() * 2);
        self.key_at = Vec::with_capacity(self.items.len() + 1);
        // Windows écrit des octets et compte la place en octets : la moitié du tampon suffit.
        let mut key = vec![0u16; 1024];
        for i in 0..self.items.len() {
            self.key_at.push(self.keys.len() as u32);
            let it = &self.items[i];
            let name = &self.text[it.at as usize..it.at as usize + it.len as usize];
            if key.len() < name.len() * 8 + 64 {
                key.resize(name.len() * 8 + 64, 0);
            }
            let flags = LCMAP_SORTKEY | NORM_IGNORECASE.0 | SORT_DIGITSASNUMBERS.0;
            unsafe {
                let n = LCMapStringEx(PCWSTR::null(), flags, name, Some(&mut key), None, None, LPARAM(0));
                if n > 0 {
                    self.keys.extend_from_slice(std::slice::from_raw_parts(key.as_ptr().cast::<u8>(), n as usize));
                } else {
                    self.keys.extend(name.iter().flat_map(|c| c.to_be_bytes()));
                }
            }
        }
        self.key_at.push(self.keys.len() as u32);
    }

    fn key(&self, i: usize) -> &[u8] {
        match (self.key_at.get(i), self.key_at.get(i + 1)) {
            (Some(&a), Some(&b)) => &self.keys[a as usize..b as usize],
            _ => &[],
        }
    }

    /// Cases à proposer pour une colonne, avec le nombre d'éléments de chacune.
    pub fn choices(&self, sort: Sort, hidden: bool, query: &Query) -> Vec<Choice> {
        let slots = Slots::new(format::now());
        let mut all: Vec<Choice> = Vec::new();
        for (i, it) in self.items.iter().enumerate() {
            let name = self.name(i);
            if (it.hidden() && !hidden) || !query.matches(name, it) {
                continue;
            }
            let key = slots.key(sort, it, name);
            match all.iter_mut().find(|c| c.key == key) {
                Some(c) => c.count += 1,
                None => {
                    let label = if sort == Sort::Kind { it.label() } else { Slots::title(sort, key as usize).into() };
                    all.push(Choice { key, label, count: 1, ext: it.ext, kind: it.kind, sample: i });
                }
            }
        }
        if sort == Sort::Kind {
            all.sort_by_cached_key(|c| (c.kind != Kind::Folder, fold_str(&c.label)));
        } else {
            all.sort_by_key(|c| c.key);
        }
        all
    }

    /// Éléments retenus, dans l'ordre d'affichage.
    pub fn arrange(&self, plan: &Plan, sizes: &dyn Fn(usize) -> Option<u64>) -> Vec<u32> {
        let Plan { sort, ascending, mixed, hidden, query, sieve } = *plan;
        let slots = (!sieve.is_empty()).then(|| Slots::new(format::now()));
        let mut order: Vec<u32> = (0..self.items.len() as u32)
            .filter(|&i| {
                let (it, name) = (&self.items[i as usize], self.name(i as usize));
                (hidden || !it.hidden()) && query.matches(name, it) && slots.as_ref().is_none_or(|s| sieve.keeps(s, it, name))
            })
            .collect();
        // Les tailles de dossiers sont lues une seule fois : le tri les compare souvent.
        let weights: Vec<u64> = if sort == Sort::Size {
            (0..self.items.len())
                .map(|i| if self.items[i].is_dir() { sizes(i).unwrap_or(0) } else { self.items[i].size })
                .collect()
        } else {
            Vec::new()
        };
        let by_name = |a: usize, b: usize| self.key(a).cmp(self.key(b)).then_with(|| self.name(a).cmp(self.name(b)));
        order.sort_unstable_by(|&a, &b| {
            let (a, b) = (a as usize, b as usize);
            let (x, y) = (&self.items[a], &self.items[b]);
            let main = match sort {
                Sort::Name => Ordering::Equal,
                Sort::Date => x.modified.cmp(&y.modified),
                Sort::Kind => (x.kind as u8, x.ext).cmp(&(y.kind as u8, y.ext)),
                Sort::Size => weights[a].cmp(&weights[b]),
            };
            let order = main.then_with(|| {
                // À égalité, toujours de A à Z, même en ordre décroissant.
                let n = by_name(a, b);
                if ascending || sort == Sort::Name { n } else { n.reverse() }
            });
            let order = if ascending { order } else { order.reverse() };
            // Sauf s'ils sont mélangés, les dossiers restent en haut dans les deux sens.
            if mixed { order } else { y.is_dir().cmp(&x.is_dir()).then(order) }
        });
        order
    }
}

/// Minuscule sans accent : « Été » et « ete » se valent.
pub fn fold(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    match c.to_lowercase().next().unwrap_or(c) {
        'à'..='å' => 'a',
        'ç' => 'c',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ñ' => 'n',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        'œ' => 'o',
        '’' => '\'',
        c => c,
    }
}

pub fn fold_wide(text: &[u16], out: &mut Vec<char>) {
    out.clear();
    out.extend(char::decode_utf16(text.iter().copied()).map(|c| fold(c.unwrap_or('\u{fffd}'))));
}

pub fn fold_str(text: &str) -> Vec<char> {
    text.chars().map(fold).collect()
}

fn contains(hay: &[char], needle: &[char]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle)
}

/// Motif avec `*` et `?`.
fn glob(name: &[char], pat: &[char]) -> bool {
    let (mut n, mut p, mut star, mut mark) = (0, 0, None, 0);
    while n < name.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == name[n]) && pat[p] != '*' {
            n += 1;
            p += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star = Some(p);
            mark = n;
            p += 1;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            n = mark;
        } else {
            return false;
        }
    }
    pat[p..].iter().all(|&c| c == '*')
}

/// Ce que l'utilisateur cherche : des mots, des motifs et des filtres.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Query {
    words: Vec<Vec<char>>,
    globs: Vec<Vec<char>>,
    pub kind: Option<Kind>,
    pub min: u64,
    pub max: Option<u64>,
    pub since: i64,
}

impl Query {
    /// Reconnaît `*.png`, `>100mo`, `<2ko` ; le reste est cherché dans le nom.
    pub fn parse(text: &str) -> Query {
        let mut q = Query::default();
        for word in text.split_whitespace() {
            if let Some(n) = word.strip_prefix('>').and_then(parse_size) {
                q.min = n;
            } else if let Some(n) = word.strip_prefix('<').and_then(parse_size) {
                q.max = Some(n);
            } else if word.contains(['*', '?']) {
                q.globs.push(fold_str(word));
            } else {
                q.words.push(fold_str(word));
            }
        }
        q
    }

    pub fn is_empty(&self) -> bool {
        *self == Query::default()
    }

    pub fn matches(&self, name: &[u16], it: &Item) -> bool {
        self.fits(it.kind, it.size, it.modified) && self.names(name)
    }

    pub fn fits(&self, kind: Kind, size: u64, modified: i64) -> bool {
        let folder = kind == Kind::Folder;
        self.kind.is_none_or(|k| k == kind)
            && (self.min == 0 || !folder && size >= self.min)
            && self.max.is_none_or(|m| !folder && size <= m)
            && (self.since == 0 || modified >= self.since)
    }

    pub fn names(&self, name: &[u16]) -> bool {
        if self.words.is_empty() && self.globs.is_empty() {
            return true;
        }
        thread_local!(static FOLDED: std::cell::RefCell<Vec<char>> = const { std::cell::RefCell::new(Vec::new()) });
        FOLDED.with_borrow_mut(|f| {
            fold_wide(name, f);
            self.words.iter().all(|w| contains(f, w)) && self.globs.iter().all(|g| glob(f, g))
        })
    }

    /// Premier mot cherché, pour le surligner dans les noms.
    pub fn highlight(&self) -> Option<&[char]> {
        self.words.first().map(Vec::as_slice)
    }

    pub fn has_text(&self) -> bool {
        !self.words.is_empty() || !self.globs.is_empty()
    }
}

fn parse_size(text: &str) -> Option<u64> {
    let t = text.to_lowercase().replace(',', ".");
    let split = t.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(t.len());
    let n: f64 = t[..split].parse().ok()?;
    let unit = match &t[split..] {
        "" | "mo" | "mb" | "m" => 20,
        "o" | "b" => 0,
        "ko" | "kb" | "k" => 10,
        "go" | "gb" | "g" => 30,
        "to" | "tb" | "t" => 40,
        _ => return None,
    };
    Some((n * (1u64 << unit) as f64) as u64)
}

/// Raccourcis de date proposés sous la recherche.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Since {
    Today,
    Week,
    Month,
    Year,
}

impl Since {
    pub const ALL: [(Since, &str); 4] = [
        (Since::Today, "Aujourd'hui"),
        (Since::Week, "7 jours"),
        (Since::Month, "30 jours"),
        (Since::Year, "1 an"),
    ];

    pub fn start(self, now: i64) -> i64 {
        format::days_ago(now, match self {
            Since::Today => 0,
            Since::Week => 6,
            Since::Month => 29,
            Since::Year => 364,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &[(&str, bool, u64)]) -> Listing {
        let mut l = Listing::new("C:\\x".into());
        for (i, (n, dir, size)) in names.iter().enumerate() {
            let w: Vec<u16> = n.encode_utf16().collect();
            let attrs = if *dir { disk::DIRECTORY } else { 0x20 };
            l.push(&Raw { name: &w, attrs, tag: 0, size: *size, stored: *size, modified: i as i64 + 1, created: 1 }, 0);
        }
        l.make_keys();
        l
    }

    fn names(l: &Listing, sort: Sort, asc: bool, q: &str) -> Vec<String> {
        shown(l, sort, asc, false, q, &Sieve::default())
    }

    fn shown(l: &Listing, sort: Sort, ascending: bool, mixed: bool, q: &str, sieve: &Sieve) -> Vec<String> {
        let plan = Plan { sort, ascending, mixed, hidden: false, query: &Query::parse(q), sieve };
        l.arrange(&plan, &|_| None).iter().map(|&i| l.name_string(i as usize)).collect()
    }

    #[test]
    fn dates_mix_folders_and_files() {
        // Du plus ancien au plus récent : `modified` suit l'ordre de la liste.
        let l = list(&[("vieux", true, 0), ("a.txt", false, 1), ("récent", true, 0), ("b.txt", false, 1)]);
        let none = Sieve::default();
        assert_eq!(shown(&l, Sort::Date, false, true, "", &none), ["b.txt", "récent", "a.txt", "vieux"]);
        assert_eq!(shown(&l, Sort::Date, true, true, "", &none), ["vieux", "a.txt", "récent", "b.txt"]);
        assert_eq!(shown(&l, Sort::Date, false, false, "", &none), ["récent", "vieux", "b.txt", "a.txt"]);
        assert_eq!(shown(&l, Sort::Name, true, true, "", &none), ["a.txt", "b.txt", "récent", "vieux"]);
    }

    #[test]
    fn boxes_under_the_columns() {
        let l = list(&[("jeu", true, 0), ("a.txt", false, 0), ("photo.jpg", false, 5 << 20), ("vue.jpeg", false, 2 << 30), ("9.txt", false, 9), ("x.zzz", false, 9)]);
        let q = Query::default();
        let labels = |s| l.choices(s, false, &q).iter().map(|c| format!("{} {}", c.label, c.count)).collect::<Vec<_>>();
        assert_eq!(labels(Sort::Kind), ["Dossier 1", "Fichier ZZZ 1", "Image JPEG 2", "Texte 2"]);
        assert_eq!(labels(Sort::Size), ["Plus de 1 Go 1", "De 1 à 100 Mo 1", "Moins de 1 Mo 2", "Vides 1", "Dossiers 1"]);
        assert_eq!(labels(Sort::Name), ["0 – 9 et symboles 1", "A – H 1", "I – P 2", "Q – Z 2"]);
        assert_eq!(labels(Sort::Date), ["Plus ancien 6"]);
        let kinds = l.choices(Sort::Kind, false, &q);
        let mut s = Sieve::default();
        s.flip(Sort::Kind, Some(kinds[2].key));
        assert_eq!(shown(&l, Sort::Name, true, false, "", &s), ["photo.jpg", "vue.jpeg"]);
        s.flip(Sort::Kind, Some(kinds[3].key));
        assert_eq!(shown(&l, Sort::Name, true, false, "", &s).len(), 4);
        // Deux colonnes : il faut passer les deux.
        s.flip(Sort::Size, Some(3));
        assert_eq!(shown(&l, Sort::Name, true, false, "", &s), ["9.txt"]);
        s.flip(Sort::Size, Some(3));
        s.flip(Sort::Kind, None);
        assert!(s.is_empty() && shown(&l, Sort::Name, true, false, "", &s).len() == 6);
    }

    #[test]
    fn natural_french_order() {
        let l = list(&[("img10.png", false, 1), ("img2.png", false, 9), ("Été", true, 0), ("abc", true, 0), ("Zoo", true, 0), ("école.txt", false, 5)]);
        assert_eq!(names(&l, Sort::Name, true, ""), ["abc", "Été", "Zoo", "école.txt", "img2.png", "img10.png"]);
        assert_eq!(names(&l, Sort::Name, false, ""), ["Zoo", "Été", "abc", "img10.png", "img2.png", "école.txt"]);
        assert_eq!(names(&l, Sort::Size, false, "")[3..], ["img2.png", "école.txt", "img10.png"]);
    }

    #[test]
    fn queries() {
        let l = list(&[("Téléchargements", true, 0), ("photo.PNG", false, 5 << 20), ("film.mkv", false, 3 << 30), ("notes.txt", false, 10)]);
        assert_eq!(names(&l, Sort::Name, true, "telech"), ["Téléchargements"]);
        assert_eq!(names(&l, Sort::Name, true, "*.png"), ["photo.PNG"]);
        assert_eq!(names(&l, Sort::Name, true, ">1go"), ["film.mkv"]);
        assert_eq!(names(&l, Sort::Name, true, ">1mo <1go"), ["photo.PNG"]);
        assert_eq!(names(&l, Sort::Name, true, "o t"), ["notes.txt", "photo.PNG"]);
        assert_eq!(names(&l, Sort::Name, true, "?ilm*"), ["film.mkv"]);
        assert!(Query::parse("  ").is_empty() && !Query::parse("a").is_empty());
    }

    #[test]
    fn append_keeps_paths() {
        let mut a = list(&[("a.txt", false, 1)]);
        let mut b = Listing::new("D:\\autre".into());
        let w: Vec<u16> = "b.txt".encode_utf16().collect();
        b.push(&Raw { name: &w, attrs: 0, tag: 0, size: 2, stored: 2, modified: 1, created: 1 }, 0);
        a.append(b);
        assert_eq!(a.path(1), PathBuf::from("D:\\autre\\b.txt"));
        assert_eq!(a.path(0), PathBuf::from("C:\\x\\a.txt"));
    }
}
