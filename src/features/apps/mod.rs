pub(crate) const MAX_ROWS: usize = 8;

// Application discovery: scan .app bundles and fuzzy-filter them.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};


pub(crate) struct AppEntry {
    pub(crate) name: String,
    pub(crate) lower: String,
    pub(crate) path: PathBuf,
    pub(crate) subtitle: String,
}

pub(crate) fn scan_apps() -> Vec<AppEntry> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }
    for root in &roots {
        visit(root, 0, &mut out, &mut seen);
    }
    out.sort_by(|a, b| a.lower.cmp(&b.lower));
    out
}

fn visit(dir: &Path, depth: u32, out: &mut Vec<AppEntry>, seen: &mut HashSet<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        if fname.starts_with('.') {
            continue;
        }
        if path.extension().map(|e| e == "app").unwrap_or(false) {
            if !path.is_dir() || fname == "Spotlele.app" {
                continue;
            }
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(canon) {
                continue;
            }
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or(fname);
            let subtitle = path
                .parent()
                .and_then(|p| p.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let lower = name.to_lowercase();
            out.push(AppEntry {
                name,
                lower,
                path,
                subtitle,
            });
        } else if depth < 2 && path.is_dir() {
            visit(&path, depth + 1, out, seen);
        }
    }
}

/// Score one query token against a lowercase app name.
pub(crate) fn token_score(token: &str, name: &str) -> Option<i32> {
    if name.starts_with(token) {
        return Some(1000 - name.len() as i32);
    }
    // Word-boundary prefix, e.g. query "bro" in "brave browser".
    let mut start: Option<usize> = None;
    for (i, c) in name.char_indices().chain(std::iter::once((name.len(), ' '))) {
        if c.is_alphanumeric() {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(s) = start.take() {
            if name[s..i].starts_with(token) {
                return Some(800 - s as i32);
            }
        }
    }
    if let Some(pos) = name.find(token) {
        return Some(600 - pos as i32);
    }
    // Subsequence (fuzzy), e.g. query "sf" in "safari".
    let mut it = token.chars().peekable();
    let mut first = 0usize;
    let mut last = 0usize;
    for (i, c) in name.char_indices() {
        if it.peek() == Some(&c) {
            it.next();
            if first == 0 && last == 0 {
                first = i;
            }
            last = i;
            if it.peek().is_none() {
                break;
            }
        }
    }
    if it.peek().is_none() {
        Some(300 - (last - first) as i32)
    } else {
        None
    }
}

pub(crate) fn filter_apps(apps: &[AppEntry], query: &str) -> Vec<usize> {
    let tokens: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if tokens.is_empty() {
        return (0..apps.len().min(MAX_ROWS)).collect();
    }
    let mut scored: Vec<(i32, usize)> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, app)| {
            let mut sum = 0i32;
            for t in &tokens {
                sum += token_score(t, &app.lower)?;
            }
            Some((sum, i))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| apps[a.1].lower.cmp(&apps[b.1].lower))
    });
    scored.truncate(MAX_ROWS);
    scored.into_iter().map(|(_, i)| i).collect()
}

// ---------------------------------------------------------------------------
