//! Planche des icônes disponibles : `glyphes sortie.png E700 E7FF`.
use explorateur::gfx::{Align, Font, Gfx, Rect, rgb};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    explorateur::images::start_com();
    let codes: Vec<u32> = if a.len() == 3 {
        let n = |i: usize| u32::from_str_radix(&a[i], 16).unwrap();
        (n(1)..=n(2)).collect()
    } else {
        a[1..].iter().map(|c| u32::from_str_radix(c, 16).unwrap()).collect()
    };
    let rows = codes.len().div_ceil(16) as u32;
    let mut g = Gfx::offscreen(16 * 80, rows * 74, 1.0).unwrap();
    g.begin();
    g.fill(Rect::new(0.0, 0.0, 2000.0, 9000.0), rgb(0x161922));
    for (i, c) in codes.iter().enumerate() {
        let (x, y) = ((i % 16) as f32 * 80.0, (i / 16) as f32 * 74.0);
        g.icon(char::from_u32(*c).unwrap_or(' '), x + 40.0, y + 28.0, Font::IconBig, rgb(0xeceef5));
        g.text(&format!("{c:X}"), Rect::new(x, y + 50.0, 80.0, 18.0), Font::Caption, rgb(0x8B9BFF), Align::Center);
    }
    g.end();
    g.save_png(&a[0]).unwrap();
}
