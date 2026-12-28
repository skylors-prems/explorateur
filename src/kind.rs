//! Familles de fichiers : couleur, nom lisible et façon de les prévisualiser.

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[repr(u8)]
pub enum Kind {
    Folder,
    Image,
    Video,
    Audio,
    Document,
    Code,
    Archive,
    App,
    #[default]
    Other,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Folder,
        Kind::Image,
        Kind::Video,
        Kind::Audio,
        Kind::Document,
        Kind::Code,
        Kind::Archive,
        Kind::App,
        Kind::Other,
    ];

    pub fn plural(self) -> &'static str {
        match self {
            Kind::Folder => "Dossiers",
            Kind::Image => "Images",
            Kind::Video => "Vidéos",
            Kind::Audio => "Musique",
            Kind::Document => "Documents",
            Kind::Code => "Code",
            Kind::Archive => "Archives",
            Kind::App => "Programmes",
            Kind::Other => "Autres",
        }
    }

    /// Couleur de la famille (carte d'espace, pastilles).
    pub fn color(self) -> u32 {
        match self {
            Kind::Folder => 0xF3B544,
            Kind::Image => 0x3FC58B,
            Kind::Video => 0xA974FF,
            Kind::Audio => 0xFF6FA8,
            Kind::Document => 0x4C9BFF,
            Kind::Code => 0x2FC6D0,
            Kind::Archive => 0xE0884A,
            Kind::App => 0xF25F5C,
            Kind::Other => 0x7C8494,
        }
    }

    /// A une vraie vignette à montrer.
    pub fn is_visual(self) -> bool {
        matches!(self, Kind::Image | Kind::Video)
    }
}

/// Extension en minuscules, tenue dans un entier (0 si absente, trop longue ou exotique).
pub fn extension(name: &[u16]) -> u64 {
    let Some(dot) = name.iter().rposition(|&c| c == b'.' as u16) else { return 0 };
    let ext = &name[dot + 1..];
    if dot == 0 && ext.len() > 8 || ext.is_empty() || ext.len() > 8 {
        return 0;
    }
    let mut packed = 0u64;
    for &c in ext {
        if !(33..127).contains(&c) {
            return 0;
        }
        packed = packed << 8 | (c as u8).to_ascii_lowercase() as u64;
    }
    packed
}

pub const fn pack(ext: &str) -> u64 {
    let b = ext.as_bytes();
    let (mut packed, mut i) = (0u64, 0);
    while i < b.len() {
        packed = packed << 8 | b[i] as u64;
        i += 1;
    }
    packed
}

pub fn unpack(ext: u64) -> String {
    ext.to_be_bytes().iter().filter(|&&b| b != 0).map(|&b| b as char).collect()
}

macro_rules! table {
    ($ext:expr; $($kind:ident: $($e:literal)+;)+) => {{
        const fn p(s: &str) -> u64 { pack(s) }
        $( const $kind: &[u64] = &[$(p($e)),+]; )+
        $( if $kind.contains(&$ext) { return Kind::$kind; } )+
        Kind::Other
    }};
}

#[allow(non_upper_case_globals)]
pub fn of_extension(ext: u64) -> Kind {
    if ext == 0 {
        return Kind::Other;
    }
    table! { ext;
        Image: "png" "jpg" "jpeg" "gif" "webp" "bmp" "svg" "ico" "tif" "tiff" "heic" "heif" "avif" "jfif" "psd" "raw" "cr2" "nef" "arw" "dng" "tga" "dds" "exr" "hdr";
        Video: "mp4" "mkv" "mov" "avi" "webm" "m4v" "wmv" "flv" "mpg" "mpeg" "3gp" "m2ts" "ogv";
        Audio: "mp3" "wav" "flac" "ogg" "m4a" "aac" "wma" "opus" "mid" "midi" "aiff" "aif";
        Document: "pdf" "txt" "md" "doc" "docx" "xls" "xlsx" "ppt" "pptx" "odt" "ods" "odp" "rtf" "csv" "epub" "tex" "log" "one" "url" "srt" "vtt" "ass";
        Code: "rs" "py" "js" "ts" "tsx" "jsx" "mjs" "cjs" "html" "htm" "css" "scss" "json" "jsonl" "xml" "yaml" "yml" "toml" "ini" "cfg" "conf" "c" "h" "cpp" "hpp" "cc" "cs" "java" "kt" "swift" "go" "rb" "php" "lua" "sh" "ps1" "psm1" "bat" "cmd" "sql" "vue" "svelte" "gd" "tscn" "tres" "glsl" "hlsl" "wgsl" "frag" "vert" "usf" "ush" "gradle" "lock" "env" "vbs" "reg" "ino" "r" "dart" "zig" "asm" "diff" "patch";
        Archive: "zip" "rar" "7z" "gz" "tar" "bz2" "xz" "zst" "cab" "iso" "img" "jar" "pak" "vhd" "vhdx" "utoc" "ucas" "mcpack" "mrpack" "apk" "ipa";
        App: "exe" "msi" "lnk" "appx" "msix" "scr" "com" "dll" "sys" "appref-ms";
    }
}

/// Nom lisible du type, ou `None` s'il faut demander à Windows.
pub fn label(ext: u64) -> Option<&'static str> {
    macro_rules! names {
        ($($e:literal => $n:literal),+ $(,)?) => {{ $( if ext == const { pack($e) } { return Some($n); } )+ None }};
    }
    names! {
        "png" => "Image PNG", "jpg" => "Image JPEG", "jpeg" => "Image JPEG", "gif" => "Image GIF",
        "webp" => "Image WebP", "bmp" => "Image BMP", "svg" => "Image vectorielle", "ico" => "Icône",
        "heic" => "Photo HEIC", "psd" => "Photoshop", "mp4" => "Vidéo MP4", "mkv" => "Vidéo MKV",
        "mov" => "Vidéo QuickTime", "avi" => "Vidéo AVI", "webm" => "Vidéo WebM", "mp3" => "Audio MP3",
        "wav" => "Audio WAV", "flac" => "Audio FLAC", "ogg" => "Audio OGG", "m4a" => "Audio M4A",
        "pdf" => "PDF", "txt" => "Texte", "md" => "Markdown", "log" => "Journal", "csv" => "Tableau CSV",
        "docx" => "Document Word", "doc" => "Document Word", "xlsx" => "Classeur Excel", "xls" => "Classeur Excel",
        "pptx" => "PowerPoint", "ppt" => "PowerPoint", "url" => "Lien internet", "rs" => "Code Rust",
        "py" => "Code Python", "js" => "JavaScript", "mjs" => "JavaScript", "ts" => "TypeScript",
        "tsx" => "TypeScript", "html" => "Page web", "htm" => "Page web", "css" => "Style CSS",
        "json" => "Données JSON", "jsonl" => "Données JSON", "xml" => "Données XML", "toml" => "Réglages TOML",
        "yaml" => "Réglages YAML", "yml" => "Réglages YAML", "ini" => "Réglages", "cfg" => "Réglages",
        "c" => "Code C", "h" => "En-tête C", "cpp" => "Code C++", "hpp" => "En-tête C++", "cs" => "Code C#",
        "java" => "Code Java", "sh" => "Script shell", "ps1" => "Script PowerShell", "bat" => "Script Windows",
        "cmd" => "Script Windows", "gd" => "Script Godot", "tscn" => "Scène Godot", "zip" => "Archive ZIP",
        "rar" => "Archive RAR", "7z" => "Archive 7z", "gz" => "Archive GZ", "tar" => "Archive TAR",
        "iso" => "Image disque", "jar" => "Archive Java", "pak" => "Paquet de jeu", "exe" => "Programme",
        "msi" => "Installateur", "lnk" => "Raccourci", "dll" => "Bibliothèque", "sys" => "Pilote",
        "ttf" => "Police", "otf" => "Police", "blend" => "Scène Blender", "fbx" => "Modèle 3D",
        "obj" => "Modèle 3D", "glb" => "Modèle 3D", "gltf" => "Modèle 3D", "uasset" => "Élément Unreal",
        "umap" => "Niveau Unreal", "uproject" => "Projet Unreal",
    }
}

/// Fichiers dont le contenu se lit comme du texte.
pub fn is_text(ext: u64) -> bool {
    let doc = ["txt", "md", "csv", "tex", "log", "url", "srt", "vtt", "ass"].iter().any(|e| pack(e) == ext);
    doc || of_extension(ext) == Kind::Code || ext == pack("svg") || ext == pack("uproject")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions() {
        let ext = |s: &str| extension(&s.encode_utf16().collect::<Vec<_>>());
        assert_eq!(unpack(ext("Photo.JPG")), "jpg");
        assert_eq!(ext("sans"), 0);
        assert_eq!(ext("fin."), 0);
        assert_eq!(of_extension(ext("a.b.Mp4")), Kind::Video);
        assert_eq!(of_extension(ext("x.été")), Kind::Other);
        assert_eq!(label(ext("a.PNG")), Some("Image PNG"));
        assert!(is_text(ext("main.rs")) && !is_text(ext("a.exe")));
    }
}
