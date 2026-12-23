//! File search, instant path first:
//!
//! 1. A lazy in-memory filename index (built on a background thread
//!    only after the first real file query, RAM-only, hard caps on
//!    entries/visited/depth) is filtered synchronously during
//!    `apply_filter` — same keystroke, no thread, no debounce.
//! 2. `mdfind` remains as an asynchronous complement for files the
//!    index missed (not yet indexed, outside the indexed roots, …).
//!    It streams, is capped, and is killed when superseded.
//!
//! Category is decided once at index build time; SearchCats toggles
//! are applied at filter time via a bitmask. `~/Library` internals
//! (app caches, extension assets, …) are never surfaced.

#[cfg(debug_assertions)]
macro_rules! dbg_log {
    ($($arg:tt)*) => { eprintln!($($arg)*) };
}
#[cfg(not(debug_assertions))]
macro_rules! dbg_log {
    ($($arg:tt)*) => {{}};
}

pub mod index;
pub mod mdfind;
pub mod scoring;

use std::path::Path;

use crate::core::config::SearchCats;

pub(crate) use index::{ensure_index_async, instant_search};
// `search_files` is used by the worker in the parent module.
#[allow(unused_imports)]
pub(crate) use mdfind::search_files;
pub(crate) use mdfind::{kill_active_mdfind, needs_mdfind};

pub(crate) const PER_CATEGORY_LIMIT: usize = 5;
const INDEX_CAP: usize = 60_000;
const VISITED_CAP: usize = 150_000;
const FINAL_EXAMINE_CAP: usize = 30;
pub(crate) const MDFIND_RAW_CAP: usize = 200;

/// How long a completed index build attempt stays fresh. Refresh only
/// happens when the user searches again after this window (checked
/// lazily in `ensure_index_async`, never on a timer).
pub(crate) const INDEX_FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(15 * 60);

pub(crate) fn sanitize(q: &str) -> String {
    q.chars()
        .filter(|c| *c != '\'' && *c != '"' && *c != '\\' && !c.is_control())
        .collect()
}

/// Directory names that only contain build intermediates / vendored junk.
const JUNK_DIR_BYTES: &[&[u8]] = &[
    b"build",
    b"node_modules",
    b"target",
    b"DerivedData",
    b"dist",
    b"Pods",
    b".gradle",
    b".next",
    b".cache",
    b"__pycache__",
];

pub(crate) fn is_junk_name(bytes: &[u8]) -> bool {
    JUNK_DIR_BYTES.contains(&bytes)
}

/// Any component starting with '.' (hidden file or hidden directory).
/// Byte-based: no allocation per component.
pub(crate) fn is_hidden_path(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str().as_encoded_bytes().first() == Some(&b'.'))
}

/// Anything above the final component that lives in a junk directory is
/// build output, not a user file.
pub(crate) fn junk_segment(path: &Path) -> bool {
    let mut comps = path.components().peekable();
    while let Some(c) = comps.next() {
        if comps.peek().is_none() {
            break;
        }
        if is_junk_name(c.as_os_str().as_encoded_bytes()) {
            return true;
        }
    }
    false
}

// Common user-facing formats (researched list): office/text/data
// documents and ebooks, archives/installers, plus the plain-text
// data formats people search for by name. Programming-language
// source extensions are deliberately absent: in a dev tree they
// would flood the capped index and push real documents out.
pub(crate) const DOC_EXTS: &[&str] = &[
    "pdf", "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "pages",
    "numbers", "key", "odt", "ods", "odp", "rtf", "txt", "md", "log", "csv", "tsv", "json",
    "xml", "yaml", "yml", "toml", "ini", "sql", "epub", "mobi", "azw", "azw3", "chm", "djvu",
    "zip", "rar", "7z", "tar", "gz", "bz2", "xz", "tgz", "zst", "dmg", "pkg", "iso", "img",
    "torrent",
];
pub(crate) const MEDIA_EXTS: &[&str] = &[
    // audio
    "mp3", "wav", "flac", "aac", "ogg", "oga", "m4a", "wma", "aiff", "aif", "opus", "ac3",
    "dts", "amr", "mid", "midi",
    // video
    "mp4", "mov", "mkv", "avi", "webm", "mpeg", "mpg", "mpe", "m4v", "wmv", "flv", "3gp",
    "3g2", "ts", "mts", "m2ts", "vob", "ogv", "rm", "rmvb", "asf", "f4v", "qt",
];
pub(crate) const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "jfif", "png", "gif", "webp", "apng", "svg", "heic", "heif", "avif", "tiff",
    "tif", "bmp", "ico", "ai", "eps", "psd", "tga", "hdr", "exr", "raw", "cr2", "cr3", "nef",
    "arw", "dng", "orf", "rw2",
];

/// Directory extensions that are bundles/packages: never entered,
/// never listed as folders (contents are app-internal files).
const BUNDLE_EXTS: &[&str] = &[
    "app", "photoslibrary", "musiclibrary", "imovielibrary", "fcpbundle", "logicx", "xcodeproj",
    "xcworkspace", "xcassets", "framework", "bundle", "plugin", "appex", "xpc", "kext", "prefpane",
    "component", "vst", "au", "sparsebundle", "vmwarevm", "pvm",
];

/// Search categories for files/folders, as a small enum instead of a
/// string per entry. Display order is declaration order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum FileCat {
    Documents = 0,
    Media = 1,
    Pictures = 2,
    Folders = 3,
}

impl FileCat {
    pub(crate) const ALL: [FileCat; 4] = [
        FileCat::Documents,
        FileCat::Media,
        FileCat::Pictures,
        FileCat::Folders,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            FileCat::Documents => "documents",
            FileCat::Media => "media",
            FileCat::Pictures => "pictures",
            FileCat::Folders => "folders",
        }
    }

    pub(crate) fn bit(self) -> u8 {
        1 << (self as u8)
    }

    fn from_ext(ext: &str) -> Option<FileCat> {
        if DOC_EXTS.contains(&ext) {
            Some(FileCat::Documents)
        } else if MEDIA_EXTS.contains(&ext) {
            Some(FileCat::Media)
        } else if IMAGE_EXTS.contains(&ext) {
            Some(FileCat::Pictures)
        } else {
            None
        }
    }
}

/// Bitmask of enabled file categories from the user's toggles.
/// Computed once per query and checked per entry with one AND.
pub(crate) fn cats_mask(cats: &SearchCats) -> u8 {
    let mut mask = 0u8;
    if cats.documents {
        mask |= FileCat::Documents.bit();
    }
    if cats.media {
        mask |= FileCat::Media.bit();
    }
    if cats.pictures {
        mask |= FileCat::Pictures.bit();
    }
    if cats.folders {
        mask |= FileCat::Folders.bit();
    }
    mask
}

/// Whether a directory name is a bundle/package that must never be
/// entered (case-insensitive extension match). Accepts the raw name
/// bytes from DirEntry to avoid allocation in the common case.
pub(crate) fn is_bundle_name(name_bytes: &[u8]) -> bool {
    let Some(dot) = name_bytes.iter().rposition(|b| *b == b'.') else {
        return false;
    };
    if dot == 0 || dot + 1 >= name_bytes.len() {
        return false;
    }
    let ext = &name_bytes[dot + 1..];
    BUNDLE_EXTS
        .iter()
        .any(|b| b.as_bytes().eq_ignore_ascii_case(ext))
}

/// Map a path to its category given whether it is a directory, or None
/// to hide it (developer artifacts, bundles, …). Toggle state is NOT
/// consulted here; callers check the cats bitmask.
pub(crate) fn category_for(path: &Path, is_dir: bool, in_documents: bool) -> Option<FileCat> {
    if is_dir {
        let name = path.file_name()?.as_encoded_bytes();
        if is_bundle_name(name) {
            return None;
        }
        return Some(FileCat::Folders);
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase());
    match ext.as_deref() {
        Some(e) => FileCat::from_ext(e),
        None => {
            if in_documents {
                Some(FileCat::Documents)
            } else {
                None
            }
        }
    }
}
