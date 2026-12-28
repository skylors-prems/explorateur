//! Couleurs de l'interface, en version sombre et claire.

use crate::gfx::{Color, Shade, rgb, rgba};
use windows::core::w;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Mode {
    Auto,
    Dark,
    Light,
}

/// La dernière entrée reprend la couleur choisie dans Windows.
pub const ACCENTS: [(&str, u32); 8] = [
    ("Pervenche", 0x8B9BFF),
    ("Océan", 0x45B8FF),
    ("Menthe", 0x3DD6A3),
    ("Soleil", 0xFFB84D),
    ("Corail", 0xFF7D6B),
    ("Rose", 0xFF7AB8),
    ("Lavande", 0xBD93FF),
    ("Windows", 0),
];

/// Couleurs proposées pour les dossiers.
pub const FOLDERS: [(&str, u32); 9] = [
    ("Jaune", 0xF6BE4F),
    ("Orange", 0xF28B4B),
    ("Rouge", 0xEF5F6B),
    ("Rose", 0xF27BB5),
    ("Violet", 0xA583F5),
    ("Bleu", 0x5B9DFF),
    ("Turquoise", 0x35C5CF),
    ("Vert", 0x4CC98A),
    ("Gris", 0x8E98AC),
];

pub const FOLDER: u32 = 0xF6BE4F;
pub const CLAUDE: u32 = 0xD97757;

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub accent: Color,
    pub on_accent: Color,
    /// Fond de la fenêtre.
    pub base: Color,
    /// Surface qui porte les fichiers.
    pub card: Color,
    /// Menus et fenêtres flottantes.
    pub raised: Color,
    pub field: Color,
    pub line: Color,
    pub text: Color,
    pub soft: Color,
    pub faint: Color,
    pub hover: Color,
    pub press: Color,
    pub select: Color,
    pub danger: Color,
    pub good: Color,
    pub warn: Color,
    /// Force des ombres : discrètes sur fond clair.
    pub shade: f32,
}

fn luminance(c: Color) -> f32 {
    0.299 * c.r + 0.587 * c.g + 0.114 * c.b
}

impl Theme {
    pub fn new(dark: bool, accent: u32) -> Theme {
        let picked = rgb(accent);
        // Un accent trop sombre (ou trop clair) disparaîtrait sur le fond.
        let accent = if dark {
            picked.mix(rgb(0xffffff), (0.52 - luminance(picked)).max(0.0) * 0.9)
        } else {
            picked.mix(rgb(0x000000), (luminance(picked) - 0.42).max(0.0) * 0.95)
        };
        let on_accent = if luminance(accent) > 0.55 { rgb(0x10121a) } else { rgb(0xffffff) };
        if dark {
            Theme {
                dark,
                accent,
                on_accent,
                base: rgb(0x0f1118),
                card: rgba(0x161922, 0.88),
                raised: rgb(0x212531),
                field: rgba(0xffffff, 0.055),
                line: rgba(0xffffff, 0.075),
                text: rgb(0xeceef5),
                soft: rgb(0xa6adbf),
                faint: rgb(0x757d90),
                hover: rgba(0xffffff, 0.06),
                press: rgba(0xffffff, 0.10),
                select: accent.alpha(0.20),
                danger: rgb(0xff6b72),
                good: rgb(0x4cd69a),
                warn: rgb(0xffbe5c),
                shade: 1.0,
            }
        } else {
            Theme {
                dark,
                accent,
                on_accent,
                base: rgb(0xe9ecf3),
                card: rgba(0xffffff, 0.90),
                raised: rgb(0xffffff),
                field: rgba(0xffffff, 0.75),
                line: rgba(0x0b1020, 0.09),
                text: rgb(0x1a1d27),
                soft: rgb(0x565d70),
                faint: rgb(0x858c9d),
                hover: rgba(0x0b1020, 0.05),
                press: rgba(0x0b1020, 0.09),
                select: accent.alpha(0.16),
                danger: rgb(0xd63a45),
                good: rgb(0x1f9d63),
                warn: rgb(0xb97a10),
                shade: 0.34,
            }
        }
    }

    /// Couleur d'une famille ou d'un dossier, lisible sur le fond du thème.
    pub fn tint(&self, hex: u32) -> Color {
        let c = rgb(hex);
        if self.dark { c } else { c.mix(rgb(0x000000), 0.18) }
    }
}

fn dword(key: windows::core::PCWSTR, value: windows::core::PCWSTR) -> Option<u32> {
    let (mut data, mut size) = (0u32, 4u32);
    let read = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, value, RRF_RT_REG_DWORD, None, Some((&raw mut data).cast()), Some(&mut size))
    };
    read.is_ok().then_some(data)
}

pub fn system_is_dark() -> bool {
    dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("AppsUseLightTheme")) == Some(0)
}

pub fn system_accent() -> u32 {
    // Windows range la couleur en bleu, vert, rouge.
    let c = dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor")).unwrap_or(0xff9b8b);
    (c & 0xff) << 16 | c & 0xff00 | (c >> 16) & 0xff
}
