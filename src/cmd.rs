//! Commandes : une seule liste pour les boutons, les menus, la palette et le clavier.

use crate::listing::Sort;
use crate::settings::View;
use std::path::{Path, PathBuf};

/// Endroit affiché dans un onglet.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Place {
    Home,
    Pc,
    Trash,
    Dir(PathBuf),
    /// Carte de l'espace occupé.
    Space(PathBuf),
}

impl Place {
    pub fn encode(&self) -> String {
        match self {
            Place::Home => "accueil:".into(),
            Place::Pc => "pc:".into(),
            Place::Trash => "corbeille:".into(),
            Place::Dir(p) => p.display().to_string(),
            Place::Space(p) => format!("espace:{}", p.display()),
        }
    }

    pub fn decode(text: &str) -> Place {
        match text {
            "accueil:" => Place::Home,
            "pc:" => Place::Pc,
            "corbeille:" => Place::Trash,
            t => match t.strip_prefix("espace:") {
                Some(p) => Place::Space(p.into()),
                None => Place::Dir(t.into()),
            },
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        if let Place::Dir(p) = self { Some(p) } else { None }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Cmd {
    Back,
    Forward,
    Up,
    Refresh,
    Home,
    Pc,
    Trash,
    NewTab,
    CloseTab,
    CloseOthers,
    ReopenTab,
    DuplicateTab,
    NextTab,
    PrevTab,
    NewWindow,
    Split,
    OtherPane,
    Open,
    OpenTab,
    OpenSplit,
    OpenWith,
    ShowInFolder,
    Cut,
    Copy,
    Paste,
    Duplicate,
    CopyPath,
    CopyName,
    Rename,
    Recycle,
    Erase,
    Undo,
    SelectAll,
    Invert,
    NewFolder,
    NewText,
    Compress,
    Extract,
    Restore,
    RestoreAll,
    EmptyTrash,
    Properties,
    Locks,
    More,
    View(View),
    Sort(Sort),
    Flip,
    Group,
    FoldersFirst,
    Unfilter,
    Hidden,
    Extensions,
    Preview,
    QuickLook,
    ZoomIn,
    ZoomOut,
    Search,
    SearchAll,
    Address,
    Palette,
    Terminal,
    Claude,
    Code,
    WindowsExplorer,
    Space,
    Pin,
    Unpin,
    Color(Option<u8>),
    Settings,
    Shortcuts,
    FullScreen,
    FlipTheme,
    Quit,
}

pub struct Info {
    pub label: &'static str,
    pub glyph: char,
    pub keys: &'static str,
}

impl Cmd {
    pub fn info(self) -> Info {
        use Cmd::*;
        let (label, glyph, keys) = match self {
            Back => ("Précédent", '\u{E72B}', "Alt+←"),
            Forward => ("Suivant", '\u{E72A}', "Alt+→"),
            Up => ("Dossier parent", '\u{E74A}', "Alt+↑"),
            Refresh => ("Actualiser", '\u{E72C}', "F5"),
            Home => ("Accueil", '\u{E80F}', "Alt+Origine"),
            Pc => ("Ce PC", '\u{E977}', ""),
            Trash => ("Corbeille", '\u{E74D}', ""),
            NewTab => ("Nouvel onglet", '\u{E710}', "Ctrl+T"),
            CloseTab => ("Fermer l'onglet", '\u{E711}', "Ctrl+W"),
            CloseOthers => ("Fermer les autres onglets", '\u{E8BB}', ""),
            ReopenTab => ("Rouvrir l'onglet fermé", '\u{E7A7}', "Ctrl+Maj+T"),
            DuplicateTab => ("Dupliquer l'onglet", '\u{E8C8}', ""),
            NextTab => ("Onglet suivant", '\u{E76C}', "Ctrl+Tab"),
            PrevTab => ("Onglet précédent", '\u{E76B}', "Ctrl+Maj+Tab"),
            NewWindow => ("Nouvelle fenêtre", '\u{E8A7}', "Ctrl+N"),
            Split => ("Double volet", '\u{E89F}', "F9"),
            OtherPane => ("Passer à l'autre volet", '\u{E8AB}', "F6"),
            Open => ("Ouvrir", '\u{E8E5}', "Entrée"),
            OpenTab => ("Ouvrir dans un onglet", '\u{E8A7}', "Ctrl+Entrée"),
            OpenSplit => ("Ouvrir à côté", '\u{E89F}', ""),
            OpenWith => ("Autre programme…", '\u{E8E5}', ""),
            ShowInFolder => ("Afficher dans son dossier", '\u{E8DA}', ""),
            Cut => ("Couper", '\u{E8C6}', "Ctrl+X"),
            Copy => ("Copier", '\u{E8C8}', "Ctrl+C"),
            Paste => ("Coller", '\u{E77F}', "Ctrl+V"),
            Duplicate => ("Dupliquer", '\u{E8C8}', "Ctrl+D"),
            CopyPath => ("Copier le chemin", '\u{E71B}', "Ctrl+Maj+C"),
            CopyName => ("Copier le nom", '\u{E8C1}', ""),
            Rename => ("Renommer", '\u{E8AC}', "F2"),
            Recycle => ("Mettre à la corbeille", '\u{E74D}', "Suppr"),
            Erase => ("Supprimer pour toujours", '\u{E74D}', "Maj+Suppr"),
            Undo => ("Annuler", '\u{E7A7}', "Ctrl+Z"),
            SelectAll => ("Tout sélectionner", '\u{E8B3}', "Ctrl+A"),
            Invert => ("Inverser la sélection", '\u{E8AB}', "Ctrl+I"),
            NewFolder => ("Nouveau dossier", '\u{E8F4}', "Ctrl+Maj+N"),
            NewText => ("Nouveau fichier texte", '\u{E8A5}', ""),
            Compress => ("Compresser en .zip", '\u{F012}', ""),
            Extract => ("Extraire ici", '\u{E8B7}', ""),
            Restore => ("Restaurer", '\u{E7A7}', ""),
            RestoreAll => ("Tout restaurer", '\u{E7A7}', ""),
            EmptyTrash => ("Vider la corbeille", '\u{E74D}', ""),
            Properties => ("Propriétés", '\u{E946}', "Alt+Entrée"),
            Locks => ("Qui bloque ce fichier ?", '\u{E72E}', ""),
            More => ("Menu Windows complet", '\u{E712}', "Maj+F10"),
            View(v) => (v.label(), v.glyph(), ["Ctrl+Maj+6", "Ctrl+Maj+5", "Ctrl+Maj+2", "Ctrl+Maj+1"][v as usize]),
            Sort(crate::listing::Sort::Name) => ("Trier par nom", '\u{E8D2}', ""),
            Sort(crate::listing::Sort::Date) => ("Trier par date", '\u{E787}', ""),
            Sort(crate::listing::Sort::Kind) => ("Trier par type", '\u{E8FD}', ""),
            Sort(crate::listing::Sort::Size) => ("Trier par taille", '\u{E9D9}', ""),
            Flip => ("Inverser l'ordre", '\u{E8CB}', ""),
            Group => ("Grouper", '\u{F168}', "Ctrl+G"),
            FoldersFirst => ("Dossiers en premier", '\u{E8B7}', ""),
            Unfilter => ("Enlever le filtre", '\u{E71C}', ""),
            Hidden => ("Fichiers cachés", '\u{E7B3}', "Ctrl+H"),
            Extensions => ("Extensions des fichiers", '\u{E8AC}', ""),
            Preview => ("Volet d'aperçu", '\u{E8A0}', "Alt+P"),
            QuickLook => ("Aperçu rapide", '\u{E7B3}', "Espace"),
            ZoomIn => ("Agrandir", '\u{E8A3}', "Ctrl++"),
            ZoomOut => ("Réduire", '\u{E71F}', "Ctrl+-"),
            Search => ("Rechercher ici", '\u{E721}', "Ctrl+F"),
            SearchAll => ("Rechercher partout", '\u{F6FA}', "Ctrl+Maj+F"),
            Address => ("Modifier l'adresse", '\u{E8AC}', "Ctrl+L"),
            Palette => ("Aller à… ou faire…", '\u{E945}', "Ctrl+K"),
            Terminal => ("Ouvrir un terminal ici", '\u{E756}', "Ctrl+Maj+E"),
            Claude => ("Lancer Claude ici", '\u{E945}', "Ctrl+Maj+K"),
            Code => ("Ouvrir dans VS Code", '\u{E943}', ""),
            WindowsExplorer => ("Ouvrir dans l'Explorateur Windows", '\u{EC50}', ""),
            Space => ("Analyser l'espace", '\u{EB05}', "Ctrl+E"),
            Pin => ("Épingler dans le volet", '\u{E718}', ""),
            Unpin => ("Retirer du volet", '\u{E77A}', ""),
            Color(None) => ("Couleur d'origine", '\u{E790}', ""),
            Color(Some(i)) => (crate::theme::FOLDERS[i as usize % crate::theme::FOLDERS.len()].0, '\u{E790}', ""),
            Settings => ("Réglages", '\u{E713}', "Ctrl+,"),
            Shortcuts => ("Raccourcis clavier", '\u{E92E}', "F1"),
            FullScreen => ("Plein écran", '\u{E740}', "F11"),
            FlipTheme => ("Thème clair ou sombre", '\u{E793}', ""),
            Quit => ("Fermer la fenêtre", '\u{E711}', "Alt+F4"),
        };
        Info { label, glyph, keys }
    }

    /// Commandes proposées dans la palette.
    pub const PALETTE: [Cmd; 56] = {
        use Cmd::*;
        [
            NewFolder, NewText, Search, SearchAll, Space, Claude, Terminal, Code, Home, Pc, Trash, NewTab, CloseTab,
            CloseOthers, ReopenTab, DuplicateTab, NewWindow, Split, OtherPane, Preview, QuickLook, View(self::View::Details),
            View(self::View::List), View(self::View::Grid), View(self::View::Gallery), Sort(crate::listing::Sort::Name),
            Sort(crate::listing::Sort::Date), Sort(crate::listing::Sort::Kind), Sort(crate::listing::Sort::Size), Flip,
            Group, FoldersFirst, Unfilter, Hidden, Extensions, SelectAll, Invert, Copy, Cut, Paste, Duplicate, Rename, Recycle, CopyPath, Locks, Compress,
            Extract, Undo, Refresh, Address, WindowsExplorer, EmptyTrash, Settings, Shortcuts, FlipTheme, FullScreen,
        ]
    };
}
