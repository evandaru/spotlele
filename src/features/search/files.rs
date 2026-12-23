//! File-category search via the system Spotlight index (`mdfind`).
//! One index round-trip per query; results are classified client-side
//! into Documents / Media / Pictures / Folders. `~/Library` internals
//! (app caches, extension assets, …) are never surfaced.

use std::collections::HashSet;
use std::env;
use std::path::PathBuf;
use std::process::Command;

use crate::core::config::SearchCats;
use crate::features::search::SearchResult;

const PER_CATEGORY_LIMIT: usize = 5;
const SCAN_CAP: usize = 2000;

fn sanitize(q: &str) -> String {
    q.chars()
        .filter(|c| *c != '\'' && *c != '"' && *c != '\\' && !c.is_control())
        .collect()
}

fn is_hidden(path: &std::path::Path) -> bool {
    path.components()
        .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
}

/// Directory names that only contain build intermediates / vendored junk.
const JUNK_DIRS: &[&str] = &[
    "build",
    "node_modules",
    "target",
    "DerivedData",
    "dist",
    "Pods",
    ".gradle",
    ".next",
    ".cache",
    "__pycache__",
];

/// Anything above the final component that lives in a junk directory is
/// build output, not a user file.
fn junk_segment(path: &std::path::Path) -> bool {
    let mut comps = path.components().peekable();
    while let Some(c) = comps.next() {
        if comps.peek().is_none() {
            break;
        }
        if JUNK_DIRS.contains(&c.as_os_str().to_string_lossy().as_ref()) {
            return true;
        }
    }
    false
}

const DOC_EXTS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pages", "numbers", "key", "odt",
    "ods", "odp", "rtf", "txt", "md", "csv", "epub", "mobi", "azw3", "zip", "rar", "7z",
    "tar", "gz", "dmg", "pkg", "iso",
];
const MEDIA_EXTS: &[&str] = &[
    "mp3", "wav", "flac", "aac", "ogg", "m4a", "mp4", "mov", "mkv", "avi", "webm",
];
const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "svg", "heic", "tiff", "tif", "bmp", "ico", "ai",
    "eps",
];

const CATEGORY_ORDER: &[&str] = &["documents", "media", "pictures", "folders"];

/// Map a path to its category (respecting toggles), or None to hide it
/// (developer artifacts, disabled categories, …).
fn classify(path: &std::path::Path, documents_dir: &std::path::Path, cats: &SearchCats) -> Option<&'static str> {
    if path.is_dir() {
        return cats.folders.then_some("folders");
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase());
    match ext.as_deref() {
        Some(e) if DOC_EXTS.contains(&e) && cats.documents => Some("documents"),
        Some(e) if MEDIA_EXTS.contains(&e) && cats.media => Some("media"),
        Some(e) if IMAGE_EXTS.contains(&e) && cats.pictures => Some("pictures"),
        Some(_) => None,
        None => {
            if path.starts_with(documents_dir) && cats.documents {
                Some("documents")
            } else {
                None
            }
        }
    }
}

pub(crate) fn search_files(query: &str, cats: &SearchCats) -> Vec<SearchResult> {
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let q = sanitize(query);
    if q.trim().len() < 2 {
        return Vec::new();
    }
    if !(cats.documents || cats.media || cats.pictures || cats.folders) {
        return Vec::new();
    }
    // ONE index round-trip for every file category; classify client-side.
    // (Spawning one mdfind per category queues behind the same Spotlight
    // daemon and adds up to seconds of latency.)
    let predicate = format!("kMDItemFSName == '*{q}*'cd");
    let Ok(output) = Command::new("/usr/bin/mdfind")
        .args(["-onlyin", &home.to_string_lossy(), &predicate])
        .output()
    else {
        return Vec::new();
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let documents_dir = home.join("Documents");
    let home_library = home.join("Library");

    let mut by_cat: Vec<(&'static str, Vec<SearchResult>)> = CATEGORY_ORDER
        .iter()
        .map(|c| (*c, Vec::new()))
        .collect();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut scanned = 0usize;
    for line in stdout.lines() {
        if scanned >= SCAN_CAP {
            break;
        }
        scanned += 1;
        let path = PathBuf::from(line.trim());
        if path.as_os_str().is_empty()
            || is_hidden(&path)
            || junk_segment(&path)
            || path.starts_with(&home_library)
        {
            continue;
        }
        let Some(cat) = classify(&path, &documents_dir, cats) else {
            continue;
        };
        if !path.exists() || !seen.insert(path.clone()) {
            continue;
        }
        if let Some(bucket) = by_cat.iter_mut().find(|(c, _)| *c == cat) {
            if bucket.1.len() < PER_CATEGORY_LIMIT {
                bucket.1.push(SearchResult::File { path, category: cat });
            }
        }
    }
    let mut out = Vec::new();
    for (_, mut v) in by_cat {
        out.append(&mut v);
    }
    out
}
