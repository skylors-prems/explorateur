//! Icônes, vignettes et décodage d'images, sur des fils séparés.

use crate::disk::{self, Buffer};
use crate::gfx::{Gfx, Image, Pixels};
use crate::kind::{self, Kind};
use crate::ops::shell_name;
use crate::wake::Waker;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use windows::Win32::Foundation::{GENERIC_READ, SIZE};
use windows::Win32::Graphics::Gdi::{
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits,
    GetObjectW, HBITMAP,
};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHCreateMemStream, SHDefExtractIconW, SIIGBF, SIIGBF_ICONONLY,
    SIIGBF_INCACHEONLY, SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};
use windows::core::{HRESULT, Interface, PCWSTR, Result, w};

pub fn start_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

fn wic() -> Result<IWICImagingFactory> {
    thread_local!(static WIC: RefCell<Option<IWICImagingFactory>> = const { RefCell::new(None) });
    WIC.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = Some(unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? });
        }
        Ok(slot.clone().unwrap())
    })
}

/// Un autre logiciel occupe le cache d'icônes de Windows : redemander un peu plus tard.
const NOT_READY: HRESULT = HRESULT(0x8000_000A_u32 as i32);

/// Vignette ou icône fournie par Windows.
pub fn from_shell(path: &Path, px: u32, flags: SIIGBF) -> Option<Pixels> {
    let name = shell_name(path);
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None).ok()?;
        let mut tries = if flags.contains(SIIGBF_INCACHEONLY) { 0 } else { 10 };
        let bitmap = loop {
            match item.GetImage(SIZE { cx: px as i32, cy: px as i32 }, SIIGBF_RESIZETOFIT | flags) {
                Err(e) if e.code() == NOT_READY && tries > 0 => {
                    std::thread::sleep(std::time::Duration::from_millis(110 - 10 * tries));
                    tries -= 1;
                }
                r => break r.ok()?,
            }
        };
        let pixels = read_bitmap(bitmap);
        let _ = DeleteObject(bitmap.into());
        pixels
    }
}

unsafe fn read_bitmap(bitmap: HBITMAP) -> Option<Pixels> {
    unsafe {
        let mut info = BITMAP::default();
        let read = GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some((&raw mut info).cast()));
        let (w, h) = (info.bmWidth, info.bmHeight.abs());
        if read == 0 || w <= 0 || h <= 0 {
            return None;
        }
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // de haut en bas
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut data = vec![0u8; w as usize * h as usize * 4];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(dc, bitmap, 0, h as u32, Some(data.as_mut_ptr().cast()), &mut header, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        if lines == 0 {
            return None;
        }
        // Certaines images n'ont pas de transparence : alpha partout à zéro.
        if data.chunks_exact(4).all(|p| p[3] == 0) {
            data.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        } else if data.chunks_exact(4).any(|p| p[..3].iter().any(|c| *c > p[3])) {
            // Une couleur plus forte que l'opacité : transparence non prémultipliée,
            // qui ferait un liseré clair autour des icônes.
            for p in data.chunks_exact_mut(4) {
                let a = p[3] as u32;
                p[..3].iter_mut().for_each(|c| *c = ((*c as u32 * a + 127) / 255) as u8);
            }
        }
        Some(Pixels { w: w as u32, h: h as u32, data })
    }
}

/// Rotation enregistrée par l'appareil photo.
fn orientation(frame: &IWICBitmapFrameDecode) -> WICBitmapTransformOptions {
    let code = unsafe {
        let mut v = PROPVARIANT::default();
        let read = frame.GetMetadataQueryReader().and_then(|r| r.GetMetadataByName(w!("/app1/ifd/{ushort=274}"), &mut v));
        let code = if read.is_ok() { u16::try_from(&v).unwrap_or(1) } else { 1 };
        let _ = PropVariantClear(&mut v);
        code
    };
    match code {
        2 => WICBitmapTransformFlipHorizontal,
        3 => WICBitmapTransformRotate180,
        4 => WICBitmapTransformFlipVertical,
        5 => WICBitmapTransformOptions(WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0),
        6 => WICBitmapTransformRotate90,
        7 => WICBitmapTransformOptions(WICBitmapTransformRotate270.0 | WICBitmapTransformFlipHorizontal.0),
        8 => WICBitmapTransformRotate270,
        _ => WICBitmapTransformRotate0,
    }
}

/// Icône rangée dans un programme, à la taille exacte. Windows encadre de blanc celles
/// qui n'existent pas en grand ; ici elles sont simplement agrandies.
fn program_icon(path: &Path, px: u32) -> Option<Pixels> {
    unsafe {
        let name = shell_name(path);
        let mut icon = HICON::default();
        SHDefExtractIconW(PCWSTR(name.as_ptr()), 0, 0, Some(&mut icon), None, px).ok().ok()?;
        if icon.is_invalid() {
            return None;
        }
        let made = wic().ok().and_then(|w| {
            let source = w.CreateBitmapFromHICON(icon).ok()?;
            let convert = w.CreateFormatConverter().ok()?;
            convert.Initialize(&source, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
            let (mut w, mut h) = (0, 0);
            convert.GetSize(&mut w, &mut h).ok()?;
            let mut data = vec![0u8; w as usize * h as usize * 4];
            convert.CopyPixels(std::ptr::null(), w * 4, &mut data).ok()?;
            Some(Pixels { w, h, data })
        });
        let _ = DestroyIcon(icon);
        made
    }
}

pub struct Decoded {
    pub pixels: Pixels,
    /// Dimensions d'origine, dans le bon sens.
    pub full: (u32, u32),
}

/// Décode une image en la réduisant pour tenir dans `max` pixels de côté.
pub fn decode(path: &Path, max: (u32, u32)) -> Option<Decoded> {
    let name = disk::wide(path);
    unsafe {
        let wic = wic().ok()?;
        let options = WICDecodeMetadataCacheOnDemand;
        let decoder = wic.CreateDecoderFromFilename(PCWSTR(name.as_ptr()), None, GENERIC_READ, options).ok()?;
        // Une icône contient plusieurs tailles : prendre la plus grande.
        let mut best = (0, 0);
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ico")) {
            for i in 0..decoder.GetFrameCount().ok()? {
                let (mut w, mut h) = (0, 0);
                let f = decoder.GetFrame(i).ok()?;
                if f.GetSize(&mut w, &mut h).is_ok() && w > best.1 {
                    best = (i, w);
                }
            }
        }
        let frame = decoder.GetFrame(best.0).ok()?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let turn = orientation(&frame);
        let sideways = turn.0 & 1 != 0;
        let (fw, fh) = if sideways { (h, w) } else { (w, h) };
        let k = (max.0 as f64 / fw as f64).min(max.1 as f64 / fh as f64).min(1.0);
        let (sw, sh) = (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1));
        let mut source: IWICBitmapSource = frame.cast().ok()?;
        if k < 1.0 {
            let scaler = wic.CreateBitmapScaler().ok()?;
            scaler.Initialize(&source, sw, sh, WICBitmapInterpolationModeFant).ok()?;
            source = scaler.cast().ok()?;
        }
        let converter = wic.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &source,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        source = converter.cast().ok()?;
        if turn != WICBitmapTransformRotate0 {
            // La rotation lit l'image en désordre : la garder d'abord en mémoire.
            let kept = wic.CreateBitmapFromSource(&source, WICBitmapCacheOnLoad).ok()?;
            let rotator = wic.CreateBitmapFlipRotator().ok()?;
            rotator.Initialize(&kept, turn).ok()?;
            source = rotator.cast().ok()?;
        }
        let (mut w, mut h) = (0, 0);
        source.GetSize(&mut w, &mut h).ok()?;
        let mut data = vec![0u8; w as usize * h as usize * 4];
        source.CopyPixels(std::ptr::null(), w * 4, &mut data).ok()?;
        Some(Decoded { pixels: Pixels { w, h, data }, full: (fw, fh) })
    }
}

/// Image du presse-papiers convertie en fichier PNG.
pub fn bitmap_to_png(bitmap: HBITMAP) -> Option<Vec<u8>> {
    unsafe {
        let wic = wic().ok()?;
        let source = wic.CreateBitmapFromHBITMAP(bitmap, Default::default(), WICBitmapIgnoreAlpha).ok()?;
        let stream = SHCreateMemStream(None)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).ok()?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut()).ok()?;
        let frame = frame?;
        frame.Initialize(None).ok()?;
        frame.WriteSource(&source, std::ptr::null()).ok()?;
        frame.Commit().ok()?;
        encoder.Commit().ok()?;
        let mut size = 0;
        stream.Seek(0, STREAM_SEEK_END, Some(&mut size)).ok()?;
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut data = vec![0u8; size as usize];
        stream.Read(data.as_mut_ptr().cast(), size as u32, None).ok().ok()?;
        Some(data)
    }
}

/// Dimensions d'une image sans la décoder.
pub fn dimensions(path: &Path) -> Option<(u32, u32)> {
    let name = disk::wide(path);
    unsafe {
        let options = WICDecodeMetadataCacheOnDemand;
        let decoder = wic().ok()?.CreateDecoderFromFilename(PCWSTR(name.as_ptr()), None, GENERIC_READ, options).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).ok()?;
        Some(if orientation(&frame).0 & 1 != 0 { (h, w) } else { (w, h) })
    }
}

/// Images que Windows sait décoder directement, plus vite que son moteur de vignettes.
fn is_plain_image(ext: u64) -> bool {
    ["png", "jpg", "jpeg", "jfif", "gif", "bmp", "webp", "tif", "tiff", "ico"].iter().any(|e| kind::pack(e) == ext)
}

fn thumbnail(path: &Path, px: u32) -> Option<Pixels> {
    // D'abord ce que Windows a déjà calculé, puis notre décodeur, puis le sien.
    let cached = from_shell(path, px, SIIGBF_THUMBNAILONLY | SIIGBF_INCACHEONLY);
    if cached.is_some() {
        return cached;
    }
    let name = shell_name(path);
    let ext = kind::extension(&name[..name.len() - 1]);
    if is_plain_image(ext)
        && let Some(d) = decode(path, (px, px))
    {
        return Some(d.pixels);
    }
    from_shell(path, px, SIIGBF_THUMBNAILONLY)
}

/// Jusqu'à trois images du dossier, pour les montrer dépassant de son icône.
fn peek(dir: &Path, px: u32) -> Vec<Pixels> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut seen = 0;
    let _ = disk::read_dir(dir, &mut Buffer::default(), &mut |e| {
        seen += 1;
        let ext = kind::extension(e.name);
        let usable = !e.is_dir()
            && e.attrs & (disk::REMOTE | disk::HIDDEN | disk::SYSTEM) == 0
            && kind::of_extension(ext).is_visual()
            && ext != kind::pack("ico")
            && ext != kind::pack("svg");
        if usable {
            found.push(dir.join(disk::from_wide(e.name)));
        }
        found.len() < 3 && seen < 400
    });
    found.iter().filter_map(|p| thumbnail(p, px)).collect()
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    /// Vraie vignette d'un fichier.
    Thumb(PathBuf, i64, u32),
    /// Icône commune à une extension ; le chemin n'est qu'un exemple, hors de la clé.
    Type(u64, u32),
    /// Icône propre à un fichier (programme, raccourci…).
    File(PathBuf, u32),
    /// Images contenues dans un dossier.
    Peek(PathBuf, i64, u32),
}

enum Slot {
    Pending,
    Missing,
    Ready { images: Vec<Image>, used: u64, born: f64 },
}

type Job = (Key, PathBuf);
type Queue = Arc<(Mutex<Vec<Job>>, Condvar)>;

pub struct Images {
    queue: Queue,
    results: Receiver<(Key, Vec<Pixels>)>,
    /// Reçues, pas encore transformées en images affichables.
    ready: Vec<(Key, Vec<Pixels>)>,
    slots: HashMap<Key, Slot>,
    bytes: usize,
    frame: u64,
    budget: usize,
}

const MAX_PENDING: usize = 300;
const FILE_ICONS: [&str; 9] = ["exe", "lnk", "ico", "url", "msi", "scr", "appref-ms", "cur", "ani"];

pub fn has_own_icon(ext: u64) -> bool {
    FILE_ICONS.iter().any(|e| kind::pack(e) == ext)
}

fn worker(queue: Queue, tx: Sender<(Key, Vec<Pixels>)>, wake: Waker) {
    start_com();
    loop {
        let (key, sample) = {
            let (lock, ready) = &*queue;
            let mut pending = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = pending.pop() {
                    break job;
                }
                pending = ready.wait(pending).unwrap_or_else(|e| e.into_inner());
            }
        };
        // Un fichier abîmé ne doit pas emporter le fil.
        let made = std::panic::catch_unwind(|| match &key {
            Key::Thumb(path, _, px) => thumbnail(path, *px).into_iter().collect(),
            Key::Type(_, px) => from_shell(&sample, *px, SIIGBF_ICONONLY).into_iter().collect(),
            Key::File(path, px) => {
                let program = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("ico"));
                let own = program.then(|| program_icon(path, *px)).flatten();
                own.or_else(|| from_shell(path, *px, SIIGBF_ICONONLY)).into_iter().collect()
            }
            Key::Peek(path, _, px) => peek(path, *px),
        });
        if tx.send((key, made.unwrap_or_default())).is_err() {
            return;
        }
        wake.wake();
    }
}

impl Images {
    pub fn new(wake: &Waker) -> Self {
        let queue: Queue = Arc::default();
        let (tx, results) = channel();
        for _ in 0..3 {
            let (queue, tx, wake) = (queue.clone(), tx.clone(), wake.clone());
            std::thread::spawn(move || worker(queue, tx, wake));
        }
        Images { queue, results, ready: Vec::new(), slots: HashMap::new(), bytes: 0, frame: 0, budget: 40 << 20 }
    }

    /// Relève les images terminées, pour savoir quoi repeindre.
    pub fn collect(&mut self) -> &[(Key, Vec<Pixels>)] {
        self.ready.extend(self.results.try_iter());
        &self.ready
    }

    /// Transforme les pixels arrivés en images affichables. `true` s'il en reste pour la prochaine fois.
    pub fn poll(&mut self, g: &Gfx, time: f64) -> bool {
        self.frame += 1;
        self.collect();
        // Quelques-unes par image affichée, pour rester fluide.
        let some = self.ready.len().min(24);
        for (key, pixels) in self.ready.drain(..some).collect::<Vec<_>>() {
            let images: Vec<Image> = pixels.iter().filter_map(|p| g.image(p)).collect();
            let slot = if images.is_empty() {
                Slot::Missing
            } else {
                self.bytes += images.iter().map(Image::bytes).sum::<usize>();
                Slot::Ready { images, used: self.frame, born: time }
            };
            if let Some(Slot::Ready { images, .. }) = self.slots.insert(key, slot) {
                self.bytes -= images.iter().map(Image::bytes).sum::<usize>();
            }
        }
        if self.bytes > self.budget {
            self.trim(self.budget * 2 / 3);
        }
        !self.ready.is_empty()
    }

    /// Libère les images les moins récemment vues jusqu'à `goal` octets.
    pub fn trim(&mut self, goal: usize) {
        let mut old: Vec<(u64, Key)> = self
            .slots
            .iter()
            .filter_map(|(k, s)| match s {
                Slot::Ready { used, .. } if *used + 2 < self.frame => Some((*used, k.clone())),
                _ => None,
            })
            .collect();
        old.sort_unstable_by_key(|(used, _)| *used);
        for (_, key) in old {
            if self.bytes <= goal {
                break;
            }
            if let Some(Slot::Ready { images, .. }) = self.slots.remove(&key) {
                self.bytes -= images.iter().map(Image::bytes).sum::<usize>();
            }
        }
    }

    /// Images prêtes et leur opacité (elles apparaissent en fondu), sinon les demande.
    pub fn get(&mut self, key: Key, sample: &Path, time: f64) -> Option<(&[Image], f32)> {
        let frame = self.frame;
        if !self.slots.contains_key(&key) {
            self.slots.insert(key.clone(), Slot::Pending);
            let (lock, ready) = &*self.queue;
            let mut pending = lock.lock().unwrap_or_else(|e| e.into_inner());
            pending.push((key, sample.to_path_buf()));
            // Après un grand défilement, les demandes les plus anciennes sont abandonnées.
            if pending.len() > MAX_PENDING {
                let (dropped, _) = pending.remove(0);
                self.slots.remove(&dropped);
            }
            ready.notify_one();
            return None;
        }
        match self.slots.get_mut(&key) {
            Some(Slot::Ready { images, used, born }) => {
                *used = frame;
                Some((images, (((time - *born) / 0.16) as f32).clamp(0.0, 1.0)))
            }
            _ => None,
        }
    }

    /// Redonne une chance aux fichiers sans vignette.
    pub fn reset_missing(&mut self) {
        self.slots.retain(|_, s| !matches!(s, Slot::Missing));
    }

    pub fn is_missing(&self, key: &Key) -> bool {
        matches!(self.slots.get(key), Some(Slot::Missing))
    }

    /// La surface de dessin a changé : tout est à refaire.
    pub fn reset(&mut self) {
        self.slots.retain(|_, s| matches!(s, Slot::Pending));
        self.bytes = 0;
    }

    /// Oublie les demandes en attente d'un dossier qu'on vient de quitter.
    pub fn cancel_pending(&mut self) {
        let mut pending = self.queue.0.lock().unwrap_or_else(|e| e.into_inner());
        for (key, _) in pending.drain(..) {
            self.slots.remove(&key);
        }
    }

    pub fn busy(&self) -> bool {
        self.slots.values().any(|s| matches!(s, Slot::Pending))
    }
}

/// Un fichier mérite-t-il une vignette (et pas seulement une icône) ?
pub fn has_thumbnail(kind: Kind, ext: u64) -> bool {
    kind.is_visual() || ext == kind::pack("pdf")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_and_scales() {
        start_com();
        let logo = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/logo.png");
        let d = decode(&logo, (64, 64)).unwrap();
        assert_eq!((d.pixels.w, d.pixels.h, d.full.0), (64, 64, 128));
        assert_eq!(dimensions(&logo), Some((128, 128)));
        assert!(decode(Path::new("C:\\absent.png"), (10, 10)).is_none());
        // Icône fournie par Windows, à la taille demandée.
        let icon = from_shell(Path::new("C:\\Windows\\notepad.exe"), 48, SIIGBF_ICONONLY).unwrap();
        assert!(icon.w == 48 && icon.data.iter().any(|&b| b != 0));
    }
}
