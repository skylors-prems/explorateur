//! Dessin : Direct2D et DirectWrite.
//!
//! Le rendu est volontairement logiciel : charger un pilote graphique coûte ici
//! 400 à 2000 ms au démarrage et 30 à 90 Mo, pour un temps par image équivalent.

use std::collections::HashMap;
use windows::Win32::Foundation::{GENERIC_WRITE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{HSTRING, Interface, PCWSTR, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

pub type Color = D2D1_COLOR_F;

pub const fn rgba(hex: u32, a: f32) -> Color {
    Color {
        r: ((hex >> 16) & 255) as f32 / 255.0,
        g: ((hex >> 8) & 255) as f32 / 255.0,
        b: (hex & 255) as f32 / 255.0,
        a,
    }
}

pub const fn rgb(hex: u32) -> Color {
    rgba(hex, 1.0)
}

pub trait Shade {
    fn alpha(self, a: f32) -> Color;
    fn mix(self, other: Color, t: f32) -> Color;
}

impl Shade for Color {
    /// Même couleur, opacité multipliée par `a`.
    fn alpha(self, a: f32) -> Color {
        Color { a: self.a * a, ..self }
    }

    fn mix(self, o: Color, t: f32) -> Color {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Color { r: m(self.r, o.r), g: m(self.g, o.g), b: m(self.b, o.b), a: m(self.a, o.a) }
    }
}

/// Rectangle en unités indépendantes de la résolution (96 par pouce).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }

    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }

    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }

    pub fn shift(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    pub fn clip(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        Rect::new(x, y, (self.right().min(o.right()) - x).max(0.0), (self.bottom().min(o.bottom()) - y).max(0.0))
    }

    pub fn meets(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }

    pub fn centered(&self, w: f32, h: f32) -> Rect {
        Rect::new(self.cx() - w / 2.0, self.cy() - h / 2.0, w, h)
    }

    /// Rectangle couvrant deux points, dans n'importe quel ordre.
    pub fn span(a: (f32, f32), b: (f32, f32)) -> Rect {
        Rect::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
    }

    pub fn take_left(&mut self, w: f32) -> Rect {
        let r = Rect::new(self.x, self.y, w.min(self.w), self.h);
        self.x += r.w;
        self.w -= r.w;
        r
    }

    pub fn take_right(&mut self, w: f32) -> Rect {
        let w = w.min(self.w);
        self.w -= w;
        Rect::new(self.x + self.w, self.y, w, self.h)
    }

    pub fn take_top(&mut self, h: f32) -> Rect {
        let r = Rect::new(self.x, self.y, self.w, h.min(self.h));
        self.y += r.h;
        self.h -= r.h;
        r
    }

    pub fn take_bottom(&mut self, h: f32) -> Rect {
        let h = h.min(self.h);
        self.h -= h;
        Rect::new(self.x, self.y + self.h, self.w, h)
    }

    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Font {
    Body,
    Strong,
    Small,
    SmallStrong,
    Caption,
    Title,
    Big,
    Huge,
    Mono,
    IconTiny,
    IconSmall,
    Icon,
    IconBig,
    IconHuge,
}

/// Polices de Windows 11, ou leurs aînées quand elles manquent (Windows 10).
fn families() -> [(PCWSTR, f32, DWRITE_FONT_WEIGHT); 14] {
    let old = cfg!(debug_assertions) && std::env::var_os("EXPLORATEUR_WINDOWS10").is_some();
    let fonts = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join("Fonts");
    let pick = |file: &str, new: PCWSTR, before: PCWSTR| if !old && fonts.join(file).is_file() { new } else { before };
    let text = pick("SegUIVar.ttf", w!("Segoe UI Variable Text"), w!("Segoe UI"));
    let small = pick("SegUIVar.ttf", w!("Segoe UI Variable Small"), w!("Segoe UI"));
    let display = pick("SegUIVar.ttf", w!("Segoe UI Variable Display"), w!("Segoe UI"));
    let icons = pick("SegoeIcons.ttf", w!("Segoe Fluent Icons"), w!("Segoe MDL2 Assets"));
    let mono = pick("CascadiaMono.ttf", w!("Cascadia Mono"), w!("Consolas"));
    const N: DWRITE_FONT_WEIGHT = DWRITE_FONT_WEIGHT_NORMAL;
    const S: DWRITE_FONT_WEIGHT = DWRITE_FONT_WEIGHT_SEMI_BOLD;
    [
        (text, 13.5, N),
        (text, 13.5, S),
        (text, 12.5, N),
        (text, 12.5, S),
        (small, 11.5, N),
        (display, 17.0, S),
        (display, 24.0, S),
        (display, 34.0, S),
        (mono, 12.5, N),
        (icons, 9.0, N),
        (icons, 12.0, N),
        (icons, 15.0, N),
        (icons, 24.0, N),
        (icons, 56.0, N),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Image prête à dessiner. Les dimensions sont en pixels réels.
#[derive(Clone)]
pub struct Image {
    bitmap: ID2D1Bitmap,
    pub w: u32,
    pub h: u32,
}

impl Image {
    pub fn bytes(&self) -> usize {
        self.w as usize * self.h as usize * 4
    }
}

/// Pixels BGRA prémultipliés, produits par les fils d'arrière-plan.
#[derive(Clone, Default)]
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

struct Laid {
    layout: IDWriteTextLayout,
    width: f32,
    height: f32,
    used: u32,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct TextKey {
    text: [u64; 2],
    font: Font,
    align: Align,
    w: i32,
    h: i32,
    lines: u8,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct FolderKey {
    color: u32,
    px: u32,
    part: u8,
}

pub struct Gfx {
    factory: ID2D1Factory,
    write: IDWriteFactory,
    formats: Vec<IDWriteTextFormat>,
    ellipsis: IDWriteInlineObject,
    target: ID2D1RenderTarget,
    window: Option<ID2D1HwndRenderTarget>,
    offscreen: Option<IWICBitmap>,
    brush: ID2D1SolidColorBrush,
    round_cap: ID2D1StrokeStyle,
    layouts: HashMap<TextKey, Laid>,
    folders: HashMap<FolderKey, Image>,
    scratch: Vec<u16>,
    frame: u32,
    pub scale: f32,
    /// Opacité appliquée à tout ce qui est dessiné (fondus).
    pub fade: f32,
}

fn pixel_format(alpha: D2D1_ALPHA_MODE) -> D2D1_PIXEL_FORMAT {
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: alpha }
}

fn properties(scale: f32, alpha: D2D1_ALPHA_MODE) -> D2D1_RENDER_TARGET_PROPERTIES {
    D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: pixel_format(alpha),
        dpiX: 96.0 * scale,
        dpiY: 96.0 * scale,
        ..Default::default()
    }
}

fn hash(text: &[u16]) -> [u64; 2] {
    let (mut a, mut b) = (0xcbf2_9ce4_8422_2325u64, text.len() as u64 ^ 0x9e37_79b9_7f4a_7c15);
    for &c in text {
        a = (a ^ c as u64).wrapping_mul(0x0000_0100_0000_01b3);
        b = (b.rotate_left(5) ^ c as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    [a, b]
}

impl Gfx {
    fn build(
        factory: ID2D1Factory,
        target: ID2D1RenderTarget,
        window: Option<ID2D1HwndRenderTarget>,
        offscreen: Option<IWICBitmap>,
        scale: f32,
    ) -> Result<Self> {
        unsafe {
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut formats = Vec::new();
            for (family, size, weight) in families() {
                let f = write.CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("fr-FR"),
                )?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                formats.push(f);
            }
            let ellipsis = write.CreateEllipsisTrimmingSign(&formats[0])?;
            let brush = target.CreateSolidColorBrush(&rgb(0xffffff), None)?;
            let round_cap = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                },
                None,
            )?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(Gfx {
                factory,
                write,
                formats,
                ellipsis,
                target,
                window,
                offscreen,
                brush,
                round_cap,
                layouts: HashMap::new(),
                folders: HashMap::new(),
                scratch: Vec::new(),
                frame: 0,
                scale,
                fade: 1.0,
            })
        }
    }

    pub fn for_window(hwnd: HWND, w: u32, h: u32, scale: f32) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let window = factory.CreateHwndRenderTarget(
                &properties(scale, D2D1_ALPHA_MODE_IGNORE),
                &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: D2D_SIZE_U { width: w.max(1), height: h.max(1) },
                    presentOptions: D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS | D2D1_PRESENT_OPTIONS_IMMEDIATELY,
                },
            )?;
            Self::build(factory, window.cast()?, Some(window), None, scale)
        }
    }

    /// Même dessin dans une image en mémoire, sans fenêtre : sert aux essais.
    pub fn offscreen(w: u32, h: u32, scale: f32) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let bitmap = wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let target = factory.CreateWicBitmapRenderTarget(&bitmap, &properties(scale, D2D1_ALPHA_MODE_PREMULTIPLIED))?;
            Self::build(factory, target, None, Some(bitmap), scale)
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if let Some(t) = &self.window {
            unsafe {
                let _ = t.Resize(&D2D_SIZE_U { width: w.max(1), height: h.max(1) });
            }
        }
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
        unsafe { self.target.SetDpi(96.0 * scale, 96.0 * scale) };
        self.folders.clear();
    }

    pub fn save_png(&self, path: &str) -> Result<()> {
        let Some(bitmap) = &self.offscreen else { return Ok(()) };
        unsafe {
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = wic.CreateStream()?;
            stream.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
            let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
            let frame = frame.unwrap();
            frame.Initialize(None)?;
            frame.WriteSource(bitmap, std::ptr::null())?;
            frame.Commit()?;
            encoder.Commit()
        }
    }

    /// Pixels du dessin en mémoire.
    pub fn pixels(&self) -> Vec<u8> {
        let Some(bitmap) = &self.offscreen else { return Vec::new() };
        let (mut w, mut h) = (0, 0);
        unsafe {
            let _ = bitmap.GetSize(&mut w, &mut h);
            let mut data = vec![0; (w * h * 4) as usize];
            let _ = bitmap.CopyPixels(std::ptr::null(), w * 4, &mut data);
            data
        }
    }

    pub fn begin(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.fade = 1.0;
        unsafe { self.target.BeginDraw() };
    }

    /// `false` si la surface est perdue : il faut recréer `Gfx`.
    pub fn end(&mut self) -> bool {
        if self.layouts.len() > 1500 {
            let limit = self.frame.saturating_sub(20);
            self.layouts.retain(|_, l| l.used >= limit);
        }
        unsafe { self.target.EndDraw(None, None).is_ok() }
    }

    fn paint(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c.alpha(self.fade)) };
        &self.brush
    }

    /// Aligne sur les pixels réels, pour des traits et des images nets.
    pub fn snap(&self, v: f32) -> f32 {
        (v * self.scale).round() / self.scale
    }

    pub fn snap_rect(&self, r: Rect) -> Rect {
        let (x, y) = (self.snap(r.x), self.snap(r.y));
        Rect::new(x, y, self.snap(r.right()) - x, self.snap(r.bottom()) - y)
    }

    pub fn px(&self, dip: f32) -> u32 {
        (dip * self.scale).round().max(1.0) as u32
    }

    pub fn push_clip(&self, r: Rect) {
        let r = self.snap_rect(r);
        unsafe { self.target.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn pop_clip(&self) {
        unsafe { self.target.PopAxisAlignedClip() };
    }

    pub fn fill(&self, r: Rect, c: Color) {
        let r = self.snap_rect(r);
        unsafe { self.target.FillRectangle(&r.d2d(), self.paint(c)) };
    }

    pub fn round(&self, r: Rect, radius: f32, c: Color) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let r = self.snap_rect(r);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.target.FillRoundedRectangle(&rr, self.paint(c)) };
    }

    /// Contour d'une épaisseur `width`, dessiné à l'intérieur du rectangle.
    pub fn outline(&self, r: Rect, radius: f32, width: f32, c: Color) {
        let width = (width * self.scale).round().max(1.0) / self.scale;
        let r = self.snap_rect(r).inset(width / 2.0, width / 2.0);
        let radius = (radius - width / 2.0).max(0.0);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.target.DrawRoundedRectangle(&rr, self.paint(c), width, None) };
    }

    pub fn circle(&self, x: f32, y: f32, radius: f32, c: Color) {
        let e = D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: radius, radiusY: radius };
        unsafe { self.target.FillEllipse(&e, self.paint(c)) };
    }

    pub fn ring(&self, x: f32, y: f32, radius: f32, width: f32, c: Color) {
        let e = D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: radius, radiusY: radius };
        unsafe { self.target.DrawEllipse(&e, self.paint(c), width, None) };
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        let v = |p: (f32, f32)| Vector2 { X: p.0, Y: p.1 };
        unsafe { self.target.DrawLine(v(a), v(b), self.paint(c), width, &self.round_cap) };
    }

    /// Trait fin horizontal d'un pixel réel.
    pub fn hline(&self, x: f32, y: f32, w: f32, c: Color) {
        self.fill(Rect::new(x, self.snap(y), w, 1.0 / self.scale), c);
    }

    pub fn vline(&self, x: f32, y: f32, h: f32, c: Color) {
        self.fill(Rect::new(self.snap(x), y, 1.0 / self.scale, h), c);
    }

    /// Arc de cercle ouvert, de `from` à `to` en tours, zéro en haut.
    pub fn arc(&self, x: f32, y: f32, radius: f32, from: f32, to: f32, width: f32, c: Color) {
        let span = (to - from).clamp(0.0, 0.9999);
        if span <= 0.0005 {
            return;
        }
        let at = |t: f32| {
            let a = t * std::f32::consts::TAU;
            Vector2 { X: x + radius * a.sin(), Y: y - radius * a.cos() }
        };
        unsafe {
            let Ok(path) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(at(from), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: at(from + span),
                size: D2D_SIZE_F { width: radius, height: radius },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if span > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_ok() {
                self.target.DrawGeometry(&path, self.paint(c), width, &self.round_cap);
            }
        }
    }

    pub fn spinner(&self, x: f32, y: f32, radius: f32, time: f64, c: Color) {
        let t = (time * 1.1).fract() as f32;
        self.arc(x, y, radius, t, t + 0.28, (radius * 0.24).max(1.5), c);
    }

    /// Dégradé linéaire dans un rectangle arrondi. `vertical` : du haut vers le bas.
    pub fn gradient(&self, r: Rect, radius: f32, from: Color, to: Color, vertical: bool) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let r = self.snap_rect(r);
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: from.alpha(self.fade) },
                D2D1_GRADIENT_STOP { position: 1.0, color: to.alpha(self.fade) },
            ];
            let Ok(stops) = self.target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            else {
                return;
            };
            let end = if vertical { Vector2 { X: r.x, Y: r.bottom() } } else { Vector2 { X: r.right(), Y: r.y } };
            let props =
                D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: r.x, Y: r.y }, endPoint: end };
            let Ok(brush) = self.target.CreateLinearGradientBrush(&props, None, &stops) else { return };
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            self.target.FillRoundedRectangle(&rr, &brush);
        }
    }

    /// Ombre douce sous une surface flottante.
    pub fn shadow(&self, r: Rect, radius: f32, size: f32, strength: f32) {
        const STEPS: i32 = 10;
        for i in 0..STEPS {
            let t = i as f32 / STEPS as f32;
            let grow = size * (1.0 - t);
            let a = strength * (0.35 + t) / STEPS as f32;
            self.round(r.inset(-grow, -grow).shift(0.0, size * 0.35), radius + grow, rgba(0, a));
        }
    }

    fn layout(&mut self, text: &[u16], font: Font, align: Align, w: f32, h: f32, lines: u8) -> Option<TextKey> {
        let key = TextKey {
            text: hash(text),
            font,
            align,
            w: (w * 4.0) as i32,
            h: (h * 4.0) as i32,
            lines,
        };
        let frame = self.frame;
        if let Some(l) = self.layouts.get_mut(&key) {
            l.used = frame;
            return Some(key);
        }
        unsafe {
            let format = &self.formats[font as usize];
            let layout = self.write.CreateTextLayout(text, format, w.max(1.0), h.max(1.0)).ok()?;
            let _ = layout.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            if lines != 1 {
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK);
            } else {
                let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }
            if w < 1e6 {
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                let _ = layout.SetTrimming(&trim, &self.ellipsis);
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            self.layouts.insert(
                key,
                Laid { layout, width: m.widthIncludingTrailingWhitespace, height: m.height, used: frame },
            );
        }
        Some(key)
    }

    fn draw_layout(&self, key: &TextKey, x: f32, y: f32, c: Color) {
        let Some(l) = self.layouts.get(key) else { return };
        let options = D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
        let at = Vector2 { X: self.snap(x), Y: self.snap(y) };
        unsafe { self.target.DrawTextLayout(at, &l.layout, self.paint(c), options) };
    }

    /// Une ligne, centrée verticalement, coupée par « … » si elle déborde.
    pub fn text16(&mut self, text: &[u16], r: Rect, font: Font, c: Color, align: Align) {
        if text.is_empty() || r.w < 2.0 || c.a * self.fade < 0.004 {
            return;
        }
        if let Some(key) = self.layout(text, font, align, r.w, r.h, 1) {
            self.draw_layout(&key, r.x, r.y, c);
        }
    }

    pub fn text(&mut self, text: &str, r: Rect, font: Font, c: Color, align: Align) {
        let mut wide = std::mem::take(&mut self.scratch);
        wide.clear();
        wide.extend(text.encode_utf16());
        self.text16(&wide, r, font, c, align);
        self.scratch = wide;
    }

    /// Texte sur plusieurs lignes, depuis le haut du rectangle. Retourne la hauteur occupée.
    pub fn paragraph(&mut self, text: &[u16], r: Rect, font: Font, c: Color, align: Align) -> f32 {
        if text.is_empty() || r.w < 2.0 {
            return 0.0;
        }
        let Some(key) = self.layout(text, font, align, r.w, r.h, 0) else { return 0.0 };
        self.draw_layout(&key, r.x, r.y, c);
        self.layouts.get(&key).map_or(0.0, |l| l.height.min(r.h))
    }

    pub fn width16(&mut self, text: &[u16], font: Font) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        self.layout(text, font, Align::Left, 1e7, 20.0, 1).and_then(|k| self.layouts.get(&k)).map_or(0.0, |l| l.width)
    }

    pub fn width(&mut self, text: &str, font: Font) -> f32 {
        let mut wide = std::mem::take(&mut self.scratch);
        wide.clear();
        wide.extend(text.encode_utf16());
        let w = self.width16(&wide, font);
        self.scratch = wide;
        w
    }

    /// Position dans le texte la plus proche de l'abscisse `x`.
    pub fn caret_at(&mut self, text: &[u16], font: Font, x: f32) -> usize {
        let Some(key) = self.layout(text, font, Align::Left, 1e7, 20.0, 1) else { return 0 };
        let Some(l) = self.layouts.get(&key) else { return 0 };
        unsafe {
            let (mut trailing, mut inside) = Default::default();
            let mut m = DWRITE_HIT_TEST_METRICS::default();
            if l.layout.HitTestPoint(x, 10.0, &mut trailing, &mut inside, &mut m).is_err() {
                return 0;
            }
            let extra = if trailing.as_bool() { m.length } else { 0 };
            ((m.textPosition + extra) as usize).min(text.len())
        }
    }

    pub fn icon(&mut self, glyph: char, x: f32, y: f32, font: Font, c: Color) {
        let mut buf = [0u16; 2];
        let g = glyph.encode_utf16(&mut buf);
        self.text16(g, Rect::new(x - 40.0, y - 40.0, 80.0, 80.0), font, c, Align::Center);
    }

    pub fn image(&self, p: &Pixels) -> Option<Image> {
        if p.w == 0 || p.h == 0 || p.data.len() < p.w as usize * p.h as usize * 4 {
            return None;
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: pixel_format(D2D1_ALPHA_MODE_PREMULTIPLIED),
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U { width: p.w, height: p.h };
        let bitmap = unsafe { self.target.CreateBitmap(size, Some(p.data.as_ptr().cast()), p.w * 4, &props).ok()? };
        Some(Image { bitmap, w: p.w, h: p.h })
    }

    pub fn draw(&self, img: &Image, r: Rect, opacity: f32) {
        let r = self.snap_rect(r);
        let exact = self.px(r.w) == img.w && self.px(r.h) == img.h;
        let mode = if exact { D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR } else { D2D1_BITMAP_INTERPOLATION_MODE_LINEAR };
        unsafe { self.target.DrawBitmap(&img.bitmap, Some(&r.d2d()), opacity * self.fade, mode, None) };
    }

    /// Portion `src` (en pixels de l'image) dessinée dans `r`.
    pub fn draw_part(&self, img: &Image, r: Rect, src: Rect, opacity: f32) {
        unsafe {
            self.target.DrawBitmap(
                &img.bitmap,
                Some(&r.d2d()),
                opacity * self.fade,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                Some(&src.d2d()),
            )
        };
    }

    /// Image à coins arrondis qui remplit `r` (rognée si les proportions diffèrent).
    pub fn draw_round(&self, img: &Image, r: Rect, radius: f32, opacity: f32) {
        let r = self.snap_rect(r);
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let s = (r.w / img.w as f32).max(r.h / img.h as f32);
        let (dx, dy) = (r.cx() - img.w as f32 * s / 2.0, r.cy() - img.h as f32 * s / 2.0);
        unsafe {
            let props = D2D1_BITMAP_BRUSH_PROPERTIES {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            };
            let look = D2D1_BRUSH_PROPERTIES {
                opacity: opacity * self.fade,
                transform: Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: dx, M32: dy },
            };
            let Ok(brush) = self.target.CreateBitmapBrush(&img.bitmap, Some(&props), Some(&look)) else { return };
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            self.target.FillRoundedRectangle(&rr, &brush);
        }
    }

    /// Tourne tout ce qui suit de `degrees` autour d'un point ; `None` pour revenir à la normale.
    pub fn rotate(&self, about: Option<(f32, f32, f32)>) {
        let m = match about {
            None => Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 },
            Some((degrees, x, y)) => {
                let (s, c) = degrees.to_radians().sin_cos();
                Matrix3x2 { M11: c, M12: s, M21: -s, M22: c, M31: x - c * x + s * y, M32: y - s * x - c * y }
            }
        };
        unsafe { self.target.SetTransform(&m) };
    }

    fn figure(&self, build: impl Fn(&ID2D1GeometrySink)) -> Option<ID2D1PathGeometry> {
        unsafe {
            let path = self.factory.CreatePathGeometry().ok()?;
            let sink = path.Open().ok()?;
            build(&sink);
            sink.Close().ok()?;
            Some(path)
        }
    }

    /// Une partie du dossier (0 : dos, 1 : face), gardée en image pour ne la calculer qu'une fois.
    fn folder_part(&mut self, color: u32, px: u32, part: u8) -> Option<Image> {
        let key = FolderKey { color, px, part };
        if let Some(i) = self.folders.get(&key) {
            return Some(i.clone());
        }
        let side = px as f32;
        let k = side / 100.0;
        let p = |x: f32, y: f32| Vector2 { X: x * k, Y: y * k };
        let arc = |sink: &ID2D1GeometrySink, x: f32, y: f32, r: f32| unsafe {
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: p(x, y),
                size: D2D_SIZE_F { width: r * k, height: r * k },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
        };
        let shape = self.figure(|s| unsafe {
            if part == 0 {
                s.BeginFigure(p(5.0, 24.0), D2D1_FIGURE_BEGIN_FILLED);
                arc(s, 13.0, 16.0, 8.0);
                s.AddLine(p(35.0, 16.0));
                s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(40.0, 16.0), point2: p(42.0, 18.0), point3: p(45.0, 21.5) });
                s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(47.0, 24.0), point2: p(49.0, 25.0), point3: p(53.0, 25.0) });
                s.AddLine(p(87.0, 25.0));
                arc(s, 95.0, 33.0, 8.0);
                s.AddLine(p(95.0, 74.0));
                arc(s, 87.0, 82.0, 8.0);
                s.AddLine(p(13.0, 82.0));
                arc(s, 5.0, 74.0, 8.0);
            } else {
                s.BeginFigure(p(5.0, 44.0), D2D1_FIGURE_BEGIN_FILLED);
                arc(s, 13.0, 36.0, 8.0);
                s.AddLine(p(87.0, 36.0));
                arc(s, 95.0, 44.0, 8.0);
                s.AddLine(p(95.0, 77.0));
                arc(s, 87.0, 85.0, 8.0);
                s.AddLine(p(13.0, 85.0));
                arc(s, 5.0, 77.0, 8.0);
            }
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
        })?;
        let base = rgb(color);
        let (top, bottom) = if part == 0 {
            (base.mix(rgb(0x000000), 0.22), base.mix(rgb(0x000000), 0.34))
        } else {
            (base.mix(rgb(0xffffff), 0.22), base.mix(rgb(0x000000), 0.10))
        };
        let image = unsafe {
            let size = D2D_SIZE_F { width: side, height: side };
            let pixels = D2D_SIZE_U { width: px, height: px };
            let format = pixel_format(D2D1_ALPHA_MODE_PREMULTIPLIED);
            let t = self
                .target
                .CreateCompatibleRenderTarget(Some(&size), Some(&pixels), Some(&format), D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE)
                .ok()?;
            t.SetDpi(96.0, 96.0);
            t.BeginDraw();
            t.Clear(Some(&rgba(0, 0.0)));
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: top },
                D2D1_GRADIENT_STOP { position: 1.0, color: bottom },
            ];
            let stops = t.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok()?;
            let line = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: p(0.0, 16.0), endPoint: p(0.0, 85.0) };
            let brush = t.CreateLinearGradientBrush(&line, None, &stops).ok()?;
            t.FillGeometry(&shape, &brush, None);
            if part == 1 {
                // Reflet sur l'arête du haut.
                let shine = t.CreateSolidColorBrush(&rgba(0xffffff, 0.45), None).ok()?;
                let clip = D2D_RECT_F { left: 9.0 * k, top: 36.0 * k, right: 91.0 * k, bottom: 38.2 * k };
                t.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                t.FillGeometry(&shape, &shine, None);
                t.PopAxisAlignedClip();
            }
            t.EndDraw(None, None).ok()?;
            Image { bitmap: t.GetBitmap().ok()?, w: px, h: px }
        };
        self.folders.insert(key, image.clone());
        Some(image)
    }

    /// Dossier dessiné à la taille exacte de l'écran, donc toujours net.
    pub fn folder(&mut self, r: Rect, color: u32, opacity: f32) {
        self.folder_back(r, color, opacity);
        self.folder_front(r, color, opacity);
    }

    pub fn folder_back(&mut self, r: Rect, color: u32, opacity: f32) {
        let r = self.snap_rect(r);
        if let Some(i) = self.folder_part(color, self.px(r.w), 0) {
            self.draw(&i, r, opacity);
        }
    }

    pub fn folder_front(&mut self, r: Rect, color: u32, opacity: f32) {
        let r = self.snap_rect(r);
        if let Some(i) = self.folder_part(color, self.px(r.w), 1) {
            self.draw(&i, r, opacity);
        }
    }

    /// Étincelle orange qui marque les dossiers Claude.
    pub fn spark(&self, x: f32, y: f32, radius: f32, c: Color) {
        for i in 0..5 {
            let a = i as f32 * std::f32::consts::PI / 5.0 + 0.2;
            let (s, co) = a.sin_cos();
            let l = if i % 2 == 0 { radius } else { radius * 0.82 };
            self.line((x - co * l, y - s * l), (x + co * l, y + s * l), radius * 0.26, c);
        }
    }

    pub fn forget_text(&mut self) {
        self.layouts.clear();
    }
}
