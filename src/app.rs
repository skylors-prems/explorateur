//! L'application, sans fenêtre : état, navigation, commandes et messages.
//! La souris et le clavier sont dans `input`, le dessin dans `paint`, `views`, `home` et `over`.

use crate::claude::Claude;
use crate::cmd::{Cmd, Place};
use crate::field::{Field, Mods};
use crate::format;
use crate::gfx::{Image, Pixels, Rect};
use crate::images::Images;
use crate::input::Hold;
use crate::integration::may_create;
use crate::kind::Kind;
use crate::listing::Listing;
use crate::ops::{self, Clash, Job, Outcome, Progress, Undo};
use crate::over::{Dialog, Menu, Over};
use crate::pane::{Pane, Search, Space, Visit};
use crate::places::{self, Drive, DriveKind, Known, same};
use crate::preview::{self, Preview};
use crate::settings::Settings;
use crate::shell::{self, Pasted, Program, Tool};
use crate::tasks::{self, Msg, Outbox, Recent, Scale, Weight, Work};
use crate::theme::{self, Mode, Theme};
use crate::trash;
use crate::ui::Ui;
use crate::wake::Waker;
use crate::watch::Watch;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;

/// Ce que seule la fenêtre peut faire.
#[derive(Debug, PartialEq)]
pub enum Request {
    Minimize,
    Maximize,
    Close,
    FullScreen,
    DragFiles(Vec<PathBuf>),
    NewWindow(Option<PathBuf>),
    /// Menu de Windows pour ces éléments, ou pour le fond du dossier.
    NativeMenu(Vec<PathBuf>, bool),
    Theme,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    List,
    Address,
    Search,
    Rename,
}

pub struct Tab {
    pub panes: Vec<Pane>,
    pub active: usize,
    /// Part de la largeur occupée par le premier volet.
    pub split: f32,
    pub id: u64,
}

pub struct Rename {
    pub path: PathBuf,
    pub field: Field,
    pub error: Option<&'static str>,
}

pub struct Toast {
    pub id: u64,
    pub text: String,
    pub glyph: char,
    pub bad: bool,
    pub undo: bool,
    pub until: f64,
    pub born: f64,
}

pub struct Running {
    pub id: u64,
    pub progress: Arc<Progress>,
    pub since: f64,
    /// Un « couper » : vider le presse-papiers à la fin.
    cut: bool,
    dest: Option<PathBuf>,
    quiet: bool,
    is_undo: bool,
}

pub struct App {
    pub ui: Ui,
    pub s: Settings,
    pub size: (f32, f32),
    pub scale: f32,
    pub out: Outbox,
    rx: Receiver<Msg>,
    pub images: Images,
    weigher: Option<Scale>,
    asked: Vec<PathBuf>,
    pub weights: HashMap<PathBuf, Weight>,
    pub tabs: Vec<Tab>,
    pub tab: usize,
    closed: Vec<Place>,
    pub drives: Vec<Drive>,
    pub claude: Claude,
    pub recent: Vec<Recent>,
    pub known: Vec<(Known, PathBuf)>,
    pub home: PathBuf,
    pub focus: Focus,
    pub address: Field,
    pub rename: Option<Rename>,
    rename_after: Option<PathBuf>,
    pub over: Option<Over>,
    pub menus: Vec<Menu>,
    /// Éléments visés par un menu ouvert ailleurs que sur la sélection.
    pub target: Option<Vec<PathBuf>>,
    pub toasts: Vec<Toast>,
    pub jobs: Vec<Running>,
    undo: Vec<Undo>,
    pub requests: Vec<Request>,
    pub window: HWND,
    pub preview: Option<Preview>,
    preview_asked: Option<(PathBuf, i64, (u32, u32))>,
    preview_flying: bool,
    pub preview_scroll: f32,
    pub programs: HashMap<u64, Vec<Program>>,
    pub hold: Hold,
    pub mods: Mods,
    pub typed: (Vec<char>, f64),
    pub cut: HashSet<PathBuf>,
    pub backdrop: Option<Pixels>,
    pub backdrop_image: Option<Image>,
    pub side_scroll: f32,
    pub side_height: f32,
    /// La souris est sur le côté : sa barre de défilement se montre.
    pub side_hot: bool,
    /// Rangées occupées par les filtres de recherche.
    pub chip_rows: u8,
    /// Emplacement survolé pendant un glisser-déposer, et depuis quand.
    pub drop_on: Option<(Place, Rect, f64)>,
    /// Où est dessiné le texte de chaque champ : adresse, recherche, nom, puis fenêtres.
    pub text_rects: [Rect; 8],
    pub tip_shown: bool,
    pub active_window: bool,
    pub maximized: bool,
    pub full_screen: bool,
    save_at: Option<f64>,
    keep_session: bool,
    /// Date des réglages lus ou enregistrés en dernier.
    stamp: Option<std::time::SystemTime>,
    next_id: u64,
    started: Instant,
}

/// Remet un chemin sous sa forme habituelle : `c:` devient `C:\`, sans barre finale ailleurs.
pub fn tidy(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().replace('/', "\\");
    let mut t = text.trim_end_matches('\\').to_owned();
    if t.len() == 2 && t.ends_with(':') {
        t = t.to_uppercase() + "\\";
    } else if t.as_bytes().get(1) == Some(&b':') {
        t = t[..1].to_uppercase() + &t[1..];
    }
    t.into()
}

impl App {
    pub fn new(s: Settings, start: Option<Place>, wake: Waker, still: bool) -> App {
        let (out, rx) = Outbox::new(wake.clone());
        let known = places::known_folders();
        let home = known.iter().find(|k| k.0 == Known::Home).map_or_else(|| PathBuf::from("C:\\"), |k| k.1.clone());
        let mut ui = Ui::new(Theme::new(true, theme::ACCENTS[0].1));
        ui.still = still;
        let mut app = App {
            ui,
            size: (1240.0, 780.0),
            scale: 1.0,
            images: Images::new(&wake),
            out,
            rx,
            weigher: None,
            asked: Vec::new(),
            weights: HashMap::new(),
            tabs: Vec::new(),
            tab: 0,
            closed: Vec::new(),
            drives: Vec::new(),
            claude: Claude::default(),
            recent: Vec::new(),
            known,
            home,
            focus: Focus::List,
            address: Field::default(),
            rename: None,
            rename_after: None,
            over: None,
            menus: Vec::new(),
            target: None,
            toasts: Vec::new(),
            jobs: Vec::new(),
            undo: Vec::new(),
            requests: Vec::new(),
            window: HWND::default(),
            preview: None,
            preview_asked: None,
            preview_flying: false,
            preview_scroll: 0.0,
            programs: HashMap::new(),
            hold: Hold::None,
            mods: Mods::default(),
            typed: (Vec::new(), 0.0),
            cut: HashSet::new(),
            backdrop: None,
            backdrop_image: None,
            side_scroll: 0.0,
            side_height: 0.0,
            side_hot: false,
            chip_rows: 1,
            drop_on: None,
            text_rects: Default::default(),
            tip_shown: false,
            active_window: true,
            maximized: false,
            full_screen: false,
            save_at: None,
            keep_session: start.is_none(),
            stamp: Settings::stamp(),
            next_id: 0,
            started: Instant::now(),
            s,
        };
        app.restyle();
        tasks::load_places(&app.out);
        let session: Vec<Place> = if start.is_none() && app.s.session { app.s.tabs.iter().map(|t| Place::decode(t)).collect() } else { Vec::new() };
        let first = if session.is_empty() { vec![start.unwrap_or(Place::Home)] } else { session };
        for place in first {
            let tab = app.make_tab(place);
            app.tabs.push(tab);
        }
        app.tab = if app.tabs.len() > 1 { app.s.tab.min(app.tabs.len() - 1) } else { 0 };
        app.load(app.tab, 0, false);
        app.load_claude();
        app.settle(Duration::from_millis(30), |a| !a.drives.is_empty());
        app
    }

    pub fn restyle(&mut self) {
        let dark = match self.s.mode {
            Mode::Auto => theme::system_is_dark(),
            Mode::Dark => true,
            Mode::Light => false,
        };
        let accent = theme::ACCENTS[self.s.accent].1;
        self.ui.t = Theme::new(dark, if accent == 0 { theme::system_accent() } else { accent });
        self.backdrop = None;
        self.backdrop_image = None;
        if self.s.backdrop {
            self.out.run(move |out| out.send(Msg::Backdrop(crate::backdrop::make(dark))));
        }
        self.requests.push(Request::Theme);
        self.redraw();
    }

    /// Cherche les dossiers où Claude a travaillé, si l'utilisateur s'en sert.
    pub fn load_claude(&mut self) {
        if self.s.claude {
            tasks::load_claude(&self.out, self.home.clone());
        } else {
            self.claude = Claude::default();
        }
        self.redraw();
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn redraw(&mut self) {
        self.ui.touch(Rect::new(0.0, 0.0, self.size.0, self.size.1));
    }

    /// Volet en cours de dessin.
    pub fn painting(&self) -> usize {
        (self.ui.area() == crate::ui::Area::Right) as usize
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.tab]
    }

    pub fn pane(&self) -> &Pane {
        let t = &self.tabs[self.tab];
        &t.panes[t.active]
    }

    pub fn pane_mut(&mut self) -> &mut Pane {
        let t = &mut self.tabs[self.tab];
        &mut t.panes[t.active]
    }

    /// Enregistre bientôt les réglages.
    pub fn changed(&mut self) {
        self.save_at = Some(self.now() + 0.8);
    }

    pub fn save(&mut self) {
        self.save_at = None;
        if self.keep_session {
            self.s.tabs = self.tabs.iter().map(|t| t.panes[t.active].place.encode()).collect();
            self.s.tab = self.tab;
        }
        if let Err(e) = self.s.save() {
            crate::log(&format!("réglages non enregistrés : {e}"));
        }
        self.stamp = Settings::stamp();
    }

    /// Reprend les réglages qu'une autre fenêtre a changés entre-temps.
    pub fn catch_up(&mut self) {
        let stamp = Settings::stamp();
        if stamp == self.stamp || self.save_at.is_some() {
            return;
        }
        self.stamp = stamp;
        let old = std::mem::replace(&mut self.s, Settings::load());
        if (old.mode, old.accent, old.backdrop) != (self.s.mode, self.s.accent, self.s.backdrop) {
            self.restyle();
        }
        if old.claude != self.s.claude {
            self.load_claude();
        }
        for p in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
            p.arrange(&self.s, &self.weights);
        }
        self.redraw();
    }

    // ------------------------------------------------ noms

    pub fn drive_of(&self, path: &Path) -> Option<&Drive> {
        // Un coffre est rangé dans un disque : il passe en premier.
        let inside = |d: &&Drive| same(&d.path, path) || ops::into_itself(std::slice::from_ref(&d.path), path);
        self.drives.iter().filter(|d| d.online()).find(inside).or_else(|| self.drives.iter().find(inside))
    }

    pub fn same_drive(&self, a: &Path, b: &Path) -> bool {
        let at = |p| self.drive_of(p).map(|d| &d.path);
        at(a).is_some() && at(a) == at(b)
    }

    pub fn in_vault(&self, path: &Path) -> bool {
        self.drive_of(path).is_some_and(|d| d.online())
    }

    pub fn title_of(&self, place: &Place) -> String {
        match place {
            Place::Home => "Accueil".into(),
            Place::Pc => "Ce PC".into(),
            Place::Trash => "Corbeille".into(),
            Place::Space(p) => format!("Espace · {}", self.title_of(&Place::Dir(p.clone()))),
            Place::Dir(p) => {
                if let Some(d) = self.drives.iter().find(|d| same(&d.path, p)) {
                    return d.title();
                }
                if let Some((k, _)) = self.known.iter().find(|(_, k)| same(k, p)) {
                    return k.label().into();
                }
                p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
            }
        }
    }

    /// Couleur du dossier : choisie, puis Claude, puis dossier connu.
    pub fn folder_color(&self, path: &Path) -> u32 {
        if let Some(c) = self.s.color_of(path) {
            return c;
        }
        if self.claude.contains(path) {
            return theme::CLAUDE;
        }
        self.known.iter().find(|(_, k)| same(k, path)).map_or(theme::FOLDER, |(k, _)| k.color())
    }

    // ------------------------------------------------ onglets et navigation

    fn make_tab(&mut self, place: Place) -> Tab {
        Tab { panes: vec![Pane::new(place)], active: 0, split: 0.5, id: self.id() }
    }

    pub fn open_tab(&mut self, place: Place, show: bool) {
        let tab = self.make_tab(place);
        let at = (self.tab + 1).min(self.tabs.len());
        self.tabs.insert(at, tab);
        if show {
            self.show_tab(at);
        }
        self.changed();
        self.redraw();
    }

    pub fn show_tab(&mut self, i: usize) {
        self.commit_rename();
        self.tab = i.min(self.tabs.len() - 1);
        self.focus = Focus::List;
        for p in 0..self.tab().panes.len() {
            let pane = &mut self.tabs[self.tab].panes[p];
            pane.born = self.ui.now;
            if pane.visit == 0 {
                self.load(self.tab, p, false);
            }
        }
        self.changed();
        self.redraw();
    }

    pub fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            self.requests.push(Request::Close);
            return;
        }
        let t = self.tabs.remove(i);
        self.closed.push(t.panes[t.active].place.clone());
        let next = if self.tab > i { self.tab - 1 } else { self.tab };
        self.show_tab(next);
    }

    /// Va à un endroit dans le volet actif.
    pub fn go(&mut self, place: Place) {
        let place = match place {
            Place::Dir(p) => Place::Dir(tidy(&p)),
            other => other,
        };
        self.commit_rename();
        self.focus = Focus::List;
        let pane = self.pane_mut();
        if pane.place == place && pane.search.is_none() && pane.error.is_none() {
            return self.reload();
        }
        let here = pane.here();
        pane.back.push(here);
        if pane.back.len() > 100 {
            pane.back.remove(0);
        }
        pane.ahead.clear();
        self.travel(Visit { place, scroll: 0.0, focus: None });
    }

    fn travel(&mut self, to: Visit) {
        let from = self.pane().dir();
        self.pane_mut().leave_to(to);
        // En remontant, le dossier d'où l'on vient reste repéré.
        if let (Some(from), Some(here)) = (from, self.pane().dir())
            && from.parent() == Some(&here)
        {
            self.pane_mut().wanted = vec![from];
        }
        self.preview_scroll = 0.0;
        self.load(self.tab, self.tab().active, false);
        self.changed();
    }

    fn history(&mut self, forward: bool) {
        let pane = self.pane_mut();
        if pane.search.is_some() && !forward {
            return self.end_search();
        }
        let here = pane.here();
        let (from, to) = if forward { (&mut pane.ahead, &mut pane.back) } else { (&mut pane.back, &mut pane.ahead) };
        if let Some(v) = from.pop() {
            to.push(here);
            self.commit_rename();
            self.travel(v);
        }
    }

    /// Ouvre un dossier ou un fichier désigné par un chemin écrit à la main.
    pub fn go_text(&mut self, text: &str) {
        let t = text.trim().trim_matches('"');
        let place = match t.to_lowercase().as_str() {
            "" => return,
            "accueil" => Place::Home,
            "ce pc" | "pc" => Place::Pc,
            "corbeille" => Place::Trash,
            _ => {
                let mut p = PathBuf::from(places::expand(t));
                if let Ok(rest) = p.strip_prefix("~") {
                    p = self.home.join(rest);
                }
                let mut p = tidy(&p);
                if !p.is_absolute() {
                    p = self.pane().dir().unwrap_or_else(|| self.home.clone()).join(p);
                }
                if p.is_dir() {
                    Place::Dir(p)
                } else if p.is_file() {
                    return self.show_file(&p);
                } else {
                    return self.toast(&format!("Introuvable : {t}"), '\u{E783}', true);
                }
            }
        };
        self.go(place);
    }

    /// Montre un fichier dans son dossier.
    pub fn show_file(&mut self, path: &Path) {
        if let Some(dir) = path.parent() {
            self.go(Place::Dir(dir.into()));
            self.pane_mut().wanted = vec![path.into()];
            self.reload();
        }
    }

    pub fn load(&mut self, tab: usize, pane: usize, keep: bool) {
        let visit = self.id();
        let now = self.ui.now;
        let p = &mut self.tabs[tab].panes[pane];
        p.visit = visit;
        p.loading = Some(now);
        p.stale = None;
        if !keep {
            p.born = now;
            self.images.cancel_pending();
        }
        match p.place.clone() {
            Place::Dir(dir) => {
                p.look = self.s.look_of(&dir);
                if !keep {
                    self.s.visit(&dir, format::now());
                }
                tasks::load_folder(&self.out, visit, dir);
                // La plupart des dossiers sont lus en une ou deux millisecondes :
                // attendre un instant évite d'afficher une image vide.
                self.settle(Duration::from_millis(if keep { 0 } else { 14 }), |a| {
                    a.tabs.get(tab).and_then(|t| t.panes.get(pane)).is_none_or(|p| p.loading.is_none())
                });
            }
            Place::Trash => {
                p.look = crate::settings::Look { sort: crate::listing::Sort::Date, ascending: false, mixed: true, ..Default::default() };
                tasks::load_trash(&self.out, visit);
                self.settle(Duration::from_millis(14), |a| a.pane().loading.is_none());
            }
            Place::Space(root) => {
                let survey = crate::space::survey(&self.out, visit, root);
                p.space = Some(Space { survey: Some(survey), ..Default::default() });
            }
            Place::Home | Place::Pc => {
                p.loading = None;
                p.fill(Listing::default(), &self.s, &self.weights, false);
                p.goal = 0.0;
                self.refresh_places();
            }
        }
        self.redraw();
    }

    pub fn refresh_places(&mut self) {
        tasks::load_places(&self.out);
        let vaults = self.drives.iter().filter(|d| d.online()).map(|d| d.path.clone()).collect();
        tasks::load_recent(&self.out, vaults);
    }

    /// Relit le volet actif sans perdre la sélection.
    pub fn reload(&mut self) {
        if self.pane().search.is_some() {
            return self.launch_search();
        }
        self.load(self.tab, self.tab().active, true);
    }

    /// Traite les messages jusqu'à `done` ou jusqu'à la fin du délai.
    pub fn settle(&mut self, limit: Duration, done: impl Fn(&App) -> bool) {
        let end = Instant::now() + limit;
        while !done(self) {
            let left = end.saturating_duration_since(Instant::now());
            let Ok(msg) = self.rx.recv_timeout(left) else { return };
            self.receive(msg);
        }
    }

    // ------------------------------------------------ messages

    /// Un fil a terminé quelque chose.
    pub fn woken(&mut self) {
        self.out.wake.take();
        let start = Instant::now();
        while let Ok(msg) = self.rx.try_recv() {
            self.receive(msg);
            // Laisser passer la souris et le clavier entre deux gros paquets.
            if start.elapsed() > Duration::from_millis(12) {
                self.out.wake.wake();
                break;
            }
        }
        let now = self.ui.now;
        let mut stale = false;
        for pane in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
            if pane.watch.as_ref().is_some_and(Watch::take) {
                pane.stale.get_or_insert(now + 0.15);
                stale = true;
            }
        }
        let (mut any, mut icon) = (false, false);
        for (key, _) in self.images.collect() {
            any = true;
            // Les icônes de disque apparaissent aussi dans les onglets et sur le côté.
            icon |= matches!(key, crate::images::Key::File(p, _) if self.drives.iter().any(|d| d.icon.as_ref() == Some(p)));
        }
        if icon {
            self.redraw();
        } else if stale || any {
            self.redraw_main();
        }
    }

    pub fn redraw_main(&mut self) {
        let f = self.frame();
        self.ui.touch(f.main);
        self.ui.touch(f.status);
        if f.preview.w > 0.0 {
            self.ui.touch(f.preview);
        }
        if self.over.is_some() {
            self.redraw();
        }
    }

    fn receive(&mut self, msg: Msg) {
        match msg {
            Msg::Folder { visit, result, watch } => {
                let Some((t, p)) = self.find(visit) else { return };
                let pane = &mut self.tabs[t].panes[p];
                let keep = pane.watch.is_some() || pane.loading.is_some_and(|since| pane.born < since);
                pane.loading = None;
                pane.watch = watch;
                match result {
                    Ok(list) => {
                        pane.error = None;
                        if let Some(s) = &mut pane.search {
                            s.folder = Some(list);
                            return;
                        }
                        pane.fill(list, &self.s, &self.weights, keep);
                    }
                    Err(e) => {
                        pane.fill(Listing::default(), &self.s, &self.weights, false);
                        pane.error = Some(e);
                    }
                }
                self.after_fill(t, p);
            }
            Msg::Trash { visit, items } => {
                let Some((t, p)) = self.find(visit) else { return };
                let pane = &mut self.tabs[t].panes[p];
                pane.loading = None;
                let list = tasks::trash_listing(&items);
                pane.trash = items;
                pane.fill(list, &self.s, &self.weights, false);
                self.after_fill(t, p);
            }
            Msg::Found { search, batch } => {
                let (s, weights) = (&self.s, &self.weights);
                for pane in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
                    let Some(hunt) = pane.search.as_mut().filter(|h| h.id == search) else { continue };
                    if std::mem::take(&mut hunt.outdated) {
                        pane.fill(Listing::default(), s, weights, false);
                    }
                    let old = pane.list.len();
                    let mut list = std::mem::take(&mut pane.list);
                    list.append(batch);
                    list.make_keys();
                    if old == 0 {
                        pane.fill(list, s, weights, false);
                    } else {
                        pane.fill(list, s, weights, true);
                    }
                    break;
                }
                self.redraw_main();
            }
            Msg::Searched { search } => {
                let (s, weights) = (&self.s, &self.weights);
                for pane in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
                    if let Some(hunt) = pane.search.as_mut().filter(|h| h.id == search) {
                        hunt.running = false;
                        if std::mem::take(&mut hunt.outdated) {
                            pane.fill(Listing::default(), s, weights, false);
                        }
                    }
                }
                self.redraw_main();
            }
            Msg::Weighed(path, weight) => {
                for pane in &self.tabs[self.tab].panes {
                    pane.heaviest.set(pane.heaviest.get().max(weight.bytes));
                }
                self.weights.insert(path, weight);
                let (s, weights) = (&self.s, &self.weights);
                for pane in &mut self.tabs[self.tab].panes {
                    if pane.look.sort == crate::listing::Sort::Size && pane.is_list() {
                        pane.arrange(s, weights);
                    }
                }
                self.redraw_main();
            }
            Msg::Ratios { visit, ratios } => {
                let Some((t, p)) = self.find(visit) else { return };
                let pane = &mut self.tabs[t].panes[p];
                pane.ratios.extend(ratios);
                pane.relay();
                self.redraw_main();
            }
            Msg::Drives(mut d) => {
                // Un disque lent à répondre garde ce qu'on savait de lui.
                for new in d.iter_mut().filter(|n| n.total == 0 && n.letter.is_some()) {
                    if let Some(old) = self.drives.iter().find(|o| o.letter == new.letter && o.total > 0) {
                        *new = old.clone();
                    }
                }
                if d != self.drives {
                    self.drives = d;
                    self.redraw();
                }
            }
            // La réponse a pu être demandée juste avant que l'option soit coupée.
            Msg::Claude(c) => {
                if self.s.claude {
                    self.claude = c;
                    self.redraw();
                }
            }
            Msg::Recent(r) => {
                self.recent = r;
                self.redraw_main();
            }
            Msg::Backdrop(p) => {
                self.backdrop = p;
                self.backdrop_image = None;
                self.redraw();
            }
            Msg::Preview(p) => {
                self.preview_flying = false;
                self.preview = Some(*p);
                self.preview_scroll = 0.0;
                self.redraw_main();
            }
            Msg::Map { visit, map, finished } => {
                let Some((t, p)) = self.find(visit) else { return };
                let pane = &mut self.tabs[t].panes[p];
                if finished {
                    pane.loading = None;
                }
                if let Some(s) = &mut pane.space {
                    // Rester au même endroit pendant que la carte se complète.
                    let here = (s.at != 0).then(|| s.map.path(s.at));
                    s.map = map;
                    s.finished = finished;
                    s.at = here.and_then(|h| (0..s.map.nodes.len() as u32).find(|&i| s.map.nodes[i as usize].kind == Kind::Folder && s.map.path(i) == h)).unwrap_or(0);
                }
                self.redraw_main();
            }
            Msg::Done { job, outcome } => self.finished(job, outcome),
            Msg::Programs(ext, list) => {
                self.programs.insert(ext, list);
                self.menu_programs(ext);
                self.redraw();
            }
            Msg::Locks(id, found) => self.locks_found(id, found),
            Msg::Replaced { on, wanted } if on != wanted => self.toast("Rien n'a changé.", '\u{E946}', false),
            Msg::Replaced { on, .. } => self.say_opener(on),
            Msg::Failed(e) => self.toast(&e, '\u{E783}', true),
            Msg::Note(t) => self.toast(&t, '\u{E930}', false),
        }
    }

    fn find(&self, visit: u64) -> Option<(usize, usize)> {
        self.tabs.iter().enumerate().find_map(|(t, tab)| Some((t, tab.panes.iter().position(|p| p.visit == visit)?)))
    }

    fn after_fill(&mut self, t: usize, p: usize) {
        let pane = &self.tabs[t].panes[p];
        if pane.look.view == crate::settings::View::Gallery {
            self.ask_ratios(t, p);
        }
        // Un dossier tout juste créé : proposer son nom.
        if let Some(path) = self.rename_after.take() {
            let pane = &self.tabs[t].panes[p];
            if pane.focus.and_then(|f| pane.path(f)).is_some_and(|f| f == path) {
                self.start_rename();
            } else {
                self.rename_after = Some(path);
            }
        }
        let pane = &mut self.tabs[t].panes[p];
        if let Some(f) = pane.focus.filter(|_| pane.count > 0) {
            pane.reveal_later = Some(f);
        }
        self.redraw();
    }

    fn ask_ratios(&mut self, t: usize, p: usize) {
        let pane = &self.tabs[t].panes[p];
        let files: Vec<(u32, PathBuf)> = pane
            .order
            .iter()
            .filter(|&&i| {
                let it = &pane.list.items[i as usize];
                it.kind == Kind::Image && !it.remote() && !pane.ratios.contains_key(&i)
            })
            .take(4000)
            .map(|&i| (i, pane.list.path(i as usize)))
            .collect();
        if !files.is_empty() {
            tasks::load_ratios(&self.out, pane.visit, files);
        }
    }

    // ------------------------------------------------ recherche

    pub fn start_search(&mut self, everywhere: bool) {
        self.commit_rename();
        self.focus = Focus::Search;
        let pane = self.pane_mut();
        match &mut pane.search {
            Some(s) => s.field.select_all(),
            None => {
                let folder = matches!(pane.place, Place::Dir(_)).then(|| std::mem::take(&mut pane.list));
                pane.sieve = Default::default();
                pane.search = Some(Search { everywhere: everywhere || folder.is_none(), folder, ..Default::default() });
                // Rien à chercher encore : garder le contenu du dossier sous les yeux.
                self.blank_search();
            }
        }
        self.redraw();
    }

    fn blank_search(&mut self) {
        let t = &mut self.tabs[self.tab];
        let pane = &mut t.panes[t.active];
        if let Some(s) = &mut pane.search {
            s.hunt = None;
            s.running = false;
            s.outdated = false;
            let list = match (&pane.place, s.folder.as_ref()) {
                (Place::Dir(d), Some(_)) => Listing::read(d).unwrap_or_default(),
                _ => Listing::default(),
            };
            pane.fill(list, &self.s, &self.weights, false);
        }
    }

    pub fn end_search(&mut self) {
        self.focus = Focus::List;
        let t = &mut self.tabs[self.tab];
        let pane = &mut t.panes[t.active];
        if let Some(s) = pane.search.take() {
            let picked = pane.selected_paths();
            let here = pane.dir();
            pane.sieve = Default::default();
            pane.wanted = picked.into_iter().filter(|p| p.parent().map(Into::into) == here).collect();
            pane.fill(s.folder.unwrap_or_default(), &self.s, &self.weights, false);
            // Le dossier a pu changer pendant la recherche.
            if pane.is_list() {
                pane.stale = Some(self.ui.now);
            }
        }
        self.redraw();
    }

    /// La demande a changé : relancer après une courte pause.
    pub fn search_changed(&mut self, wait: f64) {
        let now = self.ui.now;
        if let Some(s) = &mut self.pane_mut().search {
            s.due = Some(now + wait);
        }
        self.redraw();
    }

    fn launch_search(&mut self) {
        let id = self.id();
        let hidden = self.s.hidden;
        let place = self.pane().place.clone();
        let everywhere: Vec<PathBuf> =
            self.drives.iter().filter(|d| d.kind == DriveKind::Fixed || d.kind == DriveKind::Usb).map(|d| d.path.clone()).collect();
        let out = self.out.clone();
        let Some(s) = &mut self.pane_mut().search else { return };
        s.due = None;
        if s.is_blank() {
            return self.blank_search();
        }
        let roots = match (&place, s.everywhere) {
            (Place::Dir(d), false) => vec![d.clone()],
            _ => everywhere,
        };
        let text = s.field.string();
        let inside = (s.inside && text.trim().chars().count() > 1).then(|| text.trim().to_owned());
        if s.inside && inside.is_none() {
            return;
        }
        s.id = id;
        s.running = true;
        s.outdated = true;
        s.hunt = Some(tasks::search(&out, id, roots, s.query(), inside, hidden));
        self.redraw();
    }

    // ------------------------------------------------ actions sur les fichiers

    /// Éléments visés par la prochaine commande.
    pub fn targets(&self) -> Vec<PathBuf> {
        self.target.clone().unwrap_or_else(|| self.pane().selected_paths())
    }

    /// Dossier où agir : celui qui est visé, sinon celui du volet.
    fn workplace(&self) -> Option<PathBuf> {
        match &self.targets()[..] {
            [one] if one.is_dir() => Some(one.clone()),
            _ => self.pane().dir(),
        }
    }

    pub fn toast(&mut self, text: &str, glyph: char, bad: bool) {
        let (id, now) = (self.id(), self.ui.now);
        let stay = if bad { 7.0 } else { 3.5 };
        self.toasts.push(Toast { id, text: text.into(), glyph, bad, undo: false, until: now + stay, born: now });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
        self.redraw();
    }

    fn begin(&mut self, title: &'static str, dest: Option<PathBuf>, cut: bool) -> (u64, Arc<Progress>) {
        let id = self.id();
        let progress = Progress::new(title);
        self.jobs.push(Running {
            id,
            progress: progress.clone(),
            since: self.now(),
            cut,
            dest,
            quiet: false,
            is_undo: false,
        });
        // Un dossier surveillé ou lu ne pourrait pas être déplacé.
        (id, progress)
    }

    fn start(&mut self, job: Job, cut: bool) {
        self.launch(job, cut, false);
    }

    /// `insist` : laisser Windows s'expliquer avec les fichiers pris par d'autres.
    pub fn launch(&mut self, job: Job, cut: bool, insist: bool) {
        let dest = match &job {
            Job::Copy { dest, .. } | Job::Move { dest, .. } => Some(dest.clone()),
            _ => None,
        };
        let moved: Vec<PathBuf> = match &job {
            Job::Move { sources, .. } | Job::Recycle(sources) | Job::Erase(sources) => sources.clone(),
            Job::Exact(pairs) | Job::Rest { pairs, .. } => pairs.iter().map(|p| p.0.clone()).collect(),
            Job::Copy { .. } => Vec::new(),
        };
        self.release(&moved);
        let (id, progress) = self.begin(job.title(), dest, cut);
        let work = if insist { Work::Insist(job) } else { Work::Do(job) };
        tasks::run_job(&self.out, id, work, self.window, progress);
    }

    /// Cesse de surveiller les dossiers sur le point d'être déplacés ou supprimés.
    fn release(&mut self, moved: &[PathBuf]) {
        for pane in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
            if pane.dir().is_some_and(|d| ops::into_itself(moved, &d)) {
                pane.watch = None;
            }
        }
    }

    /// Copie ou déplace vers `dest`, en demandant quoi faire des noms déjà pris.
    pub fn transfer(&mut self, sources: Vec<PathBuf>, dest: PathBuf, moving: bool, cut: bool) {
        if sources.is_empty() {
            return;
        }
        if ops::into_itself(&sources, &dest) {
            return self.toast("Un dossier ne peut pas aller dans lui-même.", '\u{E783}', true);
        }
        let same_place = sources.iter().all(|s| s.parent() == Some(&dest));
        if moving && same_place {
            return;
        }
        let taken = ops::clashes(&sources, &dest);
        if !taken.is_empty() {
            self.over = Some(Over::Dialog(Dialog::Clash { sources, dest, moving, cut, taken }));
            return self.redraw();
        }
        self.transfer_now(sources, dest, moving, cut, if same_place { Clash::KeepBoth } else { Clash::Replace });
    }

    pub fn transfer_now(&mut self, sources: Vec<PathBuf>, dest: PathBuf, moving: bool, cut: bool, clash: Clash) {
        let job = if moving { Job::Move { sources, dest, clash } } else { Job::Copy { sources, dest, clash } };
        self.start(job, cut);
    }

    pub fn erase(&mut self, paths: Vec<PathBuf>) {
        self.start(Job::Erase(paths), false);
    }

    pub fn rename_all(&mut self, pairs: Vec<(PathBuf, PathBuf)>) {
        if !pairs.is_empty() {
            self.start(Job::Exact(pairs), false);
        }
    }

    fn finished(&mut self, id: u64, outcome: Outcome) {
        let Some(at) = self.jobs.iter().position(|j| j.id == id) else { return };
        let job = self.jobs.remove(at);
        let n = outcome.done;
        if job.cut && outcome.error.is_none() && !outcome.cancelled && outcome.blocked.is_none() {
            shell::clear_clipboard(self.window);
            self.cut.clear();
        }
        if let Some((paths, retry)) = outcome.blocked {
            self.show_locks(paths, Some(retry), job.cut);
        } else if let Some(e) = &outcome.error {
            self.toast(&format!("{} : {e}", job.progress.title), '\u{E783}', true);
        } else if outcome.cancelled {
            self.toast(&format!("{} interrompue", job.progress.title).replace("Renommage interrompue", "Renommage interrompu"), '\u{E711}', false);
        } else if !job.quiet && n > 0 {
            // Un seul élément : son nom, plus parlant que « 1 élément ».
            let only = outcome.fresh.first().filter(|_| n == 1).and_then(|p| p.file_name());
            let what = only.map_or_else(|| format::plural(n, "élément", "éléments"), |name| format!("« {} »", name.to_string_lossy()));
            let place = job.dest.as_ref().map(|d| self.title_of(&Place::Dir(d.clone()))).unwrap_or_default();
            let (text, glyph) = match job.progress.title {
                "Copie" => (format!("{what} copié{} dans {place}", if n > 1 { "s" } else { "" }), '\u{E8C8}'),
                "Déplacement" => (format!("{what} déplacé{} dans {place}", if n > 1 { "s" } else { "" }), '\u{E8DE}'),
                "Mise à la corbeille" => (format!("{what} à la corbeille"), '\u{E74D}'),
                "Suppression" => (format!("{what} supprimé{} pour toujours", if n > 1 { "s" } else { "" }), '\u{E74D}'),
                "Compression" => ("Archive créée".into(), '\u{F012}'),
                "Extraction" if n == 1 => (format!("Extrait dans {what}"), '\u{E8B7}'),
                "Extraction" => (format!("{n} archives extraites"), '\u{E8B7}'),
                "Restauration" => (format!("{what} restauré{}", if n > 1 { "s" } else { "" }), '\u{E7A7}'),
                "Vidage" => ("Corbeille vidée".into(), '\u{E74D}'),
                t => (format!("{t} terminé"), '\u{E73E}'),
            };
            // Un renommage se voit déjà dans la liste.
            if job.progress.title != "Renommage" || n > 1 {
                self.toast(&text, glyph, false);
            }
        }
        if let Some(u) = outcome.undo.filter(|_| !job.is_undo) {
            self.undo.push(u);
            if self.undo.len() > 50 {
                self.undo.remove(0);
            }
            if let Some(t) = self.toasts.last_mut().filter(|t| !t.bad) {
                t.undo = true;
                t.until += 3.0;
            }
        }
        // Montrer tout de suite ce qui vient d'arriver.
        let (tab, now) = (self.tab, self.ui.now);
        for t in 0..self.tabs.len() {
            for p in 0..self.tabs[t].panes.len() {
                let pane = &mut self.tabs[t].panes[p];
                let here: Vec<PathBuf> = match pane.dir() {
                    Some(d) => outcome.fresh.iter().filter(|f| f.parent() == Some(&d)).cloned().collect(),
                    None => Vec::new(),
                };
                if !here.is_empty() && t == tab {
                    pane.wanted = here;
                }
                pane.stale = Some(now);
            }
        }
        self.weights.clear();
        self.asked.clear();
        self.refresh_places();
        self.redraw();
        self.tick();
    }

    pub fn paste(&mut self) {
        let Some(dir) = self.workplace_for_paste() else {
            return self.toast("Ouvre d'abord un dossier pour y coller.", '\u{E77F}', true);
        };
        let write = |name: &str, data: &[u8]| {
            may_create(&dir)?;
            let path = trash::free_name(&dir, name, false);
            std::fs::write(&path, data).map(|()| path).map_err(|e| tasks::explain(&e))
        };
        let made = match shell::paste(self.window) {
            Pasted::Files(files, cut) => return self.transfer(files, dir, cut, cut),
            Pasted::Png(png) => write(&format!("Image {}.png", format::stamp(format::now())), &png),
            Pasted::Text(text) => write(&format!("Texte {}.txt", format::stamp(format::now())), text.as_bytes()),
            Pasted::Nothing => return self.toast("Rien à coller.", '\u{E77F}', false),
        };
        match made {
            Ok(path) => self.created(path, false),
            Err(e) => self.toast(&e, '\u{E783}', true),
        }
    }

    fn workplace_for_paste(&self) -> Option<PathBuf> {
        match &self.target {
            Some(t) if t.len() == 1 && t[0].is_dir() => Some(t[0].clone()),
            _ => self.pane().dir(),
        }
    }

    fn created(&mut self, path: PathBuf, rename: bool) {
        self.undo.push(Undo::Created(vec![path.clone()]));
        if self.pane().search.is_some() {
            self.end_search();
        }
        self.pane_mut().wanted = vec![path.clone()];
        if rename {
            self.rename_after = Some(path);
        }
        self.reload();
        self.settle(Duration::from_millis(60), |a| a.pane().loading.is_none());
    }

    fn create(&mut self, folder: bool) {
        let Some(dir) = self.pane().dir() else {
            return self.toast("Ouvre d'abord un dossier.", '\u{E8F4}', true);
        };
        if let Err(e) = may_create(&dir) {
            return self.toast(&e, '\u{E783}', true);
        }
        let path = trash::free_name(&dir, if folder { "Nouveau dossier" } else { "Nouveau texte.txt" }, folder);
        let made = if folder { std::fs::create_dir(&path) } else { std::fs::write(&path, "") };
        match made {
            Ok(()) => self.created(path, true),
            Err(e) => self.toast(&tasks::explain(&e), '\u{E783}', true),
        }
    }

    // ------------------------------------------------ renommer

    pub fn start_rename(&mut self) {
        let pane = self.pane();
        if pane.place == Place::Trash && pane.search.is_none() {
            return;
        }
        if pane.count > 1 {
            let paths = pane.selected_paths();
            self.over = Some(Over::Dialog(Dialog::batch(paths)));
            return self.redraw();
        }
        let Some(at) = pane.focus else { return };
        let (Some(path), Some(item)) = (pane.path(at), pane.item(at)) else { return };
        let name = String::from_utf16_lossy(pane.name(at));
        let mut field = Field::new(&name);
        // Présélectionner le nom sans l'extension.
        let stem = if item.is_dir() { None } else { name.rfind('.').filter(|&i| i > 0) };
        field.select(0..stem.map_or(usize::MAX, |i| name[..i].encode_utf16().count()));
        self.rename = Some(Rename { path, field, error: None });
        self.focus = Focus::Rename;
        self.pane_mut().reveal_later = Some(at);
        self.redraw();
    }

    pub fn commit_rename(&mut self) {
        let Some(r) = self.rename.take() else { return };
        self.focus = Focus::List;
        self.redraw();
        let name = r.field.string().trim_end().to_owned();
        if r.path.file_name().is_some_and(|n| n.to_string_lossy() == name) {
            return;
        }
        if let Some(why) = ops::bad_name(&name) {
            return self.toast(why, '\u{E783}', true);
        }
        let to = r.path.with_file_name(&name);
        // Un simple changement de majuscules vise le même fichier : ce n'est pas un doublon.
        if to.symlink_metadata().is_ok() && !same(&to, &r.path) {
            return self.toast(&format!("« {name} » existe déjà ici."), '\u{E783}', true);
        }
        self.pane_mut().wanted = vec![to.clone()];
        self.start(Job::Exact(vec![(r.path, to)]), false);
    }

    // ------------------------------------------------ ouvrir

    pub fn activate(&mut self, at: usize, tab: bool) {
        let pane = self.pane();
        let (Some(path), Some(item)) = (pane.path(at), pane.item(at).copied()) else { return };
        if pane.place == Place::Trash && pane.search.is_none() {
            return self.toast("Restaure cet élément pour l'ouvrir.", '\u{E7A7}', false);
        }
        self.open_path(path, item.is_dir(), tab);
    }

    pub fn open_path(&mut self, path: PathBuf, is_dir: bool, tab: bool) {
        // Un raccourci vers un dossier s'ouvre ici, pas dans une autre fenêtre.
        let link = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        let folder = if is_dir { Some(path.clone()) } else { link.then(|| shell::link_target(&path)).flatten().filter(|t| t.is_dir()) };
        match folder {
            Some(d) if tab => self.open_tab(Place::Dir(tidy(&d)), true),
            Some(d) => self.go(Place::Dir(d)),
            None => {
                let out = self.out.clone();
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.toast(&format!("Ouverture de {name}"), '\u{E8E5}', false);
                if let Some(t) = self.toasts.last_mut() {
                    t.until = self.ui.now + 1.6;
                }
                shell::open(&path, None, move |e| out.send(Msg::Failed(format!("Impossible d'ouvrir {name} : {e}"))));
            }
        }
    }

    // ------------------------------------------------ commandes

    pub fn can(&self, cmd: Cmd) -> bool {
        use Cmd::*;
        let pane = self.pane();
        let some = self.target.is_some() || pane.count > 0;
        let in_trash = pane.place == Place::Trash && self.target.is_none();
        let dir = pane.dir().is_some();
        match cmd {
            Back => !pane.back.is_empty() || pane.search.is_some(),
            Forward => !pane.ahead.is_empty(),
            Up => pane.place != Place::Home,
            ReopenTab => !self.closed.is_empty(),
            CloseOthers | NextTab | PrevTab => self.tabs.len() > 1,
            OtherPane => self.tab().panes.len() > 1,
            Cut | Copy | Duplicate | Rename | Recycle | Compress | OpenTab | OpenSplit | OpenWith | Extract => some && !in_trash,
            Open | Erase | CopyPath | CopyName | Properties | More | ShowInFolder => some || (dir && matches!(cmd, CopyPath | Properties | More)),
            Locks => (some || dir) && !in_trash,
            Restore => in_trash && some,
            RestoreAll => in_trash && !pane.list.is_empty(),
            Paste => (dir || self.target.is_some()) && shell::can_paste(),
            NewFolder | NewText => dir,
            SelectAll | Invert => pane.is_list() && !pane.order.is_empty(),
            Undo => !self.undo.is_empty(),
            Pin | Unpin => dir || some,
            Color(_) => some,
            View(_) | Sort(_) | Flip | Group => pane.is_list(),
            FoldersFirst => pane.is_list() && pane.look.view != crate::settings::View::Gallery,
            Unfilter => !pane.sieve.is_empty(),
            QuickLook => pane.focus.is_some(),
            Claude => self.s.claude,
            Code => shell::has_code(),
            _ => true,
        }
    }

    pub fn run(&mut self, cmd: Cmd) {
        use Cmd::*;
        if !self.can(cmd) {
            return;
        }
        match cmd {
            Back => self.history(false),
            Forward => self.history(true),
            Up => self.go_up(),
            Refresh => {
                self.weights.clear();
                self.asked.clear();
                self.images.reset_missing();
                self.refresh_places();
                self.reload();
            }
            Home => self.go(Place::Home),
            Pc => self.go(Place::Pc),
            Trash => self.go(Place::Trash),
            NewTab => self.open_tab(Place::Home, true),
            CloseTab => self.close_tab(self.tab),
            CloseOthers => {
                let keep = self.tabs.remove(self.tab);
                self.closed.extend(self.tabs.drain(..).map(|t| t.panes[t.active].place.clone()));
                self.tabs.push(keep);
                self.show_tab(0);
            }
            ReopenTab => {
                if let Some(p) = self.closed.pop() {
                    self.open_tab(p, true);
                }
            }
            DuplicateTab => self.open_tab(self.pane().place.clone(), true),
            NextTab => self.show_tab((self.tab + 1) % self.tabs.len()),
            PrevTab => self.show_tab((self.tab + self.tabs.len() - 1) % self.tabs.len()),
            NewWindow => {
                let dir = self.workplace();
                self.requests.push(Request::NewWindow(dir));
            }
            Split => self.split(None),
            OtherPane => {
                let t = &mut self.tabs[self.tab];
                t.active = 1 - t.active;
                self.focus = Focus::List;
            }
            Open => {
                if let Some(t) = self.target.take() {
                    for p in t {
                        let dir = p.is_dir();
                        self.open_path(p, dir, false);
                    }
                } else if self.pane().count > 1 {
                    let some: Vec<(PathBuf, bool)> = self
                        .pane()
                        .selected()
                        .take(20)
                        .filter_map(|at| Some((self.pane().path(at)?, self.pane().item(at)?.is_dir())))
                        .collect();
                    for (p, dir) in some {
                        self.open_path(p, dir, true);
                    }
                } else if let Some(at) = self.pane().focus {
                    self.activate(at, false);
                }
            }
            OpenTab => {
                for p in self.targets().into_iter().take(20) {
                    let dir = p.is_dir();
                    self.open_path(p, dir, true);
                }
            }
            OpenSplit => {
                if let Some(d) = self.targets().into_iter().find(|p| p.is_dir()) {
                    self.split(Some(Place::Dir(d)));
                }
            }
            OpenWith => {
                if let Some(p) = self.targets().first() {
                    shell::open_with_dialog(p);
                }
            }
            ShowInFolder => {
                if let Some(p) = self.targets().first().cloned() {
                    self.show_file(&p);
                }
            }
            Cut | Copy => {
                let paths = self.targets();
                if shell::copy_files(self.window, &paths, cmd == Cut) {
                    self.cut = if cmd == Cut { paths.iter().cloned().collect() } else { HashSet::new() };
                    let what = format::plural(paths.len(), "élément", "éléments");
                    let s = if paths.len() > 1 { "s" } else { "" };
                    self.toast(&format!("{what} {}{s}", if cmd == Cut { "coupé" } else { "copié" }), cmd.info().glyph, false);
                }
            }
            Paste => self.paste(),
            Duplicate => {
                let paths = self.targets();
                if let Some(dir) = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf) {
                    self.transfer_now(paths, dir, false, false, Clash::KeepBoth);
                }
            }
            CopyPath | CopyName => {
                let mut paths = self.targets();
                if paths.is_empty() {
                    paths.extend(self.pane().dir());
                }
                let lines: Vec<String> = paths
                    .iter()
                    .map(|p| if cmd == CopyPath { p.display().to_string() } else { p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned() })
                    .collect();
                if shell::copy_text(self.window, &lines.join("\r\n")) {
                    self.toast(if cmd == CopyPath { "Chemin copié" } else { "Nom copié" }, cmd.info().glyph, false);
                }
            }
            Rename => self.start_rename(),
            Recycle => {
                let paths = self.targets();
                self.start(Job::Recycle(paths), false);
            }
            Erase => {
                let paths = self.targets();
                self.over = Some(Over::Dialog(Dialog::Erase(paths)));
            }
            Undo => {
                if let Some(u) = self.undo.pop() {
                    self.toasts.retain(|t| !t.undo);
                    let title = if matches!(u, ops::Undo::Recycled(_)) { "Restauration" } else { "Annulation" };
                    let (id, progress) = self.begin(title, None, false);
                    if let Some(j) = self.jobs.last_mut() {
                        j.is_undo = true;
                    }
                    if let ops::Undo::Moved(pairs) = &u {
                        let moved: Vec<PathBuf> = pairs.iter().map(|p| p.1.clone()).collect();
                        self.release(&moved);
                    }
                    tasks::run_job(&self.out, id, Work::Undo(u), self.window, progress);
                }
            }
            SelectAll => {
                let pane = self.pane_mut();
                (0..pane.order.len()).for_each(|i| pane.set(i, true));
            }
            Invert => {
                let pane = self.pane_mut();
                (0..pane.order.len()).for_each(|i| pane.set(i, !pane.is_chosen(i)));
            }
            NewFolder => self.create(true),
            NewText => self.create(false),
            Compress => {
                let paths = self.targets();
                let first = &paths[0];
                let dir = first.parent().unwrap_or(first).to_path_buf();
                let stem = if first.is_dir() { first.file_name() } else { first.file_stem() };
                let target = trash::free_name(&dir, &format!("{}.zip", stem.unwrap_or_default().to_string_lossy()), false);
                let (id, progress) = self.begin("Compression", None, false);
                tasks::compress(&self.out, id, paths, target, progress);
            }
            Extract => {
                let (id, progress) = self.begin("Extraction", None, false);
                tasks::extract(&self.out, id, self.targets(), progress);
            }
            Restore | RestoreAll => {
                let pane = self.pane();
                let items: Vec<trash::Trashed> = if cmd == RestoreAll {
                    pane.trash.clone()
                } else {
                    pane.selected().filter_map(|at| pane.trash.get(pane.order[at] as usize).cloned()).collect()
                };
                let (id, _) = self.begin("Restauration", None, false);
                self.out.run(move |out| {
                    let mut o = Outcome::default();
                    for i in &items {
                        match trash::restore(i) {
                            Ok(_) => o.done += 1,
                            Err(e) => o.error = Some(tasks::explain(&e)),
                        }
                    }
                    out.send(Msg::Done { job: id, outcome: o });
                });
            }
            EmptyTrash => self.over = Some(Over::Dialog(Dialog::EmptyTrash)),
            Properties => {
                let mut paths = self.targets();
                if paths.is_empty() {
                    paths.extend(self.pane().dir());
                }
                shell::properties(self.window, &paths);
            }
            Locks => {
                let mut paths = self.targets();
                if paths.is_empty() {
                    paths.extend(self.pane().dir());
                }
                self.show_locks(paths, None, false);
            }
            More => {
                let paths = self.targets();
                let request = if paths.is_empty() {
                    Request::NativeMenu(self.pane().dir().into_iter().collect(), true)
                } else {
                    Request::NativeMenu(paths, false)
                };
                self.requests.push(request);
            }
            View(v) => self.look(|l| l.view = v),
            Sort(s) => self.look(|l| {
                if l.sort != s {
                    l.sort_by(s);
                }
            }),
            Flip => self.look(|l| l.ascending = !l.ascending),
            Group => self.look(|l| l.grouped = !l.grouped),
            FoldersFirst => self.look(|l| l.mixed = !l.mixed),
            Unfilter => self.sift(|s| *s = Default::default()),
            Hidden => {
                self.s.hidden = !self.s.hidden;
                self.rearrange_all();
                self.toast(if self.s.hidden { "Fichiers cachés affichés" } else { "Fichiers cachés masqués" }, '\u{E7B3}', false);
            }
            Extensions => {
                self.s.extensions = !self.s.extensions;
                self.changed();
            }
            Preview => {
                self.s.preview = !self.s.preview;
                self.changed();
            }
            QuickLook => {
                self.over = if matches!(self.over, Some(Over::Quick)) { None } else { Some(Over::Quick) };
                self.want_preview();
            }
            ZoomIn | ZoomOut => self.zoom(if cmd == ZoomIn { 1.0 } else { -1.0 }),
            Search => self.start_search(false),
            SearchAll => {
                self.start_search(true);
                if let Some(s) = &mut self.pane_mut().search {
                    s.everywhere = true;
                }
                self.search_changed(0.0);
            }
            Address => self.edit_address(),
            Palette => self.open_palette(),
            Terminal | Claude | Code => {
                let dir = self.workplace().unwrap_or_else(|| self.home.clone());
                let tool = match cmd {
                    Terminal => Tool::Terminal,
                    Claude => Tool::Claude,
                    _ => Tool::Code,
                };
                if let Err(e) = shell::launch(tool, &dir) {
                    self.toast(&tasks::explain(&e), '\u{E783}', true);
                }
            }
            WindowsExplorer => {
                let dir = self.workplace().unwrap_or_else(|| self.home.clone());
                shell::windows_explorer(&dir.display().to_string());
            }
            Space => {
                let root = self.workplace().or_else(|| self.drives.first().map(|d| d.path.clone()));
                if let Some(r) = root {
                    self.go(Place::Space(r));
                }
            }
            Pin | Unpin => {
                let mut paths = self.targets();
                if paths.is_empty() {
                    paths.extend(self.pane().dir());
                }
                for p in paths.into_iter().filter(|p| p.is_dir()) {
                    let was = self.s.is_pinned(&p);
                    self.s.pins.retain(|q| !same(q, &p));
                    if cmd == Pin && !was {
                        self.s.pins.push(p);
                    }
                }
                self.changed();
            }
            Color(c) => {
                for p in self.targets() {
                    self.s.set_color(&p, c.map(|i| theme::FOLDERS[i as usize].1));
                }
                self.changed();
            }
            Settings => self.over = Some(Over::Settings),
            Shortcuts => self.over = Some(Over::Shortcuts),
            FullScreen => self.requests.push(Request::FullScreen),
            FlipTheme => {
                self.s.mode = if self.ui.t.dark { Mode::Light } else { Mode::Dark };
                self.restyle();
                self.changed();
            }
            Quit => self.requests.push(Request::Close),
        }
        self.redraw();
    }

    fn go_up(&mut self) {
        if self.pane().search.is_some() {
            return self.end_search();
        }
        let place = match &self.pane().place {
            Place::Dir(p) if self.drives.iter().any(|d| same(&d.path, p)) => Place::Pc,
            Place::Dir(p) => p.parent().map_or(Place::Pc, |p| Place::Dir(p.into())),
            Place::Space(p) => Place::Dir(p.clone()),
            _ => Place::Home,
        };
        self.go(place);
    }

    fn split(&mut self, place: Option<Place>) {
        let t = &mut self.tabs[self.tab];
        if t.panes.len() == 2 {
            match place {
                Some(p) => {
                    t.active = 1 - t.active;
                    self.go(p);
                }
                None => {
                    let gone = 1 - t.active;
                    t.panes.remove(gone);
                    t.active = 0;
                }
            }
        } else {
            let place = place.unwrap_or_else(|| t.panes[0].place.clone());
            t.panes.push(Pane::new(place));
            t.active = 1;
            self.load(self.tab, 1, false);
        }
        self.redraw();
    }

    /// Change le filtre des colonnes du volet actif.
    pub fn sift(&mut self, change: impl FnOnce(&mut crate::listing::Sieve)) {
        let (s, weights) = (&self.s, &self.weights);
        let t = &mut self.tabs[self.tab];
        let pane = &mut t.panes[t.active];
        change(&mut pane.sieve);
        pane.arrange(s, weights);
        self.redraw();
    }

    /// Change la présentation du dossier et la retient pour lui.
    pub fn look(&mut self, change: impl FnOnce(&mut crate::settings::Look)) {
        let (s, weights) = (&mut self.s, &self.weights);
        let t = &mut self.tabs[self.tab];
        let pane = &mut t.panes[t.active];
        let old = pane.look.view;
        change(&mut pane.look);
        let seen = pane.focus.or_else(|| pane.layout.hit(20.0, pane.scroll + 60.0));
        pane.arrange(s, weights);
        if old != pane.look.view {
            pane.scroll = 0.0;
            pane.goal = 0.0;
            pane.reveal_later = seen.filter(|_| pane.count > 0);
            pane.born = self.ui.now;
        }
        if let (Place::Dir(d), None) = (&pane.place, &pane.search) {
            s.set_look(d, pane.look);
        }
        if pane.look.view == crate::settings::View::Gallery {
            let active = t.active;
            self.ask_ratios(self.tab, active);
        }
        self.changed();
        self.redraw();
    }

    pub fn rearrange_all(&mut self) {
        let (s, weights) = (&self.s, &self.weights);
        for p in self.tabs.iter_mut().flat_map(|t| &mut t.panes) {
            p.arrange(s, weights);
        }
        self.changed();
        self.redraw();
    }

    pub fn zoom(&mut self, steps: f32) {
        use crate::settings::View::*;
        let view = self.pane().look.view;
        // Des petites lignes aux grandes vignettes, dans la continuité.
        match (view, steps > 0.0) {
            (Details | List, true) => return self.look(|l| l.view = Grid),
            (Details | List, false) => return,
            (Grid, false) if self.s.zoom <= 96.0 => return self.look(|l| l.view = Details),
            _ => {}
        }
        self.s.zoom = (self.s.zoom * 1.13f32.powf(steps)).clamp(90.0, 400.0).round();
        self.rezoomed();
    }

    /// Garde le même élément au centre après un changement de taille.
    pub fn rezoomed(&mut self) {
        let body = self.body(self.tab, self.tab().active);
        let s = &self.s;
        let t = &mut self.tabs[self.tab];
        let pane = &mut t.panes[t.active];
        let middle = pane.layout.touching(Rect::new(0.0, pane.scroll, body.w, body.h));
        let keep = pane.focus.filter(|f| middle.contains(f)).or_else(|| middle.get(middle.len() / 2).copied());
        let old = keep.map(|k| pane.layout.rect(k).cy() - pane.scroll);
        pane.lay(body.w, s);
        if let (Some(k), Some(old)) = (keep, old) {
            pane.goal = pane.layout.rect(k).cy() - old;
            pane.clamp(body.h);
            pane.scroll = pane.goal;
        }
        self.changed();
        self.redraw();
    }

    pub fn edit_address(&mut self) {
        self.commit_rename();
        let text = match &self.pane().place {
            Place::Dir(p) | Place::Space(p) => p.display().to_string(),
            _ => String::new(),
        };
        self.address.set(&text);
        self.address.select_all();
        self.focus = Focus::Address;
        self.redraw();
    }

    // ------------------------------------------------ temps qui passe

    /// Prépare l'aperçu de l'élément courant si on le montre quelque part.
    pub fn want_preview(&mut self) {
        let quick = matches!(self.over, Some(Over::Quick));
        if self.preview_flying || !(quick || self.s.preview) {
            return;
        }
        let pane = self.pane();
        let at = pane.focus.filter(|&f| quick || pane.is_chosen(f));
        let Some((path, item)) = at.and_then(|f| Some((pane.path(f)?, *pane.item(f)?))) else {
            if self.preview.take().is_some() {
                self.preview_asked = None;
                self.redraw_main();
            }
            return;
        };
        let px = |v: f32| (v * self.scale) as u32;
        let max = if quick {
            (px(self.size.0 * 0.86), px(self.size.1 * 0.80))
        } else {
            (px(self.s.preview_width - 32.0), px(self.size.1 * 0.45))
        };
        let key = (path, item.modified, max);
        if self.preview_asked.as_ref() != Some(&key) {
            preview::load(&self.out, key.0.clone(), item, max);
            self.preview_asked = Some(key);
            self.preview_flying = true;
        }
    }

    /// Demande la taille des dossiers visibles dans l'affichage détaillé.
    pub fn want_weights(&mut self, dirs: Vec<PathBuf>) {
        let dirs: Vec<PathBuf> = if self.s.folder_sizes {
            dirs.into_iter().filter(|d| !self.weights.contains_key(d) && !self.in_vault(d)).collect()
        } else {
            Vec::new()
        };
        if dirs != self.asked {
            let out = &self.out;
            if !dirs.is_empty() || self.weigher.is_some() {
                self.weigher.get_or_insert_with(|| Scale::new(out)).ask(dirs.clone());
            }
            self.asked = dirs;
        }
    }

    /// À appeler régulièrement : échéances et relectures.
    pub fn tick(&mut self) {
        let now = self.now();
        self.ui.now = self.ui.now.max(now);
        for t in 0..self.tabs.len() {
            for p in 0..self.tabs[t].panes.len() {
                let pane = &mut self.tabs[t].panes[p];
                if pane.stale.is_some_and(|s| s <= now) {
                    pane.stale = None;
                    // Un onglet caché sera relu quand on y reviendra.
                    if t != self.tab {
                        pane.visit = 0;
                    } else if pane.search.is_none() && matches!(pane.place, Place::Dir(_) | Place::Trash) && self.rename.is_none() {
                        self.load(t, p, true);
                    } else if self.rename.is_some() {
                        self.tabs[t].panes[p].stale = Some(now + 0.4);
                    }
                }
            }
        }
        if self.pane().search.as_ref().is_some_and(|s| s.due.is_some_and(|d| d <= now)) {
            self.launch_search();
        }
        let before = self.toasts.len();
        self.toasts.retain(|t| t.until > now);
        if self.toasts.len() != before {
            self.redraw();
        }
        if self.save_at.is_some_and(|s| s <= now) {
            self.save();
        }
        if !self.jobs.is_empty() {
            let f = self.frame();
            self.ui.touch(f.main);
        }
        if self.pane().search.as_ref().is_some_and(|s| s.running) || self.pane().space.as_ref().is_some_and(|s| !s.finished) {
            self.redraw_main();
        }
        self.tick_input(now);
        self.want_preview();
    }

    /// Prochain moment où `tick` est utile, en secondes à partir de maintenant.
    pub fn next_tick(&self) -> Option<f64> {
        let now = self.now();
        let pane = self.pane();
        let mut next: Vec<f64> = self.tabs.iter().flat_map(|t| &t.panes).filter_map(|p| p.stale).collect();
        next.extend(self.toasts.iter().map(|t| t.until));
        next.extend(self.save_at);
        next.extend(pane.search.as_ref().and_then(|s| s.due));
        if !self.jobs.is_empty() || pane.search.as_ref().is_some_and(|s| s.running) || pane.space.as_ref().is_some_and(|s| !s.finished) {
            next.push(now + 0.1);
        }
        next.extend(self.next_input_tick(now));
        next.into_iter().reduce(f64::min).map(|t| (t - now).max(0.0))
    }

    /// La surface de dessin a été recréée.
    pub fn lost_graphics(&mut self) {
        self.images.reset();
        self.preview = None;
        self.preview_asked = None;
        self.backdrop_image = None;
        self.redraw();
    }

    /// Des dossiers demandés par une autre fenêtre ou un autre programme.
    pub fn open_from_outside(&mut self, path: Option<PathBuf>) {
        let path = path.unwrap_or_default();
        let place = match Place::decode(&path.to_string_lossy()) {
            Place::Dir(p) if p.as_os_str().is_empty() => Place::Home,
            Place::Dir(p) if p.is_dir() => Place::Dir(tidy(&p)),
            Place::Dir(p) => {
                if let Some(dir) = p.parent() {
                    self.open_tab(Place::Dir(tidy(dir)), true);
                    self.show_file(&p);
                }
                return;
            }
            special => special,
        };
        // Déjà ouvert : revenir à cet onglet.
        match self.tabs.iter().position(|t| t.panes[t.active].place == place) {
            Some(i) => self.show_tab(i),
            None => self.open_tab(place, true),
        }
    }
}

