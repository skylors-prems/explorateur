//! Échanges avec Windows : presse-papiers, glisser-déposer, ouverture, menus.

use crate::disk;
use crate::images::start_com;
use crate::ops::{shell_item, shell_name};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, DVASPECT_CONTENT, FORMATETC, IDataObject, IPersistFile, STGM_READ,
    STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_BITMAP, CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
    OleInitialize, ReleaseStgMedium,
};
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::PropertiesSystem::{GPS_DEFAULT, IPropertyStore, PDFF_DEFAULT, PSFormatForDisplayAlloc};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, HSTRING, Interface, PCSTR, PCWSTR, Result, w};

// ---------------------------------------------------------------- presse-papiers

struct Clip;

impl Clip {
    fn open(owner: HWND) -> Option<Clip> {
        // Un autre programme peut le tenir quelques millisecondes.
        for _ in 0..20 {
            if unsafe { OpenClipboard((!owner.is_invalid()).then_some(owner)).is_ok() } {
                return Some(Clip);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }

    fn put(&self, format: u32, data: &[u8]) -> bool {
        unsafe {
            let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)) else { return false };
            let to = GlobalLock(mem);
            if to.is_null() {
                let _ = GlobalFree(Some(mem));
                return false;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), to.cast(), data.len());
            let _ = GlobalUnlock(mem);
            // En cas de succès, la mémoire appartient à Windows.
            let ok = SetClipboardData(format, Some(HANDLE(mem.0))).is_ok();
            if !ok {
                let _ = GlobalFree(Some(mem));
            }
            ok
        }
    }

    fn get(&self, format: u32) -> Option<Vec<u8>> {
        unsafe { GetClipboardData(format).ok().and_then(|h| read_global(HGLOBAL(h.0))) }
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

unsafe fn read_global(mem: HGLOBAL) -> Option<Vec<u8>> {
    unsafe {
        let from = GlobalLock(mem);
        if from.is_null() {
            return None;
        }
        let data = std::slice::from_raw_parts(from.cast::<u8>(), GlobalSize(mem)).to_vec();
        let _ = GlobalUnlock(mem);
        Some(data)
    }
}

/// Liste de fichiers au format `CF_HDROP`.
fn drop_files(paths: &[PathBuf]) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend(20u32.to_le_bytes()); // début des noms
    data.extend([0u8; 12]); // point et zone, inutilisés
    data.extend(1u32.to_le_bytes()); // noms en UTF-16
    for p in paths {
        data.extend(shell_name(p).iter().flat_map(|c| c.to_le_bytes()));
    }
    data.extend([0, 0]);
    data
}

fn parse_drop_files(data: &[u8]) -> Vec<PathBuf> {
    if data.len() < 20 {
        return Vec::new();
    }
    let int = |at: usize| data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    let names = data.get(int(0) as usize..).unwrap_or(&[]);
    let wide: Vec<u16> = if int(16) != 0 {
        names.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
    } else {
        String::from_utf8_lossy(names).encode_utf16().collect()
    };
    wide.split(|&c| c == 0).take_while(|n| !n.is_empty()).map(disk::from_wide).collect()
}

fn effect_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
}

/// Place des fichiers dans le presse-papiers, comme l'Explorateur Windows.
pub fn copy_files(owner: HWND, paths: &[PathBuf], cut: bool) -> bool {
    let Some(clip) = Clip::open(owner) else { return false };
    let effect = if cut { DROPEFFECT_MOVE } else { DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0) };
    let emptied = unsafe { EmptyClipboard().is_ok() };
    emptied
        && clip.put(CF_HDROP.0 as u32, &drop_files(paths))
        && clip.put(effect_format(), &effect.0.to_le_bytes())
}

pub fn copy_text(owner: HWND, text: &str) -> bool {
    let Some(clip) = Clip::open(owner) else { return false };
    let data: Vec<u8> = text.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect();
    unsafe { EmptyClipboard().is_ok() && clip.put(CF_UNICODETEXT.0 as u32, &data) }
}

pub fn paste_text(owner: HWND) -> Option<String> {
    let data = Clip::open(owner)?.get(CF_UNICODETEXT.0 as u32)?;
    let wide: Vec<u16> =
        data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&c| c != 0).collect();
    Some(String::from_utf16_lossy(&wide))
}

pub enum Pasted {
    Files(Vec<PathBuf>, bool),
    /// Image au format PNG.
    Png(Vec<u8>),
    Text(String),
    Nothing,
}

pub fn paste(owner: HWND) -> Pasted {
    {
        let Some(clip) = Clip::open(owner) else { return Pasted::Nothing };
        if let Some(data) = clip.get(CF_HDROP.0 as u32) {
            let effect = clip.get(effect_format()).and_then(|d| Some(u32::from_le_bytes(d.get(..4)?.try_into().ok()?)));
            let cut = effect.is_some_and(|e| e & DROPEFFECT_MOVE.0 != 0 && e & DROPEFFECT_COPY.0 == 0);
            let files = parse_drop_files(&data);
            if !files.is_empty() {
                return Pasted::Files(files, cut);
            }
        }
        if let Some(png) = clip.get(unsafe { RegisterClipboardFormatW(w!("PNG")) }) {
            return Pasted::Png(png);
        }
        if unsafe { IsClipboardFormatAvailable(CF_BITMAP.0 as u32).is_ok() }
            && let Ok(h) = unsafe { GetClipboardData(CF_BITMAP.0 as u32) }
            && let Some(png) = crate::images::bitmap_to_png(windows::Win32::Graphics::Gdi::HBITMAP(h.0))
        {
            return Pasted::Png(png);
        }
    }
    paste_text(owner).filter(|t| !t.trim().is_empty()).map_or(Pasted::Nothing, Pasted::Text)
}

pub fn can_paste() -> bool {
    unsafe {
        [CF_HDROP, CF_BITMAP, CF_UNICODETEXT].iter().any(|f| IsClipboardFormatAvailable(f.0 as u32).is_ok())
    }
}

/// Après un « couper-coller », les fichiers ne sont plus à leur ancienne place.
pub fn clear_clipboard(owner: HWND) {
    if let Some(_clip) = Clip::open(owner) {
        unsafe {
            let _ = EmptyClipboard();
        }
    }
}

// ---------------------------------------------------------------- glisser-déposer

/// Objet Windows décrivant des fichiers, accepté par tous les logiciels.
pub fn data_object(paths: &[PathBuf]) -> Result<IDataObject> {
    unsafe {
        let mut ids: Vec<*const ITEMIDLIST> = Vec::new();
        for p in paths {
            let name = shell_name(p);
            let mut id = std::ptr::null_mut();
            if SHParseDisplayName(PCWSTR(name.as_ptr()), None, &mut id, 0, None).is_ok() {
                ids.push(id);
            }
        }
        let array = SHCreateShellItemArrayFromIDLists(&ids);
        ids.iter().for_each(|&id| ILFree(Some(id)));
        array?.BindToHandler(None, &BHID_DataObject)
    }
}

/// Glisse des fichiers vers n'importe quelle fenêtre. Revient quand le bouton est relâché.
pub fn drag_out(owner: HWND, paths: &[PathBuf]) {
    unsafe {
        if let Ok(data) = data_object(paths) {
            let allowed = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);
            let _ = SHDoDragDrop(Some(owner), &data, None, allowed);
        }
    }
}

fn in_memory(format: u16) -> FORMATETC {
    FORMATETC { cfFormat: format, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

/// Fichiers portés par un objet en cours de glissement.
pub fn dragged_files(data: &IDataObject) -> Vec<PathBuf> {
    unsafe {
        let Ok(mut medium) = data.GetData(&in_memory(CF_HDROP.0)) else { return Vec::new() };
        let files = read_global(medium.u.hGlobal).map(|d| parse_drop_files(&d)).unwrap_or_default();
        ReleaseStgMedium(&mut medium);
        files
    }
}

/// Porte-t-il un contenu dont Windows sait faire un fichier (image d'une page, pièce jointe, lien) ?
pub fn carries_content(data: &IDataObject) -> bool {
    [w!("FileGroupDescriptorW"), w!("UniformResourceLocatorW")].iter().any(|name| unsafe {
        let mut format = in_memory(RegisterClipboardFormatW(*name) as u16);
        data.QueryGetData(&format).is_ok() || {
            format.tymed = u32::MAX;
            data.QueryGetData(&format).is_ok()
        }
    })
}

/// Phrase affichée par Windows sous le curseur : « Copier vers Photos ».
pub fn describe_drop(data: &IDataObject, effect: DROPEFFECT, text: &str, name: &str) {
    let mut d = DROPDESCRIPTION {
        r#type: match effect {
            DROPEFFECT_COPY => DROPIMAGE_COPY,
            DROPEFFECT_MOVE => DROPIMAGE_MOVE,
            DROPEFFECT_LINK => DROPIMAGE_LINK,
            _ => DROPIMAGE_INVALID,
        },
        ..Default::default()
    };
    let wide = |s: &str| {
        let mut buffer = [0u16; 260];
        buffer.iter_mut().zip(s.encode_utf16().take(259)).for_each(|(b, c)| *b = c);
        buffer
    };
    (d.szMessage, d.szInsert) = (wide(text), wide(name));
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, size_of::<DROPDESCRIPTION>()) else { return };
        let to = GlobalLock(mem).cast::<DROPDESCRIPTION>();
        if !to.is_null() {
            to.write_unaligned(d);
            let _ = GlobalUnlock(mem);
            let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: mem }, pUnkForRelease: Default::default() };
            if data.SetData(&in_memory(RegisterClipboardFormatW(w!("DropDescription")) as u16), &medium, true).is_ok() {
                return;
            }
        }
        let _ = GlobalFree(Some(mem));
    }
}

/// Dépôt pris en charge par Windows, pour ce qui n'est pas un vrai fichier
/// (pièce jointe, image d'un navigateur, contenu d'une archive).
pub fn folder_drop_target(dir: &Path, owner: HWND) -> Option<windows::Win32::System::Ole::IDropTarget> {
    unsafe {
        let folder: IShellFolder = shell_item(dir).ok()?.BindToHandler(None, &BHID_SFObject).ok()?;
        folder.CreateViewObject(owner).ok()
    }
}

// ---------------------------------------------------------------- ouvrir

fn in_background(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        start_com();
        f();
    });
}

/// Ouvre avec le programme par défaut. L'échec est rapporté à `failed`.
pub fn open(path: &Path, verb: Option<&'static str>, failed: impl FnOnce(String) + Send + 'static) {
    let (file, dir) = (shell_name(path), shell_name(path.parent().unwrap_or(path)));
    in_background(move || unsafe {
        let verb: Option<Vec<u16>> = verb.map(|v| v.encode_utf16().chain([0]).collect());
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: verb.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            lpFile: PCWSTR(file.as_ptr()),
            lpDirectory: PCWSTR(dir.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if let Err(e) = ShellExecuteExW(&mut info) {
            match disk::win32(&e) {
                1223 => {} // l'utilisateur a refusé
                // Aucun programme associé : laisser choisir.
                1155 => choose_program(&file),
                _ => failed(e.message()),
            }
        }
    });
}

/// Lance un programme de Windows et attend qu'il se ferme.
pub fn run_and_wait(exe: &Path, args: &str) -> std::io::Result<()> {
    let (file, args) = (HSTRING::from(exe), HSTRING::from(args));
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info).map_err(|e| std::io::Error::from_raw_os_error(disk::win32(&e) as i32))?;
        if !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let _ = CloseHandle(info.hProcess);
        }
    }
    Ok(())
}

fn choose_program(file: &[u16]) {
    let info = OPENASINFO {
        pcszFile: PCWSTR(file.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
    };
    unsafe {
        let _ = SHOpenWithDialog(None, &info);
    }
}

pub fn open_with_dialog(path: &Path) {
    let file = shell_name(path);
    in_background(move || choose_program(&file));
}

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub name: String,
    id: String,
    pub exe: Option<PathBuf>,
}

fn handlers(ext: u64) -> Vec<(IAssocHandler, Program)> {
    let ext: Vec<u16> = format!(".{}", crate::kind::unpack(ext)).encode_utf16().chain([0]).collect();
    let mut found: Vec<(IAssocHandler, Program)> = Vec::new();
    unsafe {
        let Ok(list) = SHAssocEnumHandlers(PCWSTR(ext.as_ptr()), ASSOC_FILTER_RECOMMENDED) else { return found };
        loop {
            let mut one = [None];
            let mut read = 0;
            if list.Next(&mut one, Some(&mut read)).is_err() || read == 0 || found.len() >= 12 {
                break;
            }
            let Some(h) = one[0].take() else { break };
            let text = |p: Result<windows::core::PWSTR>| {
                let p = p.ok()?;
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0.cast()));
                s
            };
            let (Some(name), Some(id)) = (text(h.GetUIName()), text(h.GetName())) else { continue };
            let exe = Some(PathBuf::from(&id)).filter(|p| p.is_absolute() && p.is_file());
            if found.iter().all(|(_, p)| p.name != name) {
                found.push((h, Program { name, id, exe }));
            }
        }
    }
    found
}

/// Programmes proposés par Windows pour cette extension.
pub fn programs(ext: u64) -> Vec<Program> {
    handlers(ext).into_iter().map(|h| h.1).collect()
}

pub fn open_with(paths: Vec<PathBuf>, ext: u64, program: Program) {
    in_background(move || unsafe {
        if let (Some((h, _)), Ok(data)) = (handlers(ext).into_iter().find(|h| h.1.id == program.id), data_object(&paths)) {
            let _ = h.Invoke(&data);
        }
    });
}

/// Cible d'un raccourci `.lnk`, sans chercher à la réparer.
pub fn link_target(link: &Path) -> Option<PathBuf> {
    unsafe {
        let shortcut: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let name = shell_name(link);
        shortcut.cast::<IPersistFile>().ok()?.Load(PCWSTR(name.as_ptr()), STGM_READ).ok()?;
        let mut path = [0u16; 1024];
        shortcut.GetPath(&mut path, std::ptr::null_mut(), 0).ok()?;
        let len = path.iter().position(|&c| c == 0)?;
        (len > 0).then(|| disk::from_wide(&path[..len]))
    }
}

const fn key(id: u128, pid: u32) -> PROPERTYKEY {
    PROPERTYKEY { fmtid: GUID::from_u128(id), pid }
}

const DETAILS: [(&str, PROPERTYKEY); 13] = [
    ("Titre", key(0xF29F85E0_4FF9_1068_AB91_08002B27B3D9, 2)),
    ("Artiste", key(0x56A3372E_CE9C_11D2_9F0E_006097C686F6, 2)),
    ("Album", key(0x56A3372E_CE9C_11D2_9F0E_006097C686F6, 4)),
    ("Durée", key(0x64440490_4C8B_11D1_8B70_080036B11A03, 3)),
    ("Largeur", key(0x64440491_4C8B_11D1_8B70_080036B11A03, 3)),
    ("Hauteur", key(0x64440491_4C8B_11D1_8B70_080036B11A03, 4)),
    ("Images/s", key(0x64440491_4C8B_11D1_8B70_080036B11A03, 6)),
    ("Débit audio", key(0x64440490_4C8B_11D1_8B70_080036B11A03, 4)),
    ("Appareil", key(0x14B81DA1_0135_4D31_96D9_6CBFC9671A99, 272)),
    ("Prise le", key(0x14B81DA1_0135_4D31_96D9_6CBFC9671A99, 36867)),
    ("Programme", key(0x0CEF7D53_FA64_11D1_A203_0000F81FEDEE, 3)),
    ("Version", key(0x0CEF7D53_FA64_11D1_A203_0000F81FEDEE, 4)),
    ("Éditeur", key(0xD5CDD502_2E9C_101B_9397_08002B2CF9AE, 15)),
];

/// Informations propres au type de fichier, telles que Windows les affiche.
pub fn details(path: &Path) -> Vec<(&'static str, String)> {
    let mut found = Vec::new();
    unsafe {
        let Ok(item) = shell_item(path).and_then(|i| i.cast::<IShellItem2>()) else { return found };
        let Ok(store) = item.GetPropertyStore::<IPropertyStore>(GPS_DEFAULT) else { return found };
        for (label, key) in &DETAILS {
            let Ok(value) = store.GetValue(key) else { continue };
            if value.is_empty() {
                continue;
            }
            if let Ok(text) = PSFormatForDisplayAlloc(key, &value, PDFF_DEFAULT) {
                let shown = text.to_string().unwrap_or_default();
                CoTaskMemFree(Some(text.0.cast()));
                // Windows ajoute des marques d'orientation invisibles.
                let shown: String = shown.chars().filter(|c| !matches!(c, '\u{200e}' | '\u{200f}')).collect();
                if !shown.trim().is_empty() {
                    found.push((*label, shown));
                }
            }
        }
    }
    found
}

/// Fenêtre de propriétés de Windows.
pub fn properties(owner: HWND, paths: &[PathBuf]) {
    unsafe {
        if let [one] = paths {
            let name = shell_name(one);
            let _ = SHObjectProperties(Some(owner), SHOP_FILEPATH, PCWSTR(name.as_ptr()), None);
        } else if let Ok(data) = data_object(paths) {
            let _ = SHMultiFileProperties(&data, 0);
        }
    }
}

/// L'Explorateur d'origine, qui reste installé.
pub fn windows_explorer(target: &str) {
    if crate::window::quiet() {
        return crate::log(&format!("à l'Explorateur Windows : {target}"));
    }
    let _ = Command::new("explorer.exe").raw_arg(format!("\"{target}\"")).spawn();
}

const NO_WINDOW: u32 = 0x0800_0000;

pub enum Tool {
    Terminal,
    Claude,
    Code,
}

/// VS Code est-il installé ? Son lanceur est alors dans le `PATH`.
pub fn has_code() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("code.cmd").is_file())))
}

pub fn launch(tool: Tool, dir: &Path) -> std::io::Result<()> {
    // `wt -d "C:\"` : la barre finale annulerait le guillemet.
    let at = dir.to_string_lossy().trim_end_matches('\\').to_owned();
    let at = if at.ends_with(':') { format!("{at}\\.") } else { at };
    let mut c = match tool {
        Tool::Terminal => {
            let mut c = Command::new("wt.exe");
            c.raw_arg(format!("-d \"{at}\""));
            c
        }
        Tool::Claude => {
            let mut c = Command::new("wt.exe");
            c.raw_arg(format!("-d \"{at}\" cmd /k claude"));
            c
        }
        Tool::Code => {
            let mut c = Command::new("cmd.exe");
            c.raw_arg(format!("/c code \"{at}\"")).creation_flags(NO_WINDOW);
            c
        }
    };
    let done = c.spawn().map(drop);
    match (done, tool) {
        // Pas de Windows Terminal : la console classique fait l'affaire.
        (Err(_), Tool::Terminal) => Command::new("cmd.exe").current_dir(dir).spawn().map(drop),
        (Err(_), Tool::Claude) => Command::new("cmd.exe").raw_arg("/k claude").current_dir(dir).spawn().map(drop),
        (done, _) => done,
    }
}

// ---------------------------------------------------------------- menu complet de Windows

/// Demande le menu à un processus séparé : les extensions d'autres logiciels ne
/// peuvent ainsi ni ralentir, ni alourdir, ni faire planter l'explorateur.
pub fn native_menu(x: i32, y: i32, paths: &[PathBuf], background: bool) -> std::io::Result<()> {
    let list = std::env::temp_dir().join(format!("explorateur-menu-{}-{}.txt", std::process::id(), crate::format::now()));
    std::fs::write(&list, paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"))?;
    let child = Command::new(std::env::current_exe()?)
        .args(["--menu", &x.to_string(), &y.to_string(), if background { "fond" } else { "elements" }])
        .arg(&list)
        .spawn()?;
    unsafe {
        let _ = AllowSetForegroundWindow(child.id());
    }
    Ok(())
}

thread_local!(static SUBMENU: std::cell::RefCell<Option<IContextMenu2>> = const { std::cell::RefCell::new(None) });

unsafe extern "system" fn menu_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        // Les sous-menus « Envoyer vers », « Ouvrir avec » se remplissent à l'ouverture.
        if matches!(m, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
            let menu = SUBMENU.with_borrow(|s| s.clone());
            if let Some(menu) = menu {
                let mut out = LRESULT(0);
                let done = match menu.cast::<IContextMenu3>() {
                    Ok(m3) => m3.HandleMenuMsg2(m, wp, lp, Some(&mut out)).is_ok(),
                    Err(_) => menu.HandleMenuMsg(m, wp, lp).is_ok(),
                };
                if done {
                    return out;
                }
            }
        }
        DefWindowProcW(h, m, wp, lp)
    }
}

/// Partie exécutée dans le processus séparé.
pub fn run_menu(args: &[String]) -> Result<()> {
    let [x, y, mode, list] = args else { return Ok(()) };
    let (x, y) = (x.parse().unwrap_or(0), y.parse().unwrap_or(0));
    let text = std::fs::read_to_string(list).unwrap_or_default();
    let _ = std::fs::remove_file(list);
    let paths: Vec<PathBuf> = text.lines().map(PathBuf::from).collect();
    unsafe {
        OleInitialize(None)?;
        dark_menus();
        let class = w!("ExplorateurMenu");
        let module = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(menu_proc), hInstance: module.into(), lpszClassName: class, ..Default::default() });
        let owner = CreateWindowExW(WS_EX_TOOLWINDOW, class, None, WS_POPUP, x, y, 1, 1, None, None, Some(module.into()), None)?;
        let _ = ShowWindow(owner, SW_SHOW);
        let _ = SetForegroundWindow(owner);
        let menu: IContextMenu = if mode == "fond" {
            let folder: IShellFolder = shell_item(&paths[0])?.BindToHandler(None, &BHID_SFObject)?;
            folder.CreateViewObject(owner)?
        } else {
            let mut ids: Vec<*const ITEMIDLIST> = Vec::new();
            for p in &paths {
                let name = shell_name(p);
                let mut id = std::ptr::null_mut();
                if SHParseDisplayName(PCWSTR(name.as_ptr()), None, &mut id, 0, None).is_ok() {
                    ids.push(id);
                }
            }
            SHCreateShellItemArrayFromIDLists(&ids)?.BindToHandler(None, &BHID_SFUIObject)?
        };
        let popup = CreatePopupMenu()?;
        let mut flags = CMF_NORMAL;
        if windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x10) < 0 {
            flags |= CMF_EXTENDEDVERBS;
        }
        menu.QueryContextMenu(popup, 0, 1, 0x7fff, flags).ok()?;
        SUBMENU.set(menu.cast().ok());
        let chosen = TrackPopupMenuEx(popup, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, owner, None).0;
        SUBMENU.set(None);
        if chosen > 0 {
            let verb = (chosen - 1) as usize;
            let dir = shell_name(if mode == "fond" { &paths[0] } else { paths[0].parent().unwrap_or(&paths[0]) });
            let info = CMINVOKECOMMANDINFOEX {
                cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: SEE_MASK_UNICODE | CMIC_MASK_PTINVOKE,
                hwnd: owner,
                lpVerb: PCSTR(verb as *const u8),
                lpVerbW: PCWSTR(verb as *const u16),
                lpDirectoryW: PCWSTR(dir.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: POINT { x, y },
                ..Default::default()
            };
            let _ = menu.InvokeCommand((&raw const info).cast());
            linger(owner);
        }
        let _ = DestroyMenu(popup);
    }
    Ok(())
}

/// Reste en vie tant qu'une fenêtre ouverte par la commande (propriétés, compression…) existe.
unsafe fn linger(owner: HWND) {
    unsafe extern "system" fn count(h: HWND, l: LPARAM) -> windows::core::BOOL {
        unsafe {
            let (owner, found) = &mut *(l.0 as *mut (HWND, bool));
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if h != *owner && pid == std::process::id() && IsWindowVisible(h).as_bool() {
                *found = true;
            }
            true.into()
        }
    }
    unsafe {
        let _ = ShowWindow(owner, SW_HIDE);
        let mut quiet = std::time::Instant::now();
        while quiet.elapsed().as_secs() < 4 {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let mut state = (owner, false);
            let _ = EnumWindows(Some(count), LPARAM(&raw mut state as isize));
            if state.1 {
                quiet = std::time::Instant::now();
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
}

/// Menus sombres : fonctions de Windows accessibles seulement par leur numéro.
pub fn dark_menus() {
    unsafe {
        if let Ok(ux) = LoadLibraryW(w!("uxtheme.dll")) {
            if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
                let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                set_mode(1); // suit le thème de Windows
            }
            if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
                let flush: unsafe extern "system" fn() = std::mem::transmute(f);
                flush();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_lists_round_trip() {
        let paths: Vec<PathBuf> = vec!["C:\\a b\\é.txt".into(), "D:\\x".into()];
        assert_eq!(parse_drop_files(&drop_files(&paths)), paths);
        assert!(parse_drop_files(&[1, 2, 3]).is_empty());
    }

    #[test]
    fn data_object_carries_files() {
        start_com();
        let paths: Vec<PathBuf> = vec!["C:\\Windows\\notepad.exe".into(), "C:\\Windows\\win.ini".into()];
        let data = data_object(&paths).unwrap();
        let back = dragged_files(&data);
        assert_eq!(back.len(), 2);
        assert!(back[0].to_string_lossy().eq_ignore_ascii_case("c:\\windows\\notepad.exe"));
        assert!(!programs(crate::kind::pack("txt")).is_empty());
    }
}
