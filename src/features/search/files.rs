//! File search, instant path first:
//!
//! 1. An in-memory filename index (built once on a background thread,
//!    refreshed when stale) is filtered synchronously during
//!    `apply_filter` — same keystroke, no thread, no debounce.
//! 2. `mdfind` remains as an asynchronous complement for files the
//!    index missed (not yet indexed, outside the indexed roots, …).
//!    It streams, is capped, and is killed when superseded.
//!
//! Category is decided once at index build time; SearchCats toggles
//! are applied at filter time. `~/Library` internals (app caches,
//! extension assets, …) are never surfaced.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::core::config::SearchCats;
use crate::features::search::{SearchResult, SEARCH_GEN};

#[cfg(debug_assertions)]
macro_rules! dbg_log {
    ($($arg:tt)*) => { eprintln!($($arg)*) };
}
#[cfg(not(debug_assertions))]
macro_rules! dbg_log {
    ($($arg:tt)*) => {{}};
}

pub(crate) const PER_CATEGORY_LIMIT: usize = 5;
const INDEX_CAP: usize = 100_000;
const MDFIND_RAW_CAP: usize = 300;
const FINAL_EXAMINE_CAP: usize = 30;
const INDEX_FRESH_FOR: Duration = Duration::from_secs(30);

fn sanitize(q: &str) -> String {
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

fn is_junk_name(bytes: &[u8]) -> bool {
    JUNK_DIR_BYTES.contains(&bytes)
}

/// Any component starting with '.' (hidden file or hidden directory).
/// Byte-based: no allocation per component.
fn is_hidden_path(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str().as_encoded_bytes().first() == Some(&b'.'))
}

/// Anything above the final component that lives in a junk directory is
/// build output, not a user file.
fn junk_segment(path: &Path) -> bool {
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

pub(crate) const DOC_EXTS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pages", "numbers", "key", "odt", "ods",
    "odp", "rtf", "txt", "md", "csv", "epub", "mobi", "azw3", "zip", "rar", "7z", "tar", "gz",
    "dmg", "pkg", "iso",
];
pub(crate) const MEDIA_EXTS: &[&str] = &[
    "mp3", "wav", "flac", "aac", "ogg", "m4a", "mp4", "mov", "mkv", "avi", "webm",
];
pub(crate) const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "svg", "heic", "tiff", "tif", "bmp", "ico", "ai", "eps",
];

const CATEGORY_ORDER: &[&str] = &["documents", "media", "pictures", "folders"];

fn category_index(category: &str) -> Option<usize> {
    CATEGORY_ORDER.iter().position(|c| *c == category)
}

/// Map a path to its category given whether it is a directory, or None
/// to hide it (developer artifacts, .app bundles, …). Toggle state is
/// NOT consulted here; callers check SearchCats.
fn category_for(path: &Path, is_dir: bool, in_documents: bool) -> Option<&'static str> {
    if is_dir {
        if path.extension().map(|e| e == "app").unwrap_or(false) {
            return None;
        }
        return Some("folders");
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    match ext.as_deref() {
        Some(e) if DOC_EXTS.contains(&e) => Some("documents"),
        Some(e) if MEDIA_EXTS.contains(&e) => Some("media"),
        Some(e) if IMAGE_EXTS.contains(&e) => Some("pictures"),
        Some(_) => None,
        None => {
            if in_documents {
                Some("documents")
            } else {
                None
            }
        }
    }
}

// ---------------------------------------------------------------------------
// In-memory filename index
// ---------------------------------------------------------------------------

pub(crate) struct IndexEntry {
    path: PathBuf,
    name_lower: String,
    category: &'static str,
    root_prio: u8,
    depth: u16,
}

/// One segment per scanned root: (root path, entries). Segments let a
/// refresh replace one root at a time while the old snapshot keeps
/// serving the other roots.
type IndexSnapshot = Arc<Vec<(String, Arc<Vec<IndexEntry>>)>>;

static INDEX: OnceLock<Mutex<IndexSnapshot>> = OnceLock::new();
static LAST_BUILD: Mutex<Option<Instant>> = Mutex::new(None);
static INDEX_BUILDING: AtomicBool = AtomicBool::new(false);

fn index_slot() -> &'static Mutex<IndexSnapshot> {
    INDEX.get_or_init(|| Mutex::new(Arc::new(Vec::new())))
}

fn index_snapshot() -> IndexSnapshot {
    match index_slot().lock() {
        Ok(slot) => slot.clone(),
        Err(_) => Arc::new(Vec::new()),
    }
}

fn snapshot_total(snapshot: &IndexSnapshot) -> usize {
    snapshot.iter().map(|(_, seg)| seg.len()).sum()
}

pub(crate) fn index_ready() -> bool {
    snapshot_total(&index_snapshot()) > 0
}

fn publish(segments: Vec<(String, Arc<Vec<IndexEntry>>)>) {
    if let Ok(mut slot) = index_slot().lock() {
        *slot = Arc::new(segments);
    }
    if let Ok(mut ts) = LAST_BUILD.lock() {
        *ts = Some(Instant::now());
    }
}

/// Kick off a background (re)build when the index is empty or stale.
/// Cheap to call on every panel open: an AtomicBool guard prevents
/// duplicate builds, and the previous snapshot stays live until each
/// root's replacement segment is ready.
pub(crate) fn ensure_index_async() {
    if INDEX_BUILDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let fresh = index_ready()
        && LAST_BUILD
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|t| t.elapsed() < INDEX_FRESH_FOR)
            .unwrap_or(false);
    if fresh {
        INDEX_BUILDING.store(false, Ordering::SeqCst);
        return;
    }
    std::thread::spawn(move || {
        build_and_publish();
        INDEX_BUILDING.store(false, Ordering::SeqCst);
    });
}

fn make_entry(
    path: &Path,
    is_dir: bool,
    in_documents: bool,
    root_prio: u8,
    depth: u16,
) -> Option<IndexEntry> {
    let category = category_for(path, is_dir, in_documents)?;
    let name_lower = path.file_name()?.to_string_lossy().to_lowercase();
    Some(IndexEntry {
        path: path.to_path_buf(),
        name_lower,
        category,
        root_prio,
        depth,
    })
}

/// Iteratively scan one root (explicit stack, DirEntry::file_type —
/// no extra stat, symlinks never followed, hidden/Library/junk/bundle
/// directories never entered). Returns at most `room` entries.
fn scan_root(root: &Path, root_prio: u8, in_documents: bool, room: usize) -> Vec<IndexEntry> {
    let started = Instant::now();
    let mut out: Vec<IndexEntry> = Vec::new();
    if room == 0 {
        return out;
    }
    let mut stack: Vec<(PathBuf, u16)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= room {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        if depth == 0 {
            // The root folder itself is a searchable folder row.
            if let Some(e) = make_entry(&dir, true, in_documents, root_prio, 0) {
                out.push(e);
            }
        }
        for entry in rd.flatten() {
            if out.len() >= room {
                break;
            }
            let name_os = entry.file_name();
            let bytes = name_os.as_encoded_bytes();
            if bytes.first() == Some(&b'.') {
                continue; // hidden: never entered, never listed
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                if is_junk_name(bytes) || path.extension().map(|e| e == "app").unwrap_or(false) {
                    continue;
                }
                let child_depth = depth.saturating_add(1);
                if let Some(e) = make_entry(&path, true, in_documents, root_prio, child_depth) {
                    out.push(e);
                }
                stack.push((path, child_depth));
            } else if ft.is_file() {
                if let Some(e) = make_entry(
                    &path,
                    false,
                    in_documents,
                    root_prio,
                    depth.saturating_add(1),
                ) {
                    out.push(e);
                }
            }
        }
    }
    dbg_log!(
        "[spotlele-index] root {} entries={} scanned in {:?}",
        root.display(),
        out.len(),
        started.elapsed()
    );
    let _ = started;
    out
}

/// Loose files directly in ~/ (depth 0), priority after standard roots.
fn scan_home_loose(home: &Path, root_prio: u8, room: usize) -> Vec<IndexEntry> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(home) else {
        return out;
    };
    for entry in rd.flatten() {
        if out.len() >= room {
            break;
        }
        if entry.file_name().as_encoded_bytes().first() == Some(&b'.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let path = entry.path();
        if let Some(e) = make_entry(&path, false, false, root_prio, 0) {
            out.push(e);
        }
    }
    out
}

fn upsert_segment(
    segments: &mut Vec<(String, Arc<Vec<IndexEntry>>)>,
    key: String,
    seg: Vec<IndexEntry>,
    total: &mut usize,
) {
    let len = seg.len();
    if let Some(slot) = segments.iter_mut().find(|(k, _)| *k == key) {
        *total = total.saturating_sub(slot.1.len()) + len;
        slot.1 = Arc::new(seg);
    } else {
        *total += len;
        segments.push((key, Arc::new(seg)));
    }
}

fn build_and_publish() {
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    // Start from the live snapshot so a refresh keeps serving every
    // root that has not been rescanned yet.
    let mut segments: Vec<(String, Arc<Vec<IndexEntry>>)> =
        index_snapshot().iter().cloned().collect();
    let mut total: usize = segments.iter().map(|(_, seg)| seg.len()).sum();

    const STANDARD_ROOTS: &[(&str, u8)] = &[
        ("Downloads", 0),
        ("Documents", 1),
        ("Desktop", 2),
        ("Pictures", 3),
        ("Movies", 4),
        ("Music", 5),
    ];
    for (name, prio) in STANDARD_ROOTS {
        if total >= INDEX_CAP {
            break;
        }
        let root = home.join(name);
        let key = root.to_string_lossy().into_owned();
        let old_len = segments
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.len())
            .unwrap_or(0);
        let room = INDEX_CAP.saturating_sub(total.saturating_sub(old_len));
        let seg = scan_root(&root, *prio, *name == "Documents", room);
        upsert_segment(&mut segments, key, seg, &mut total);
        publish(segments.clone());
    }

    if total < INDEX_CAP {
        let key = home.to_string_lossy().into_owned();
        let old_len = segments
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.len())
            .unwrap_or(0);
        let room = INDEX_CAP.saturating_sub(total.saturating_sub(old_len));
        let seg = scan_home_loose(&home, 6, room);
        upsert_segment(&mut segments, key, seg, &mut total);
        publish(segments.clone());
    }

    // Remaining top-level home folders (except Library/hidden/junk and
    // the standard roots above), lowest priority.
    if total < INDEX_CAP {
        if let Ok(rd) = fs::read_dir(&home) {
            for entry in rd.flatten() {
                if total >= INDEX_CAP {
                    break;
                }
                let name_os = entry.file_name();
                let bytes = name_os.as_encoded_bytes();
                if bytes.first() == Some(&b'.') || is_junk_name(bytes) {
                    continue;
                }
                let name = name_os.to_string_lossy();
                if &*name == "Library" || STANDARD_ROOTS.iter().any(|(n, _)| *n == &*name) {
                    continue;
                }
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_dir() || ft.is_symlink() {
                    continue;
                }
                let root = entry.path();
                let key = root.to_string_lossy().into_owned();
                let old_len = segments
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.len())
                    .unwrap_or(0);
                let room = INDEX_CAP.saturating_sub(total.saturating_sub(old_len));
                let seg = scan_root(&root, 6, false, room);
                upsert_segment(&mut segments, key, seg, &mut total);
                publish(segments.clone());
            }
        }
    }
    dbg_log!("[spotlele-index] build complete total={} entries", total);
}

// ---------------------------------------------------------------------------
// Scoring (shared by the instant filter and the mdfind re-filter)
// ---------------------------------------------------------------------------

/// Score one query token against a lowercase file name.
/// Returns (score, is_strong): strong = name-prefix or word-boundary
/// prefix. Substring scores require `allow_substring` (query length >= 2).
fn token_match(token: &str, name: &str, allow_substring: bool) -> Option<(i32, bool)> {
    if name.starts_with(token) {
        return Some((3000 - name.len() as i32, true));
    }
    let mut prev: Option<char> = None;
    for (i, c) in name.char_indices() {
        if i > 0 {
            if let Some(p) = prev {
                if !p.is_alphanumeric() && c.is_alphanumeric() && name[i..].starts_with(token) {
                    return Some((2000 - i as i32, true));
                }
            }
        }
        prev = Some(c);
    }
    if allow_substring {
        if let Some(pos) = name.find(token) {
            return Some((1000 - pos as i32, false));
        }
    }
    None
}

/// All tokens must match; the entry score is the sum. No subsequence
/// matching for files (that stays an apps-only behavior).
fn score_tokens(name_lower: &str, tokens: &[&str], allow_substring: bool) -> Option<i32> {
    let mut sum = 0i32;
    for t in tokens {
        sum += token_match(t, name_lower, allow_substring)?.0;
    }
    Some(sum)
}

#[derive(Clone, Copy)]
struct Cand {
    score: i32,
    name_len: u16,
    root_prio: u8,
    depth: u16,
    segment: usize,
    entry: usize,
}

fn cand_key(c: &Cand) -> (i32, Reverse<u16>, Reverse<u8>, Reverse<u16>) {
    (
        c.score,
        Reverse(c.name_len),
        Reverse(c.root_prio),
        Reverse(c.depth),
    )
}

/// Synchronous instant filter over the in-memory index. Bounded top-k
/// per category (never sorts all matches), no allocation and no
/// lowercasing per entry — `name_lower` was computed at build time.
pub(crate) fn instant_search(query: &str, cats: &SearchCats) -> Vec<SearchResult> {
    let started = Instant::now();
    let q = query.to_lowercase();
    let tokens: Vec<&str> = q.split_whitespace().collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let allow_substring = q.trim().chars().count() >= 2;
    let snapshot = index_snapshot();

    let mut buckets: Vec<(&'static str, Vec<Cand>)> =
        CATEGORY_ORDER.iter().map(|c| (*c, Vec::new())).collect();
    for (si, segment) in snapshot.iter().enumerate() {
        for (ei, entry) in segment.1.iter().enumerate() {
            if !cats.enabled(entry.category) {
                continue;
            }
            let Some(score) = score_tokens(&entry.name_lower, &tokens, allow_substring) else {
                continue;
            };
            let cand = Cand {
                score,
                name_len: entry.name_lower.len().min(u16::MAX as usize) as u16,
                root_prio: entry.root_prio,
                depth: entry.depth,
                segment: si,
                entry: ei,
            };
            let Some(ci) = category_index(entry.category) else {
                continue;
            };
            let bucket = &mut buckets[ci].1;
            if bucket.len() < PER_CATEGORY_LIMIT {
                bucket.push(cand);
            } else if let Some(worst) = bucket
                .iter()
                .enumerate()
                .min_by_key(|(_, c)| cand_key(c))
                .map(|(i, _)| i)
            {
                if cand_key(&cand) > cand_key(&bucket[worst]) {
                    bucket[worst] = cand;
                }
            }
        }
    }

    let mut out = Vec::new();
    for (category, mut cands) in buckets {
        cands.sort_by(|a, b| cand_key(b).cmp(&cand_key(a)));
        for c in cands {
            out.push(SearchResult::File {
                path: snapshot[c.segment].1[c.entry].path.clone(),
                category,
                score: c.score,
            });
        }
    }
    dbg_log!(
        "[spotlele-filter] query={:?} entries={} results={} in {:?}",
        query,
        snapshot_total(&snapshot),
        out.len(),
        started.elapsed()
    );
    let _ = started;
    out
}

/// Whether the async mdfind complement should run for this query:
/// only for queries of 3+ chars, and only when the index is not ready
/// yet, or the instant results are empty, lack a strong
/// prefix/word-boundary match, or have not filled an enabled category.
pub(crate) fn needs_mdfind(query: &str, cats: &SearchCats, instant: &[SearchResult]) -> bool {
    if query.trim().chars().count() < 3 || !cats.any_worker() {
        dbg_log!("[spotlele-mdfind] skipped (short query or no file cats)");
        return false;
    }
    if !index_ready() {
        dbg_log!("[spotlele-mdfind] runs (index not ready)");
        return true;
    }
    if instant.is_empty() {
        dbg_log!("[spotlele-mdfind] runs (no instant results)");
        return true;
    }
    let q = query.to_lowercase();
    let tokens: Vec<&str> = q.split_whitespace().collect();
    let strong = instant.iter().any(|r| match r {
        SearchResult::File { path, .. } => {
            let name_lower = path
                .file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            tokens.iter().all(|t| {
                token_match(t, &name_lower, true)
                    .map(|(_, s)| s)
                    .unwrap_or(false)
            })
        }
        SearchResult::Web { .. } => false,
    });
    if !strong {
        dbg_log!("[spotlele-mdfind] runs (no strong instant match)");
        return true;
    }
    for cat in CATEGORY_ORDER {
        if cats.enabled(cat) {
            let count = instant
                .iter()
                .filter(|r| matches!(r, SearchResult::File { category, .. } if category == cat))
                .count();
            if count < PER_CATEGORY_LIMIT {
                dbg_log!("[spotlele-mdfind] runs (category {cat} not full: {count})");
                return true;
            }
        }
    }
    dbg_log!("[spotlele-mdfind] skipped (instant results full + strong)");
    false
}

// ---------------------------------------------------------------------------
// mdfind complement: streaming, capped, killable
// ---------------------------------------------------------------------------

static ACTIVE_CHILD: Mutex<Option<(u32, Child)>> = Mutex::new(None);

fn superseded(gen: u64) -> bool {
    SEARCH_GEN.load(Ordering::SeqCst) != gen
}

fn kill_active(only_pid: Option<u32>) {
    let Ok(mut slot) = ACTIVE_CHILD.lock() else {
        return;
    };
    let Some((pid, mut child)) = slot.take() else {
        return;
    };
    if let Some(want) = only_pid {
        if want != pid {
            *slot = Some((pid, child));
            return;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Kill the currently running mdfind, if any (superseded query).
pub(crate) fn kill_active_mdfind() {
    kill_active(None);
}

fn register_child(child: Child) -> u32 {
    let pid = child.id();
    if let Ok(mut slot) = ACTIVE_CHILD.lock() {
        if let Some((_, mut old)) = slot.replace((pid, child)) {
            let _ = old.kill();
            let _ = old.wait();
        }
    }
    pid
}

/// Spawn mdfind, stream stdout line by line (never `output()`), stop
/// after MDFIND_RAW_CAP raw lines or when the generation is superseded,
/// and always reap the child.
fn run_mdfind(args: &[String], gen: u64, phase: &str) -> Vec<PathBuf> {
    let started = Instant::now();
    let mut out: Vec<PathBuf> = Vec::new();
    if superseded(gen) {
        return out;
    }
    let Ok(mut child) = Command::new("/usr/bin/mdfind")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return out;
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return out;
    };
    let pid = register_child(child);
    let reader = BufReader::new(stdout);
    let mut scanned = 0usize;
    for line in reader.lines() {
        if superseded(gen) || scanned >= MDFIND_RAW_CAP {
            break;
        }
        scanned += 1;
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            out.push(PathBuf::from(trimmed));
        }
    }
    kill_active(Some(pid));
    dbg_log!(
        "[spotlele-mdfind] phase={} lines={} in {:?}",
        phase,
        out.len(),
        started.elapsed()
    );
    let _ = started;
    let _ = phase;
    out
}

/// Re-filter raw mdfind paths with the full query (all tokens) and add
/// scored, deduplicated candidates. Hidden/junk/Library filtering is
/// stat-free; exists()/is_dir() happen only for finalists later.
fn add_candidates(
    lines: &[PathBuf],
    tokens: &[&str],
    home_library: &Path,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<(i32, PathBuf)>,
) {
    for path in lines {
        if path.as_os_str().is_empty()
            || is_hidden_path(path)
            || junk_segment(path)
            || path.starts_with(home_library)
        {
            continue;
        }
        if !seen.insert(path.clone()) {
            continue;
        }
        let name_lower = path.file_name().map(|s| s.to_string_lossy().to_lowercase());
        let Some(name_lower) = name_lower else {
            continue;
        };
        if let Some(score) = score_tokens(&name_lower, tokens, true) {
            out.push((score, path.clone()));
        }
    }
}

/// Async complement search. Phase 1: prefix/word-boundary predicates
/// for the longest token over the whole home. Phase 2 (only when
/// phase 1 + instant results are still below the limit): substring
/// over the standard folders only. All candidates are ranked first,
/// then cut to PER_CATEGORY_LIMIT per category; metadata is touched
/// only for the finalists examined (at most FINAL_EXAMINE_CAP).
pub(crate) fn search_files(
    query: &str,
    cats: &SearchCats,
    gen: u64,
    instant_count: usize,
) -> Vec<SearchResult> {
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    if !(cats.documents || cats.media || cats.pictures || cats.folders) {
        return Vec::new();
    }
    let cleaned = sanitize(query);
    let q = cleaned.to_lowercase();
    let tokens_owned: Vec<String> = q.split_whitespace().map(str::to_owned).collect();
    if tokens_owned.is_empty() {
        return Vec::new();
    }
    let tokens: Vec<&str> = tokens_owned.iter().map(String::as_str).collect();
    let Some(longest) = tokens_owned
        .iter()
        .max_by_key(|t| t.chars().count())
        .filter(|t| !t.is_empty())
        .cloned()
    else {
        return Vec::new();
    };

    let home_library = home.join("Library");
    let documents_dir = home.join("Documents");
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut candidates: Vec<(i32, PathBuf)> = Vec::new();

    // Phase 1 — prefix + word-boundary variants, whole home.
    let predicate = format!(
        "kMDItemFSName == '{longest}*'cd || kMDItemFSName == '* {longest}*'cd || \
         kMDItemFSName == '*-{longest}*'cd || kMDItemFSName == '*_{longest}*'cd || \
         kMDItemFSName == '*.{longest}*'cd"
    );
    let args = vec![
        "-onlyin".to_string(),
        home.to_string_lossy().into_owned(),
        predicate,
    ];
    let lines = run_mdfind(&args, gen, "prefix");
    add_candidates(&lines, &tokens, &home_library, &mut seen, &mut candidates);

    // Phase 2 — substring, standard folders only, if still short.
    if !superseded(gen) && instant_count + candidates.len() < PER_CATEGORY_LIMIT {
        let mut args: Vec<String> = Vec::new();
        for dir in [
            "Downloads",
            "Documents",
            "Desktop",
            "Pictures",
            "Movies",
            "Music",
        ] {
            let p = home.join(dir);
            if p.exists() {
                args.push("-onlyin".to_string());
                args.push(p.to_string_lossy().into_owned());
            }
        }
        args.push(format!("kMDItemFSName == '*{longest}*'cd"));
        let lines = run_mdfind(&args, gen, "substring");
        add_candidates(&lines, &tokens, &home_library, &mut seen, &mut candidates);
    }

    if superseded(gen) {
        return Vec::new();
    }

    // Rank every collected candidate, then cut per category.
    candidates.sort_by(|a, b| {
        let name_len = |p: &PathBuf| p.file_name().map(|s| s.len()).unwrap_or(usize::MAX);
        let depth = |p: &PathBuf| p.components().count();
        b.0.cmp(&a.0)
            .then_with(|| name_len(&a.1).cmp(&name_len(&b.1)))
            .then_with(|| depth(&a.1).cmp(&depth(&b.1)))
            .then_with(|| a.1.cmp(&b.1))
    });

    let mut buckets: Vec<(&'static str, Vec<SearchResult>)> =
        CATEGORY_ORDER.iter().map(|c| (*c, Vec::new())).collect();
    let mut examined = 0usize;
    for (score, path) in candidates {
        if superseded(gen) || examined >= FINAL_EXAMINE_CAP {
            break;
        }
        // Skip (before any stat) candidates whose tentative category
        // bucket by extension is already full.
        let ext_lower = path.extension().map(|e| e.to_string_lossy().to_lowercase());
        let tentative = match ext_lower.as_deref() {
            Some(e) if DOC_EXTS.contains(&e) => Some("documents"),
            Some(e) if MEDIA_EXTS.contains(&e) => Some("media"),
            Some(e) if IMAGE_EXTS.contains(&e) => Some("pictures"),
            _ => None,
        };
        if let Some(cat) = tentative {
            if let Some(ci) = category_index(cat) {
                if buckets[ci].1.len() >= PER_CATEGORY_LIMIT {
                    continue;
                }
            }
        }
        examined += 1;
        let Ok(md) = path.metadata() else {
            continue;
        };
        let in_documents = path.starts_with(&documents_dir);
        let Some(cat) = category_for(&path, md.is_dir(), in_documents) else {
            continue;
        };
        if !cats.enabled(cat) {
            continue;
        }
        let Some(ci) = category_index(cat) else {
            continue;
        };
        if buckets[ci].1.len() < PER_CATEGORY_LIMIT {
            buckets[ci].1.push(SearchResult::File {
                path,
                category: cat,
                score,
            });
        }
        if CATEGORY_ORDER.iter().all(|c| {
            !cats.enabled(c) || {
                let ci = category_index(c).unwrap_or(usize::MAX);
                ci != usize::MAX && buckets[ci].1.len() >= PER_CATEGORY_LIMIT
            }
        }) {
            break;
        }
    }

    let mut out = Vec::new();
    for (_, mut v) in buckets {
        out.append(&mut v);
    }
    out
}
