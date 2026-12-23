//! Async `mdfind` complement: only runs when the instant index has
//! no strong match (or was never built). Streams output line-by-line,
//! caps raw lines per phase, is killable by generation, and never
//! holds a lock while waiting on the child.

use std::collections::HashSet;
use std::env;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use crate::core::config::SearchCats;
use crate::features::search::{SearchResult, SEARCH_GEN};

use super::scoring::{score_tokens, token_match};
use super::{
    category_for, cats_mask, is_hidden_path, junk_segment, sanitize, FileCat, FINAL_EXAMINE_CAP,
    MDFIND_RAW_CAP, PER_CATEGORY_LIMIT,
};

/// Whether the async mdfind complement should run for this query:
/// queries under 3 chars or with no file category enabled never run
/// it; it runs when the index was never built, the instant results
/// are empty, or none of them is a strong prefix/word-boundary match.
/// A strong instant match is enough — an unfilled other category
/// does not trigger mdfind.
pub(crate) fn needs_mdfind(
    query: &str,
    cats: &SearchCats,
    instant: &[SearchResult],
) -> bool {
    if query.trim().chars().count() < 3 || !cats.any_worker() {
        dbg_log!("[spotlele-mdfind] skipped (short query or no file cats)");
        return false;
    }
    if !super::index::index_ready() {
        dbg_log!("[spotlele-mdfind] runs (index never built)");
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
        SearchResult::Web { .. } | SearchResult::System(_) | SearchResult::Custom { .. } => false,
    });
    if !strong {
        dbg_log!("[spotlele-mdfind] runs (no strong instant match)");
        return true;
    }
    dbg_log!("[spotlele-mdfind] skipped (strong instant match)");
    false
}

// ---------------------------------------------------------------------------
// Child process management: the worker thread owns the Child and is
// the only one that waits/reaps it. The main thread can only signal
// SIGKILL to the registered pid (never waits, never holds the lock).
// ---------------------------------------------------------------------------

static ACTIVE_PID: Mutex<Option<u32>> = Mutex::new(None);

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

fn signal_kill(pid: u32) {
    unsafe {
        kill(pid as i32, 9);
    }
}

fn superseded(gen: u64) -> bool {
    SEARCH_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen
}

/// Signal the currently running mdfind (if any) without waiting for
/// it. Safe to call from the main thread on every keystroke.
pub(crate) fn kill_active_mdfind() {
    let pid = ACTIVE_PID.lock().ok().and_then(|slot| *slot);
    if let Some(pid) = pid {
        signal_kill(pid);
    }
}

fn register_child(pid: u32) {
    let old = ACTIVE_PID
        .lock()
        .ok()
        .map(|mut slot| slot.replace(pid))
        .flatten();
    if let Some(old) = old {
        signal_kill(old);
    }
}

fn unregister_child(pid: u32) {
    if let Ok(mut slot) = ACTIVE_PID.lock() {
        if *slot == Some(pid) {
            slot.take();
        }
    }
}

/// Spawn mdfind, stream stdout line by line (never `output()`), stop
/// after MDFIND_RAW_CAP raw lines or when the generation is
/// superseded. The worker thread keeps the Child handle and reaps it
/// here (outside any lock) on every exit path.
fn run_mdfind(args: &[String], gen: u64, phase: &str) -> Vec<PathBuf> {
    let started = std::time::Instant::now();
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
    let pid = child.id();
    register_child(pid);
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
    // Reap (outside the lock): kill in case it is still running past
    // the cap, then wait so no zombie is left behind.
    unregister_child(pid);
    let _ = child.kill();
    let _ = child.wait();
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
/// stat-free; metadata is touched only for finalists later.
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
    let mask = cats_mask(cats);
    if mask == 0 {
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
    // Escape mdfind wildcards in the user token so the predicate can
    // never widen beyond the literal token (results are re-filtered
    // locally with full scoring regardless).
    let longest: String = longest.chars().filter(|c| *c != '*' && *c != '?').collect();
    if longest.is_empty() {
        return Vec::new();
    }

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

    let mut buckets: [Vec<SearchResult>; 4] = Default::default();
    let mut examined = 0usize;
    for (score, path) in candidates {
        if superseded(gen) || examined >= FINAL_EXAMINE_CAP {
            break;
        }
        // Skip (before any stat) candidates whose tentative category
        // bucket by extension is already full.
        let ext_lower = path.extension().map(|e| e.to_string_lossy().to_lowercase());
        let tentative = match ext_lower.as_deref() {
            Some(e) if super::DOC_EXTS.contains(&e) => Some(FileCat::Documents),
            Some(e) if super::MEDIA_EXTS.contains(&e) => Some(FileCat::Media),
            Some(e) if super::IMAGE_EXTS.contains(&e) => Some(FileCat::Pictures),
            _ => None,
        };
        if let Some(cat) = tentative {
            if buckets[cat as usize].len() >= PER_CATEGORY_LIMIT {
                continue;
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
        if mask & cat.bit() == 0 {
            continue;
        }
        let bucket = &mut buckets[cat as usize];
        if bucket.len() < PER_CATEGORY_LIMIT {
            bucket.push(SearchResult::File {
                path,
                category: cat.as_str(),
                score,
            });
        }
        if FileCat::ALL
            .iter()
            .all(|c| mask & c.bit() == 0 || buckets[*c as usize].len() >= PER_CATEGORY_LIMIT)
        {
            break;
        }
    }

    let mut out = Vec::new();
    for bucket in buckets {
        out.extend(bucket);
    }
    out
}
