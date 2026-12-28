//! Réglages gardés d'une fois sur l'autre, dans un simple fichier texte.

use crate::listing::Sort;
use crate::places::{Known, same};
use crate::theme::Mode;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum View {
    Details,
    List,
    Grid,
    Gallery,
}

impl View {
    pub const ALL: [View; 4] = [View::Details, View::List, View::Grid, View::Gallery];

    pub fn label(self) -> &'static str {
        ["Détails", "Liste", "Vignettes", "Galerie photo"][self as usize]
    }

    pub fn glyph(self) -> char {
        ['\u{E8FD}', '\u{E8C0}', '\u{F0E2}', '\u{E8B9}'][self as usize]
    }
}

/// Présentation d'un dossier.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub view: View,
    pub sort: Sort,
    pub ascending: bool,
    pub grouped: bool,
    /// Dossiers et fichiers mélangés, au lieu des dossiers en premier.
    pub mixed: bool,
}

impl Default for Look {
    fn default() -> Self {
        Look { view: View::Details, sort: Sort::Name, ascending: true, grouped: false, mixed: false }
    }
}

impl Look {
    fn encode(&self) -> String {
        format!("{},{},{},{},{}", self.view as u8, self.sort as u8, self.ascending as u8, self.grouped as u8, self.mixed as u8)
    }

    fn decode(text: &str) -> Option<Look> {
        let n: Vec<usize> = text.split(',').filter_map(|p| p.parse().ok()).collect();
        let [view, sort, ascending, grouped, ref rest @ ..] = n[..] else { return None };
        let sort = *Sort::ALL.get(sort)?;
        // Réglages d'avant le mélange : comme un tri choisi aujourd'hui.
        let mixed = rest.first().map_or(sort == Sort::Date, |m| *m != 0);
        Some(Look { view: *View::ALL.get(view)?, sort, ascending: ascending != 0, grouped: grouped != 0, mixed })
    }

    /// Trie selon une autre colonne, dans le sens le plus utile.
    pub fn sort_by(&mut self, sort: Sort) {
        self.sort = sort;
        // Les plus récents et les plus gros d'abord : c'est ce qu'on cherche.
        self.ascending = matches!(sort, Sort::Name | Sort::Kind);
        // Le plus récent est le plus récent, dossier ou fichier.
        self.mixed = sort == Sort::Date;
    }

    /// Mélange réellement appliqué : la galerie et les groupes de taille séparent toujours les dossiers.
    pub fn mixes(&self) -> bool {
        self.mixed && self.view != View::Gallery && !(self.grouped && self.sort == Sort::Size)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Visit {
    pub path: PathBuf,
    pub count: u32,
    pub last: i64,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub mode: Mode,
    pub accent: usize,
    pub backdrop: bool,
    pub compact: bool,
    pub hidden: bool,
    pub extensions: bool,
    pub folder_sizes: bool,
    pub session: bool,
    /// Montrer les dossiers de Claude Code et « Lancer Claude ici ».
    pub claude: bool,
    pub side: f32,
    pub preview: bool,
    pub preview_width: f32,
    /// Largeur des vignettes.
    pub zoom: f32,
    pub columns: [f32; 3],
    /// x, y, largeur, hauteur, en pixels de l'écran.
    pub window: Option<[i32; 4]>,
    pub maximized: bool,
    pub look: Look,
    pub looks: Vec<(PathBuf, Look)>,
    pub pins: Vec<PathBuf>,
    pub colors: Vec<(PathBuf, u32)>,
    pub tabs: Vec<String>,
    pub tab: usize,
    pub visits: Vec<Visit>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: Mode::Auto,
            accent: 0,
            backdrop: true,
            compact: false,
            hidden: false,
            extensions: true,
            folder_sizes: true,
            session: true,
            claude: false,
            side: 228.0,
            preview: false,
            preview_width: 300.0,
            zoom: 148.0,
            columns: [150.0, 130.0, 100.0],
            window: None,
            maximized: false,
            look: Look::default(),
            looks: Vec::new(),
            pins: Vec::new(),
            colors: Vec::new(),
            tabs: Vec::new(),
            tab: 0,
            visits: Vec::new(),
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("EXPLORATEUR_DONNEES").map(PathBuf::from);
    base.unwrap_or_else(|| PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Explorateur"))
}

fn file() -> PathBuf {
    data_dir().join("reglages.ini")
}

const MAX_LOOKS: usize = 400;
const MAX_VISITS: usize = 120;

impl Settings {
    pub fn load() -> Settings {
        // Sans choix enregistré, l'option suit la présence de Claude Code.
        let text = std::fs::read_to_string(file()).unwrap_or_default();
        Settings::parse(&text, || crate::claude::is_used())
    }

    /// Date du fichier : change quand une autre fenêtre enregistre.
    pub fn stamp() -> Option<std::time::SystemTime> {
        std::fs::metadata(file()).and_then(|m| m.modified()).ok()
    }

    fn parse(text: &str, claude: impl FnOnce() -> bool) -> Settings {
        let mut s = Settings::default();
        let mut chosen = false;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let yes = value == "1";
            let num = |old: f32, min: f32, max: f32| value.parse::<f32>().ok().filter(|v| v.is_finite()).map_or(old, |v| v.clamp(min, max));
            // « valeur|chemin » : le chemin peut contenir n'importe quoi sauf une barre verticale.
            let pair = || value.split_once('|').map(|(v, p)| (v, PathBuf::from(p)));
            match key {
                "theme" => s.mode = [Mode::Auto, Mode::Dark, Mode::Light][value.parse::<usize>().unwrap_or(0).min(2)],
                "accent" => s.accent = value.parse().unwrap_or(0).min(crate::theme::ACCENTS.len() - 1),
                "fond" => s.backdrop = yes,
                "compact" => s.compact = yes,
                "caches" => s.hidden = yes,
                "extensions" => s.extensions = yes,
                "tailles" => s.folder_sizes = yes,
                "session" => s.session = yes,
                "claude" => (s.claude, chosen) = (yes, true),
                "volet" => s.side = num(s.side, 150.0, 420.0),
                "apercu" => s.preview = yes,
                "apercu_largeur" => s.preview_width = num(s.preview_width, 220.0, 700.0),
                "zoom" => s.zoom = num(s.zoom, 80.0, 420.0),
                "colonnes" => {
                    for (c, v) in s.columns.iter_mut().zip(value.split(',')) {
                        *c = v.parse::<f32>().ok().filter(|v| v.is_finite()).map_or(*c, |v| v.clamp(60.0, 400.0));
                    }
                }
                "fenetre" => {
                    let n: Vec<i32> = value.split(',').filter_map(|v| v.parse().ok()).collect();
                    s.window = n.try_into().ok();
                }
                "maximisee" => s.maximized = yes,
                "vue" => s.look = Look::decode(value).unwrap_or_default(),
                "vue_dossier" => s.looks.extend(pair().and_then(|(v, p)| Some((p, Look::decode(v)?)))),
                "epingle" => s.pins.push(value.into()),
                "couleur" => s.colors.extend(pair().and_then(|(v, p)| Some((p, u32::from_str_radix(v, 16).ok()?)))),
                "onglet" => s.tabs.push(value.into()),
                "onglet_actif" => s.tab = value.parse().unwrap_or(0),
                "visite" => s.visits.extend(pair().and_then(|(v, path)| {
                    let (count, last) = v.split_once(',')?;
                    Some(Visit { path, count: count.parse().ok()?, last: last.parse().ok()? })
                })),
                _ => {}
            }
        }
        if !chosen {
            s.claude = claude();
        }
        s
    }

    fn encode(&self) -> String {
        let mut o = String::new();
        let mut put = |key: &str, value: &dyn std::fmt::Display| {
            let _ = writeln!(o, "{key}={value}");
        };
        put("theme", &(self.mode as u8));
        put("accent", &self.accent);
        put("fond", &(self.backdrop as u8));
        put("compact", &(self.compact as u8));
        put("caches", &(self.hidden as u8));
        put("extensions", &(self.extensions as u8));
        put("tailles", &(self.folder_sizes as u8));
        put("session", &(self.session as u8));
        put("claude", &(self.claude as u8));
        put("volet", &self.side.round());
        put("apercu", &(self.preview as u8));
        put("apercu_largeur", &self.preview_width.round());
        put("zoom", &self.zoom.round());
        put("colonnes", &format!("{:.0},{:.0},{:.0}", self.columns[0], self.columns[1], self.columns[2]));
        if let Some([x, y, w, h]) = self.window {
            put("fenetre", &format!("{x},{y},{w},{h}"));
        }
        put("maximisee", &(self.maximized as u8));
        put("vue", &self.look.encode());
        for (p, l) in &self.looks {
            put("vue_dossier", &format!("{}|{}", l.encode(), p.display()));
        }
        for p in &self.pins {
            put("epingle", &p.display());
        }
        for (p, c) in &self.colors {
            put("couleur", &format!("{c:06x}|{}", p.display()));
        }
        for t in &self.tabs {
            put("onglet", t);
        }
        put("onglet_actif", &self.tab);
        for v in &self.visits {
            put("visite", &format!("{},{}|{}", v.count, v.last, v.path.display()));
        }
        o
    }

    /// Écrit à côté puis remplace : une coupure ne laisse jamais un fichier à moitié écrit.
    pub fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(data_dir())?;
        let temp = data_dir().join(format!("reglages.{}.tmp", std::process::id()));
        std::fs::write(&temp, self.encode())?;
        std::fs::rename(temp, file())
    }

    pub fn look_of(&self, dir: &Path) -> Look {
        self.looks.iter().rev().find(|(p, _)| same(p, dir)).map_or_else(|| self.usual(dir), |l| l.1)
    }

    /// Présentation d'un dossier jamais réglé. Dans Téléchargements, le dernier arrivé est en haut.
    fn usual(&self, dir: &Path) -> Look {
        static DOWNLOADS: OnceLock<Option<PathBuf>> = OnceLock::new();
        let mut look = self.look;
        if DOWNLOADS.get_or_init(|| Known::Downloads.path()).as_ref().is_some_and(|d| same(d, dir)) {
            look.sort_by(Sort::Date);
        }
        look
    }

    pub fn set_look(&mut self, dir: &Path, look: Look) {
        self.looks.retain(|(p, _)| !same(p, dir));
        if look != self.usual(dir) {
            self.looks.push((dir.to_path_buf(), look));
        }
        if self.looks.len() > MAX_LOOKS {
            self.looks.remove(0);
        }
    }

    pub fn color_of(&self, dir: &Path) -> Option<u32> {
        if self.colors.is_empty() {
            return None;
        }
        self.colors.iter().find(|(p, _)| same(p, dir)).map(|c| c.1)
    }

    pub fn set_color(&mut self, dir: &Path, color: Option<u32>) {
        self.colors.retain(|(p, _)| !same(p, dir));
        self.colors.extend(color.map(|c| (dir.to_path_buf(), c)));
    }

    pub fn is_pinned(&self, path: &Path) -> bool {
        self.pins.iter().any(|p| same(p, path))
    }

    pub fn visit(&mut self, path: &Path, now: i64) {
        match self.visits.iter_mut().find(|v| same(&v.path, path)) {
            Some(v) => {
                v.count += 1;
                v.last = now;
            }
            None => self.visits.push(Visit { path: path.to_path_buf(), count: 1, last: now }),
        }
        if self.visits.len() > MAX_VISITS {
            self.visits.sort_by_key(|v| std::cmp::Reverse(v.last));
            self.visits.truncate(MAX_VISITS * 3 / 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_bad_values() {
        let mut s = Settings { mode: Mode::Light, zoom: 200.0, window: Some([-8, 4, 900, 700]), ..Default::default() };
        let look = Look { view: View::Gallery, sort: Sort::Size, ascending: false, grouped: true, mixed: true };
        s.set_look(Path::new("D:\\Été"), look);
        s.pins.push("D:\\a=b".into());
        s.set_color(Path::new("D:\\Été"), Some(0xff0000));
        s.visit(Path::new("D:\\x"), 5);
        s.visit(Path::new("d:\\X\\"), 9);
        assert_eq!(Settings::parse(&s.encode(), || true), s);
        // Des réglages d'avant l'option : elle suit la présence de Claude Code.
        assert!(Settings::parse("zoom=200\n", || true).claude && !Settings::parse("zoom=200\n", || false).claude);
        assert_eq!(s.look_of(Path::new("d:\\été\\")).view, View::Gallery);
        // Avant le mélange : un dossier trié par date l'adopte, un autre non.
        assert_eq!([Look::decode("0,1,0,0"), Look::decode("0,0,1,0")].map(|l| l.unwrap().mixed), [true, false]);
        // Téléchargements : le plus récent en haut, et un autre choix est retenu.
        if let Some(d) = Known::Downloads.path() {
            assert_eq!((s.look_of(&d).sort, s.look_of(&d).ascending), (Sort::Date, false));
            s.set_look(&d, Look::default());
            assert_eq!(s.look_of(&d), Look::default());
        }
        assert_eq!((s.visits[0].count, s.visits[0].last), (2, 9));
        let odd = Settings::parse("zoom=NaN\nvue=9,9,9,9\nfenetre=1,2\naccent=99\nvolet=1e9\nsans signe\n", || false);
        assert_eq!((odd.zoom, odd.look, odd.window), (148.0, Look::default(), None));
        assert!(odd.accent < 8 && odd.side == 420.0);
    }
}
