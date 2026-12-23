//! Lazy in-memory filename index: built on a background thread only
//! when a real file query first needs it, refreshed at most every
//! [`INDEX_FRESH_FOR`] when the user searches again. RAM-only, never
//! written to disk, hard caps on collected entries (60k), visited
//! entries per build (150k), and traversal depth (12 standard roots /
//! 6 other top-level folders).

use std::cmp::Reverse;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use crate::core::config::SearchCats;
use crate::features::search::SearchResult;

use super::scoring::score_tokens;
use super::{
    category_for, cats_mask, is_bundle_name, is_junk_name, FileCat, INDEX_CAP, INDEX_FRESH_FOR,
    PER_CATEGORY_LIMIT, VISITED_CAP,
};

pub(crate) struct IndexEntry {
    path: Box<Path>,
    name_lower: Box<str>,
    category: FileCat,
    root_prio: u8,
    depth: u16,
}

/// One segment per scanned root: (root path, entries). Segments let a
/// refresh replace one root at a time while the old snapshot keeps
/// serving the other roots.
type IndexSnapshot = Arc<Vec<(String, Arc<Vec<IndexEntry>>)>>;

static INDEX: OnceLock<Mutex<IndexSnapshot>> = OnceLock::new();
/// When the last build attempt *started*. Set even if the attempt
/// produced nothing (missing HOME, TCC-denied folders, empty roots),
/// so an empty index is not rescanned on every keystroke/open.
static LAST_ATTEMPT: Mutex<Option<Instant>> = Mutex::new(None);
static INDEX_BUILDING: AtomicBool = AtomicBool::new(false);
/// True once a first build attempt has fully finished (successfully
/// or not). This — not the entry count — is what "index ready" means
/// for the mdfind fallback decision.
static FIRST_BUILD_DONE: AtomicBool = AtomicBool::new(false);

fn index_slot() -> &'static Mutex<IndexSnapshot> {
    INDEX.get_or_init(|| Mutex::new(Arc::new(Vec::new())))
}

fn index_snapshot() -> IndexSnapshot {
    match index_slot().lock() {
        Ok(slot) => slot.clone(),
        Err(_) => Arc::new(Vec::new()),
    }
}

#[cfg(debug_assertions)]
fn snapshot_total(snapshot: &IndexSnapshot) -> usize {
    snapshot.iter().map(|(_, seg)| seg.len()).sum()
}

/// Whether a first index build attempt has completed (even if it
/// produced zero entries). Cheap atomic load.
pub(crate) fn index_ready() -> bool {
    FIRST_BUILD_DONE.load(Ordering::SeqCst)
}

fn publish(segments: Vec<(String, Arc<Vec<IndexEntry>>)>) {
    if let Ok(mut slot) = index_slot().lock() {
        *slot = Arc::new(segments);
    }
}

/// Kick off a background (re)build when the index was never built or
/// the last attempt is older than [`INDEX_FRESH_FOR`]. Called on
/// every file query keystroke, so it must be nearly free: one atomic
/// swap plus one brief timestamp check, no snapshot clone. While a
/// build runs (or the index is fresh) it returns immediately; the
/// previous snapshot keeps serving until each root's replacement
/// segment is ready.
pub(crate) fn ensure_index_async() {
    if INDEX_BUILDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let fresh = LAST_ATTEMPT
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
        path: path.to_path_buf().into_boxed_path(),
        name_lower: name_lower.into_boxed_str(),
        category,
        root_prio,
        depth,
    })
}

/// Iteratively scan one root (explicit stack, DirEntry::file_type —
/// no extra stat, symlinks never followed, hidden/Library/junk/bundle
/// directories never entered). Returns at most `room` entries and
/// whether scanning was cut short by a cap (entry room or the shared
/// visited budget) — callers use that to avoid replacing a complete
/// segment with a partial one on refresh.
fn scan_root(
    root: &Path,
    root_prio: u8,
    in_documents: bool,
    room: usize,
    max_depth: u16,
    visited: &mut usize,
) -> (Vec<IndexEntry>, bool) {
    let started = Instant::now();
    let mut out: Vec<IndexEntry> = Vec::new();
    if room == 0 {
        return (out, true);
    }
    let mut truncated = false;
    *visited += 1; // the root itself
    let mut stack: Vec<(PathBuf, u16)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= room || *visited > VISITED_CAP {
            truncated = true;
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
            if out.len() >= room || *visited > VISITED_CAP {
                truncated = true;
                break;
            }
            *visited += 1;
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
                if is_junk_name(bytes)
                    || bytes.eq_ignore_ascii_case(b"Library")
                    || is_bundle_name(bytes)
                {
                    continue;
                }
                let child_depth = depth.saturating_add(1);
                if child_depth > max_depth {
                    continue;
                }
                if let Some(e) = make_entry(&path, true, in_documents, root_prio, child_depth) {
                    out.push(e);
                }
                if child_depth < max_depth {
                    stack.push((path, child_depth));
                }
            } else if ft.is_file() {
                let child_depth = depth.saturating_add(1);
                if child_depth > max_depth {
                    continue;
                }
                if let Some(e) = make_entry(&path, false, in_documents, root_prio, child_depth) {
                    out.push(e);
                }
            }
        }
    }
    dbg_log!(
        "[spotlele-index] root {} entries={} visited={} scanned in {:?}",
        root.display(),
        out.len(),
        *visited,
        started.elapsed()
    );
    let _ = started;
    (out, truncated)
}

/// Loose files directly in ~/ (depth 0), priority after standard roots.
fn scan_home_loose(
    home: &Path,
    root_prio: u8,
    room: usize,
    visited: &mut usize,
) -> (Vec<IndexEntry>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    let Ok(rd) = fs::read_dir(home) else {
        return (out, false);
    };
    for entry in rd.flatten() {
        if out.len() >= room || *visited > VISITED_CAP {
            truncated = true;
            break;
        }
        *visited += 1;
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
    (out, truncated)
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
    // Record the attempt up front: even a totally empty/denied result
    // counts, so we never rescan just because the index stayed empty.
    if let Ok(mut ts) = LAST_ATTEMPT.lock() {
        *ts = Some(Instant::now());
    }
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        FIRST_BUILD_DONE.store(true, Ordering::SeqCst);
        return;
    };
    // Start from the live snapshot so a refresh keeps serving every
    // root that has not been rescanned yet.
    let mut segments: Vec<(String, Arc<Vec<IndexEntry>>)> =
        index_snapshot().iter().cloned().collect();
    let mut total: usize = segments.iter().map(|(_, seg)| seg.len()).sum();
    let mut visited: usize = 0;

    const STANDARD_ROOTS: &[(&str, u8)] = &[
        ("Downloads", 0),
        ("Documents", 1),
        ("Desktop", 2),
        ("Pictures", 3),
        ("Movies", 4),
        ("Music", 5),
    ];
    let mut budget_exhausted = false;
    for (name, prio) in STANDARD_ROOTS {
        if total >= INDEX_CAP || visited > VISITED_CAP {
            budget_exhausted = true;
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
        let (seg, truncated) = scan_root(&root, *prio, *name == "Documents", room, 12, &mut visited);
        if truncated && old_len > 0 {
            // Refresh hit a cap mid-root: keep the complete old
            // segment rather than swapping in a partial one.
            budget_exhausted = true;
            break;
        }
        upsert_segment(&mut segments, key, seg, &mut total);
        publish(segments.clone());
        if truncated {
            budget_exhausted = true;
            break;
        }
    }

    if !budget_exhausted && total < INDEX_CAP {
        let key = home.to_string_lossy().into_owned();
        let old_len = segments
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.len())
            .unwrap_or(0);
        let room = INDEX_CAP.saturating_sub(total.saturating_sub(old_len));
        let (seg, truncated) = scan_home_loose(&home, 6, room, &mut visited);
        if !(truncated && old_len > 0) {
            upsert_segment(&mut segments, key, seg, &mut total);
            publish(segments.clone());
        }
        if truncated {
            budget_exhausted = true;
        }
    }

    // Remaining top-level home folders (except Library/hidden/junk and
    // the standard roots above), lowest priority, shallower depth.
    if !budget_exhausted && total < INDEX_CAP {
        if let Ok(rd) = fs::read_dir(&home) {
            for entry in rd.flatten() {
                if total >= INDEX_CAP || visited > VISITED_CAP {
                    break;
                }
                visited += 1;
                let name_os = entry.file_name();
                let bytes = name_os.as_encoded_bytes();
                if bytes.first() == Some(&b'.') || is_junk_name(bytes) {
                    continue;
                }
                let name = name_os.to_string_lossy();
                if name.eq_ignore_ascii_case("Library")
                    || STANDARD_ROOTS.iter().any(|(n, _)| *n == &*name)
                {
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
                let (seg, truncated) = scan_root(&root, 6, false, room, 6, &mut visited);
                if truncated && old_len > 0 {
                    break;
                }
                upsert_segment(&mut segments, key, seg, &mut total);
                publish(segments.clone());
                if truncated {
                    break;
                }
            }
        }
    }
    FIRST_BUILD_DONE.store(true, Ordering::SeqCst);
    dbg_log!(
        "[spotlele-index] build complete total={} entries visited={}",
        total,
        visited
    );
}

// ---------------------------------------------------------------------------
// Instant synchronous filter
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Cand {
    score: i32,
    name_len: u16,
    root_prio: u8,
    depth: u16,
    category: FileCat,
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
/// Returns immediately for sub-2-character queries and when every
/// file category is toggled off.
pub(crate) fn instant_search(query: &str, cats: &SearchCats) -> Vec<SearchResult> {
    let q = query.to_lowercase();
    if q.trim().chars().count() < 2 {
        return Vec::new();
    }
    let mask = cats_mask(cats);
    if mask == 0 {
        return Vec::new();
    }
    let started = Instant::now();
    let tokens: Vec<&str> = q.split_whitespace().collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let snapshot = index_snapshot();

    let mut buckets: [Vec<Cand>; 4] = Default::default();
    for (si, segment) in snapshot.iter().enumerate() {
        for (ei, entry) in segment.1.iter().enumerate() {
            if mask & entry.category.bit() == 0 {
                continue;
            }
            let Some(score) = score_tokens(&entry.name_lower, &tokens, true) else {
                continue;
            };
            let cand = Cand {
                score,
                name_len: entry.name_lower.len().min(u16::MAX as usize) as u16,
                root_prio: entry.root_prio,
                depth: entry.depth,
                category: entry.category,
                segment: si,
                entry: ei,
            };
            let bucket = &mut buckets[entry.category as usize];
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
    for bucket in buckets.iter_mut() {
        bucket.sort_by(|a, b| cand_key(b).cmp(&cand_key(a)));
        for c in bucket.iter() {
            let entry = &snapshot[c.segment].1[c.entry];
            out.push(SearchResult::File {
                path: entry.path.to_path_buf(),
                category: c.category.as_str(),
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
