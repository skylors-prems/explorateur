//! Fond de fenêtre teinté par le papier peint, très flou.

use crate::disk;
use crate::gfx::{Pixels, Shade, rgb};
use crate::images;
use crate::settings::data_dir;
use std::path::PathBuf;
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};

const W: usize = 480;
const H: usize = 300;
/// Taille à laquelle l'image est floutée.
const SW: usize = 48;
const SH: usize = 30;

fn wallpaper() -> Option<PathBuf> {
    let mut name = [0u16; 520];
    unsafe {
        SystemParametersInfoW(SPI_GETDESKWALLPAPER, name.len() as u32, Some(name.as_mut_ptr().cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).ok()?;
    }
    let len = name.iter().position(|&c| c == 0)?;
    (len > 0).then(|| disk::from_wide(&name[..len]))
}

/// Petite version floue du papier peint, gardée sur le disque.
fn blurred() -> Option<Vec<[f32; 3]>> {
    let path = wallpaper()?;
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    let age = modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let tag = format!("{}|{age}|2\n", path.display());
    let cache = data_dir().join("fond.bin");
    let unpack = |d: &[u8]| d.chunks_exact(3).map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect::<Vec<_>>();
    if let Ok(data) = std::fs::read(&cache)
        && let Some(rest) = data.strip_prefix(tag.as_bytes())
        && rest.len() == SW * SH * 3
    {
        return Some(unpack(rest));
    }
    let small = images::decode(&path, (160, 160))?.pixels;
    let mut img = vec![[0f32; 3]; SW * SH];
    for (i, p) in img.iter_mut().enumerate() {
        let x = (i % SW) * small.w as usize / SW;
        let y = (i / SW) * small.h as usize / SH;
        let at = (y * small.w as usize + x) * 4;
        *p = [small.data[at + 2] as f32, small.data[at + 1] as f32, small.data[at] as f32];
    }
    for _ in 0..3 {
        img = blur(&img, true);
        img = blur(&img, false);
    }
    let bytes: Vec<u8> = img.iter().flatten().map(|v| v.round() as u8).collect();
    let _ = std::fs::create_dir_all(data_dir());
    let _ = std::fs::write(cache, [tag.as_bytes(), &bytes].concat());
    Some(img)
}

fn blur(img: &[[f32; 3]], across: bool) -> Vec<[f32; 3]> {
    const R: isize = 5;
    (0..SW * SH)
        .map(|i| {
            let (x, y) = ((i % SW) as isize, (i / SW) as isize);
            let mut sum = [0f32; 3];
            for d in -R..=R {
                let (sx, sy) = if across { (x + d, y) } else { (x, y + d) };
                let p = img[sy.clamp(0, SH as isize - 1) as usize * SW + sx.clamp(0, SW as isize - 1) as usize];
                (0..3).for_each(|c| sum[c] += p[c]);
            }
            sum.map(|v| v / (2 * R + 1) as f32)
        })
        .collect()
}

pub fn make(dark: bool) -> Option<Pixels> {
    let img = blurred()?;
    let base = if dark { rgb(0x0f1118) } else { rgb(0xe9ecf3) };
    let mut data = Vec::with_capacity(W * H * 4);
    let mut seed = 0x2545_f491u32;
    for y in 0..H {
        for x in 0..W {
            let (fx, fy) = (x as f32 / W as f32 * (SW - 1) as f32, y as f32 / H as f32 * (SH - 1) as f32);
            let (x0, y0) = (fx as usize, fy as usize);
            let (tx, ty) = (fx.fract(), fy.fract());
            let at = |x: usize, y: usize, c: usize| img[y.min(SH - 1) * SW + x.min(SW - 1)][c];
            let mix = |c: usize| {
                let top = at(x0, y0, c) * (1.0 - tx) + at(x0 + 1, y0, c) * tx;
                let low = at(x0, y0 + 1, c) * (1.0 - tx) + at(x0 + 1, y0 + 1, c) * tx;
                (top * (1.0 - ty) + low * ty) / 255.0
            };
            let mut c = rgb(0);
            (c.r, c.g, c.b) = (mix(0), mix(1), mix(2));
            // Assombrir ou éclaircir pour que le texte reste toujours lisible.
            let light = 0.299 * c.r + 0.587 * c.g + 0.114 * c.b;
            if dark && light > 0.34 {
                c = c.mix(rgb(0), 1.0 - 0.34 / light);
            } else if !dark {
                // Un papier peint sombre ne doit pas salir le fond : n'en garder que la teinte.
                let top = c.r.max(c.g).max(c.b).max(0.02);
                let hue = rgb(0).mix(c, 1.0 / top);
                c = rgb(0xffffff).mix(hue, 0.42 * (top * 3.0).min(1.0));
            }
            let c = base.mix(c, if dark { 0.46 } else { 0.62 });
            // Un grain imperceptible évite les bandes dans les dégradés sombres.
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let grain = (seed & 255) as f32 / 255.0;
            data.extend([c.b, c.g, c.r].map(|v| (v * 255.0 + grain).clamp(0.0, 255.0) as u8));
            data.push(255);
        }
    }
    Some(Pixels { w: W as u32, h: H as u32, data })
}
