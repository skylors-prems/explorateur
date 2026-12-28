//! Un volet : l'endroit affiché, son contenu, la sélection et le défilement.

use crate::cmd::Place;
use crate::field::Field;
use crate::format;
use crate::gfx::Rect;
use crate::kind::Kind;
use crate::layout::{Flow, Layout};
use crate::listing::{Item, Listing, Plan, Query, Sieve, Since, Slots, Sort, first_char};
use crate::settings::{Look, Settings, View};
use crate::space::{Map, Survey};
use crate::tasks::{Hunt, Weight};
use crate::trash::Trashed;
use crate::watch::Watch;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Visit {
    pub place: Place,
    pub scroll: f32,
    pub focus: Option<Vec<u16>>,
}

/// Recherche en cours dans un volet.
#[derive(Default)]
pub struct Search {
    pub field: Field,
    pub kind: Option<Kind>,
    pub since: Option<Since>,
    pub everywhere: bool,
    /// Chercher dans le contenu des fichiers texte.
    pub inside: bool,
    pub id: u64,
    pub hunt: Option<Hunt>,
    pub running: bool,
    /// Moment où lancer la recherche, pour laisser finir la frappe.
    pub due: Option<f64>,
    /// Les anciens résultats restent affichés jusqu'aux premiers nouveaux.
    pub outdated: bool,
    /// Contenu normal du dossier, remis à la fin.
    pub folder: Option<Listing>,
}

impl Search {
    pub fn is_blank(&self) -> bool {
        self.field.string().trim().is_empty() && self.kind.is_none() && self.since.is_none()
    }

    pub fn query(&self) -> Query {
        let mut q = if self.inside { Query::default() } else { Query::parse(&self.field.string()) };
        q.kind = self.kind;
        q.since = self.since.map_or(0, |s| s.start(format::now()));
        q
    }
}

/// Exploration de la carte d'espace.
#[derive(Default)]
pub struct Space {
    pub map: Map,
    pub survey: Option<Survey>,
    pub finished: bool,
    /// Dossier agrandi.
    pub at: u32,
    /// Rectangles dessinés : élément, profondeur, place.
    pub blocks: Vec<(u32, u8, Rect)>,
    pub laid: (u32, f32, f32, usize),
}

pub struct Pane {
    pub place: Place,
    pub back: Vec<Visit>,
    pub ahead: Vec<Visit>,
    /// Numéro du chargement en cours : les réponses plus anciennes sont ignorées.
    pub visit: u64,
    pub loading: Option<f64>,
    pub error: Option<String>,
    pub list: Listing,
    /// Éléments affichés, dans l'ordre.
    pub order: Vec<u32>,
    chosen: Vec<bool>,
    pub count: usize,
    pub focus: Option<usize>,
    pub anchor: usize,
    pub layout: Layout,
    laid_for: Option<(u32, View, u32, bool)>,
    pub scroll: f32,
    pub goal: f32,
    pub look: Look,
    pub watch: Option<Watch>,
    /// Relecture prévue après un changement sur le disque.
    pub stale: Option<f64>,
    pub trash: Vec<Trashed>,
    pub search: Option<Search>,
    pub ratios: HashMap<u32, f32>,
    pub space: Option<Space>,
    /// À sélectionner dès que le dossier est lu.
    pub wanted: Vec<PathBuf>,
    restore: Option<Visit>,
    /// Apparition en fondu après un changement de dossier.
    pub born: f64,
    pub filter: Query,
    /// Cases cochées sous les titres des colonnes, oubliées en quittant le dossier.
    pub sieve: Sieve,
    /// Élément à montrer après la prochaine mise en page.
    pub reveal_later: Option<usize>,
    /// Taille du plus gros élément, pour les barres de proportion.
    pub heaviest: Cell<u64>,
}

impl Pane {
    pub fn new(place: Place) -> Pane {
        Pane {
            place,
            back: Vec::new(),
            ahead: Vec::new(),
            visit: 0,
            loading: None,
            error: None,
            list: Listing::default(),
            order: Vec::new(),
            chosen: Vec::new(),
            count: 0,
            focus: None,
            anchor: 0,
            layout: Layout::default(),
            laid_for: None,
            scroll: 0.0,
            goal: 0.0,
            look: Look::default(),
            watch: None,
            stale: None,
            trash: Vec::new(),
            search: None,
            ratios: HashMap::new(),
            space: None,
            wanted: Vec::new(),
            restore: None,
            born: 0.0,
            filter: Query::default(),
            sieve: Sieve::default(),
            reveal_later: None,
            heaviest: Cell::new(0),
        }
    }

    /// Le volet montre-t-il une liste de fichiers ?
    pub fn is_list(&self) -> bool {
        matches!(self.place, Place::Dir(_) | Place::Trash) || self.search.is_some()
    }

    /// Les éléments viennent de plusieurs dossiers.
    pub fn scattered(&self) -> bool {
        self.search.is_some() || self.place == Place::Trash
    }

    pub fn dir(&self) -> Option<PathBuf> {
        self.place.dir().map(Into::into)
    }

    // ------------------------------------------------ historique

    pub fn here(&self) -> Visit {
        let focus = self.focus.and_then(|f| self.order.get(f)).map(|&i| self.list.name(i as usize).to_vec());
        Visit { place: self.place.clone(), scroll: self.goal, focus }
    }

    /// Change d'endroit ; le contenu suivra.
    pub fn leave_to(&mut self, to: Visit) {
        self.search = None;
        self.space = None;
        self.watch = None;
        self.stale = None;
        self.error = None;
        self.sieve = Sieve::default();
        self.wanted.clear();
        self.place = to.place.clone();
        self.restore = Some(to);
    }

    // ------------------------------------------------ contenu

    pub fn item(&self, at: usize) -> Option<&Item> {
        self.order.get(at).map(|&i| &self.list.items[i as usize])
    }

    pub fn name(&self, at: usize) -> &[u16] {
        self.order.get(at).map_or(&[], |&i| self.list.name(i as usize))
    }

    /// Emplacement réel sur le disque, y compris pour un élément de la corbeille.
    pub fn path(&self, at: usize) -> Option<PathBuf> {
        Some(self.source(*self.order.get(at)? as usize))
    }

    /// Même chose, d'après le rang dans `list`.
    pub fn source(&self, i: usize) -> PathBuf {
        let stored = self.trash.get(i).filter(|_| self.place == Place::Trash && self.search.is_none());
        stored.map_or_else(|| self.list.path(i), |t| t.stored.clone())
    }

    /// Remplace le contenu. `keep` : garder défilement et sélection (simple actualisation).
    pub fn fill(&mut self, list: Listing, s: &Settings, weights: &HashMap<PathBuf, Weight>, keep: bool) {
        let mut picked: HashSet<PathBuf> = self.wanted.drain(..).collect();
        let jump = !picked.is_empty();
        let mut focus = None;
        if keep {
            focus = self.here().focus;
            if !jump {
                picked = self.selected().filter_map(|at| self.order.get(at)).map(|&i| self.list.path(i as usize)).collect();
            }
        }
        self.list = list;
        self.chosen = vec![false; self.list.len()];
        self.count = 0;
        self.ratios.clear();
        self.arrange(s, weights);
        // Ce qu'on vient de créer ou de demander à voir ne doit pas rester derrière un filtre.
        if jump && !self.sieve.is_empty() && !self.order.iter().any(|&i| picked.contains(&self.list.path(i as usize))) {
            self.sieve = Sieve::default();
            self.arrange(s, weights);
        }
        if !keep {
            self.focus = None;
            self.scroll = 0.0;
            self.goal = 0.0;
            if let Some(r) = self.restore.take() {
                self.scroll = r.scroll;
                self.goal = r.scroll;
                focus = r.focus;
            }
        }
        if !picked.is_empty() {
            for at in 0..self.order.len() {
                if picked.contains(&self.list.path(self.order[at] as usize)) {
                    self.set(at, true);
                    if jump {
                        self.focus = Some(at);
                        self.anchor = at;
                        focus = None;
                    }
                }
            }
        }
        if let Some(name) = focus {
            self.focus = (0..self.order.len()).find(|&at| self.name(at) == name);
            self.anchor = self.focus.unwrap_or(0);
        }
        self.focus = self.focus.filter(|&f| f < self.order.len());
    }

    /// Recalcule l'ordre d'affichage en gardant la sélection.
    pub fn arrange(&mut self, s: &Settings, weights: &HashMap<PathBuf, Weight>) {
        let focused = self.focus.and_then(|f| self.order.get(f)).copied();
        let list = &self.list;
        let by_weight = |i: usize| {
            let known = Some(list.items[i].size).filter(|s| *s > 0);
            known.or_else(|| weights.get(&list.path(i)).map(|w| w.bytes))
        };
        let heavy = |&i: &u32| {
            let it = &list.items[i as usize];
            if it.is_dir() { by_weight(i as usize).unwrap_or(0) } else { it.size }
        };
        let hidden = s.hidden || self.place == Place::Trash;
        let Look { sort, ascending, .. } = self.look;
        let plan = Plan { sort, ascending, mixed: self.look.mixes(), hidden, query: &self.filter, sieve: &self.sieve };
        self.order = list.arrange(&plan, &by_weight);
        self.heaviest.set(self.order.iter().map(heavy).max().unwrap_or(0));
        if self.look.view == View::Gallery {
            self.order.sort_by_key(|&i| {
                let it = &self.list.items[i as usize];
                if it.is_dir() { 0 } else if it.kind.is_visual() { 1 } else { 2 }
            });
        }
        // Un élément masqué par un filtre ne doit pas rester sélectionné à l'insu de l'utilisateur.
        let mut kept = vec![false; self.list.len()];
        let old = std::mem::take(&mut self.chosen);
        self.count = 0;
        for &i in &self.order {
            if old.get(i as usize) == Some(&true) {
                kept[i as usize] = true;
                self.count += 1;
            }
        }
        self.chosen = kept;
        self.focus = focused.and_then(|i| self.order.iter().position(|&o| o == i));
        self.laid_for = None;
    }

    /// Texte à surligner dans les noms.
    pub fn filter_text(&self) -> Vec<char> {
        match &self.search {
            Some(s) if !s.inside => Query::parse(&s.field.string()).highlight().unwrap_or(&[]).to_vec(),
            _ => Vec::new(),
        }
    }

    // ------------------------------------------------ sélection

    pub fn is_chosen(&self, at: usize) -> bool {
        self.order.get(at).is_some_and(|&i| self.chosen[i as usize])
    }

    pub fn set(&mut self, at: usize, on: bool) {
        if let Some(&i) = self.order.get(at) {
            let c = &mut self.chosen[i as usize];
            if *c != on {
                *c = on;
                self.count = if on { self.count + 1 } else { self.count - 1 };
            }
        }
    }

    pub fn clear(&mut self) {
        if self.count > 0 {
            self.chosen.fill(false);
            self.count = 0;
        }
    }

    pub fn only(&mut self, at: usize) {
        self.clear();
        self.set(at, true);
        self.focus = Some(at);
        self.anchor = at;
    }

    /// Étend la sélection du point de départ jusqu'à `at`.
    pub fn extend_to(&mut self, at: usize) {
        self.clear();
        for i in self.anchor.min(at)..=self.anchor.max(at) {
            self.set(i, true);
        }
        self.focus = Some(at);
    }

    pub fn selected(&self) -> impl Iterator<Item = usize> + '_ {
        let any = self.count > 0;
        (0..if any { self.order.len() } else { 0 }).filter(|&at| self.is_chosen(at))
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected().filter_map(|at| self.path(at)).collect()
    }

    /// Taille connue de la sélection.
    pub fn selected_size(&self, weights: &HashMap<PathBuf, Weight>) -> u64 {
        self.selected()
            .take(5000)
            .filter_map(|at| self.item(at).map(|it| (at, it)))
            .map(|(at, it)| if it.is_dir() { self.path(at).and_then(|p| weights.get(&p)).map_or(it.size, |w| w.bytes) } else { it.size })
            .sum()
    }

    // ------------------------------------------------ place à l'écran

    pub fn row_height(s: &Settings) -> f32 {
        if s.compact { 26.0 } else { 34.0 }
    }

    /// Refait la mise en page si la largeur ou l'affichage a changé.
    pub fn lay(&mut self, width: f32, s: &Settings) {
        let view = if self.scattered() && self.look.view == View::List { View::Details } else { self.look.view };
        let key = (width.to_bits(), view, s.zoom.to_bits(), s.compact);
        if self.laid_for == Some(key) {
            return;
        }
        self.laid_for = Some(key);
        let mut l = Layout::new(if view == View::Details { 8.0 } else { 16.0 }, if view == View::Details { 4.0 } else { 14.0 });
        for (title, len) in self.groups(view) {
            let first = l.len();
            let head = if title.is_empty() { 0.0 } else { 38.0 };
            let sample = self.item(first);
            let photo = sample.is_some_and(|i| i.kind.is_visual());
            let flow = match view {
                View::Details => Flow::Cells { w: 1e9, h: Self::row_height(s), gap: 1.0, stretch: true },
                View::List => Flow::Cells { w: 250.0, h: Self::row_height(s), gap: 3.0, stretch: true },
                View::Grid => Flow::Cells { w: s.zoom, h: s.zoom * 0.75 + 50.0, gap: 6.0, stretch: true },
                View::Gallery if photo => {
                    let ratios = &self.ratios;
                    let order = &self.order;
                    let ratio = move |at: usize| ratios.get(&order[at]).copied().unwrap_or(1.4);
                    l.add(title, head, len, width, Flow::Photos { h: s.zoom * 1.25, gap: 6.0, ratios: &ratio });
                    l.space(18.0);
                    continue;
                }
                View::Gallery => Flow::Cells { w: 230.0, h: 46.0, gap: 8.0, stretch: true },
            };
            l.add(title, head, len, width, flow);
            l.space(if view == View::Details { 6.0 } else { 18.0 });
        }
        // De quoi faire remonter les derniers éléments au-dessus de la barre d'actions.
        l.space(56.0);
        self.layout = l;
    }

    pub fn relay(&mut self) {
        self.laid_for = None;
    }

    /// Découpe la liste en groupes titrés : (titre, nombre d'éléments).
    fn groups(&self, view: View) -> Vec<(String, usize)> {
        let mut groups: Vec<(String, usize)> = Vec::new();
        if !self.look.grouped && view != View::Gallery {
            return vec![(String::new(), self.order.len())];
        }
        let slots = Slots::new(format::now());
        let mut last = None;
        for &i in &self.order {
            let it = &self.list.items[i as usize];
            let key = if it.is_dir() && !self.look.mixes() {
                (0, 0)
            } else if view == View::Gallery && !self.look.grouped {
                (if it.kind.is_visual() { 1 } else { 2 }, 0)
            } else {
                match self.look.sort {
                    Sort::Name => (3, crate::listing::fold(first_char(self.list.name(i as usize))) as u32),
                    Sort::Date => (4, slots.date(it) as u32),
                    Sort::Kind => (5, it.kind as u32),
                    Sort::Size => (6, Slots::size(it) as u32),
                }
            };
            // En galerie, une famille de vignettes ne se mélange pas aux fichiers sans image.
            let key = (key, view == View::Gallery && it.kind.is_visual());
            if last != Some(key) {
                last = Some(key);
                let title = match key.0 {
                    (0, _) => "Dossiers".into(),
                    (1, _) => "Photos et vidéos".into(),
                    (2, _) => "Autres fichiers".into(),
                    (3, c) => match char::from_u32(c) {
                        Some(c) if c.is_alphabetic() => c.to_uppercase().collect(),
                        _ => "0 – 9 et symboles".into(),
                    },
                    (4, n) => Slots::title(Sort::Date, n as usize).into(),
                    (5, n) => Kind::ALL[n as usize].plural().into(),
                    (_, n) => Slots::title(Sort::Size, n as usize).into(),
                };
                groups.push((title, 0));
            }
            groups.last_mut().unwrap().1 += 1;
        }
        // Un seul groupe : le titre n'apprend rien.
        if groups.len() == 1 && !self.look.grouped {
            groups[0].0.clear();
        }
        groups
    }

    /// Fait défiler juste assez pour montrer l'élément `at` dans une hauteur `h`.
    pub fn reveal(&mut self, at: usize, h: f32) {
        let r = self.layout.rect(at);
        let (top, bottom) = (r.y - 8.0, r.bottom() + if h > 200.0 { 60.0 } else { 8.0 });
        if top < self.goal {
            self.goal = top;
        } else if bottom > self.goal + h {
            self.goal = bottom - h;
        }
        self.clamp(h);
    }

    pub fn clamp(&mut self, h: f32) {
        self.goal = self.goal.clamp(0.0, (self.layout.height - h).max(0.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{DIRECTORY, Raw};

    fn listing(names: &[&str]) -> Listing {
        let mut l = Listing::new("C:\\x".into());
        for n in names {
            let w: Vec<u16> = n.trim_end_matches('/').encode_utf16().collect();
            let attrs = if n.ends_with('/') { DIRECTORY } else { 0 };
            l.push(&Raw { name: &w, attrs, tag: 0, size: 10, stored: 10, modified: 5, created: 5 }, 0);
        }
        l.make_keys();
        l
    }

    #[test]
    fn selection_survives_a_refresh() {
        let (s, w) = (Settings::default(), HashMap::new());
        let mut p = Pane::new(Place::Dir("C:\\x".into()));
        p.fill(listing(&["b.txt", "a/", "c.txt", "é.txt"]), &s, &w, false);
        assert_eq!(String::from_utf16_lossy(p.name(0)), "a");
        p.only(1);
        p.anchor = 1;
        p.extend_to(2);
        assert_eq!((p.count, p.selected_size(&w)), (2, 20));
        p.fill(listing(&["c.txt", "0.txt", "b.txt", "a/"]), &s, &w, true);
        let names: Vec<_> = p.selected().map(|at| String::from_utf16_lossy(p.name(at))).collect();
        assert_eq!(names, ["b.txt", "c.txt"]);
        assert_eq!(p.focus, Some(3));
        p.wanted = vec!["C:\\x\\neuf".into()];
        p.fill(listing(&["neuf/", "b.txt"]), &s, &w, true);
        assert_eq!((p.count, p.focus), (1, Some(0)));
        // Un filtre qui cacherait le nouveau dossier s'efface ; sinon il reste.
        let folders = p.list.choices(Sort::Kind, false, &Query::default())[1].key;
        p.sieve.flip(Sort::Kind, Some(folders));
        p.fill(listing(&["neuf/", "b.txt"]), &s, &w, true);
        assert_eq!((p.order.len(), p.count), (1, 0));
        p.wanted = vec!["C:\\x\\neuf".into()];
        p.fill(listing(&["neuf/", "b.txt"]), &s, &w, true);
        assert_eq!((p.order.len(), p.count, p.sieve.is_empty()), (2, 1, true));
    }

    #[test]
    fn groups_and_gallery() {
        let s = Settings::default();
        let mut p = Pane::new(Place::Dir("C:\\x".into()));
        p.look.view = View::Gallery;
        p.fill(listing(&["z.txt", "d/", "b.png", "a.mp4", "1.jpg"]), &s, &HashMap::new(), false);
        p.lay(600.0, &s);
        let titles: Vec<_> = p.layout.sections.iter().map(|s| (s.title.as_str(), s.len)).collect();
        assert_eq!(titles, [("Dossiers", 1), ("Photos et vidéos", 3), ("Autres fichiers", 1)]);
        p.look.view = View::Details;
        p.look.grouped = true;
        p.arrange(&s, &HashMap::new());
        p.lay(600.0, &s);
        let titles: Vec<_> = p.layout.sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Dossiers", "0 – 9 et symboles", "A", "B", "Z"]);
    }
}
