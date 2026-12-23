//! Extra search categories beyond Applications: Documents, Media,
//! Pictures, Folders and Websites.
//!
//! File results primarily come from the synchronous in-memory
//! filename index (see `files::instant_search`); `mdfind` runs only
//! as a debounced async complement (see `files::search_files`) and
//! its results are merged without disturbing instant hits.

pub mod files;
pub mod thumbnail;

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Command;
use std::ptr;
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSColor, NSFont, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSTextField, NSView,
    NSWorkspace,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use crate::core::config::SearchCats;
use crate::core::controller::SpotController;
use crate::core::panel::{RowKind, ROW_H, ROW_W};

#[derive(Clone)]
pub(crate) enum SearchResult {
    File {
        path: PathBuf,
        category: &'static str,
        /// Ranking score from instant/mdfind filtering (higher wins).
        score: i32,
    },
    Web {
        query: String,
    },
}

/// Worker-to-main-thread handoff: (generation, file results).
static PENDING: Mutex<Option<(u64, Vec<SearchResult>)>> = Mutex::new(None);

/// Latest search generation (set on the main thread per keystroke);
/// workers compare after a short debounce and abort if superseded.
pub(crate) static SEARCH_GEN: AtomicU64 = AtomicU64::new(0);

/// Synchronous web row (cheap, main thread). File results are
    /// produced separately by `files::instant_search` in the same
    /// apply_filter pass.
pub(crate) fn sync_extras(query: &str, cats: &SearchCats) -> Vec<SearchResult> {
    let q = query.trim();
    if cats.websites && q.chars().count() >= 2 {
        vec![SearchResult::Web {
            query: q.to_string(),
        }]
    } else {
        Vec::new()
    }
}

/// Run the mdfind complement on a background thread and deliver
/// results back on the main thread. Debounced 150 ms: only the latest
/// generation actually runs mdfind, and any already-running child is
/// killed (via `files::kill_active_mdfind` on the main thread and the
/// generation checks inside `search_files`) when superseded.
pub(crate) fn spawn_worker(
    ctrl_ptr: usize,
    gen: u64,
    query: String,
    cats: SearchCats,
    instant_count: usize,
) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        if SEARCH_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen {
            return;
        }
        let out = files::search_files(&query, &cats, gen, instant_count);
        if SEARCH_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen {
            return;
        }
        if let Ok(mut slot) = PENDING.lock() {
            // Re-check under the lock: a stale worker must never
            // overwrite a newer worker's pending results.
            if SEARCH_GEN.load(std::sync::atomic::Ordering::SeqCst) == gen {
                *slot = Some((gen, out));
            }
        }
        let ctrl = unsafe { &*(ctrl_ptr as *const AnyObject) };
        unsafe {
            let _: () = msg_send![ctrl,
                performSelectorOnMainThread: sel!(fileSearchDone:),
                withObject: ptr::null::<AnyObject>(),
                waitUntilDone: false];
        }
    });
}

pub(crate) fn url_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Invalidate any in-flight file search: bump the generation (late
/// worker results are dropped) and signal-kill the active mdfind.
/// Called when the panel hides, the mode switches, or results are
/// otherwise superseded outside of apply_filter's per-keystroke bump.
pub(crate) fn invalidate_file_search(ctrl: &SpotController) {
    let ivars = ctrl.ivars();
    let gen = ivars.search_gen.get() + 1;
    ivars.search_gen.set(gen);
    SEARCH_GEN.store(gen, std::sync::atomic::Ordering::SeqCst);
    files::kill_active_mdfind();
}

impl SpotController {
    /// Main-thread delivery of background mdfind results (see
    /// spawn_worker). Merges into the instant results already shown:
    /// deduplicated by path, re-ranked by score within each category
    /// and cut to 5 per category, so a stronger instant hit is never
    /// displaced by a weaker worker hit. The user's selection is
    /// restored by item identity when it pointed at a file row, so
    /// late worker results never reset it to the top.
    pub(crate) fn file_search_done(&self) {
        let pending = PENDING.lock().ok().and_then(|mut g| g.take());
        let Some((gen, results)) = pending else {
            return;
        };
        let ivars = self.ivars();
        if gen != ivars.search_gen.get() || ivars.mode.get() != crate::core::panel::Mode::Apps {
            return;
        }
        let sel_before = self.table().selectedRow();
        let selected_path = if sel_before >= 0 {
            match self.row_kind(sel_before as usize) {
                Some(RowKind::Extra(SearchResult::File { path, .. })) => Some(path),
                _ => None,
            }
        } else {
            None
        };

        let app_paths: HashSet<PathBuf> =
            ivars.apps.borrow().iter().map(|a| a.path.clone()).collect();
        // Instant results already on screen come first and win dedup.
        let mut combined: Vec<SearchResult> = ivars.extras.borrow().clone();
        let mut seen: HashSet<PathBuf> = combined
            .iter()
            .filter_map(|r| match r {
                SearchResult::File { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect();
        for r in results {
            let SearchResult::File { path, .. } = &r else {
                continue;
            };
            if app_paths.contains(path) || seen.contains(path) {
                continue;
            }
            seen.insert(path.clone());
            combined.push(r);
        }

        let score_of = |r: &SearchResult| match r {
            SearchResult::File { score, .. } => *score,
            SearchResult::Web { .. } => i32::MIN,
        };
        let mut merged: Vec<SearchResult> = Vec::new();
        for cat in ["documents", "media", "pictures", "folders"] {
            let mut bucket: Vec<SearchResult> = combined
                .iter()
                .filter(|r| matches!(r, SearchResult::File { category, .. } if *category == cat))
                .cloned()
                .collect();
            // Stable sort: equal scores keep instant-before-worker order.
            bucket.sort_by(|a, b| score_of(b).cmp(&score_of(a)));
            bucket.truncate(5);
            merged.extend(bucket);
        }
        *ivars.extras.borrow_mut() = merged;

        self.table().reloadData();
        let apps_len = ivars.results.borrow().len();
        let calc_off = if ivars.calc_result.get().is_some() {
            1usize
        } else {
            0
        };
        let ordered = self.ordered_extras();
        let total = apps_len + calc_off + ordered.len();
        if total > 0 {
            let mut target: Option<usize> = None;
            if let Some(p) = &selected_path {
                if let Some(pos) = ordered
                    .iter()
                    .position(|r| matches!(r, SearchResult::File { path, .. } if path == p))
                {
                    target = Some(apps_len + calc_off + pos);
                }
            }
            let target = target.unwrap_or_else(|| {
                if sel_before >= 0 {
                    (sel_before as usize).min(total - 1)
                } else {
                    0
                }
            });
            self.select_row(target);
        }
        self.resize_panel();
    }

    pub(crate) fn activate_extra(&self, extra: &SearchResult) {
        match extra {
            SearchResult::File { path, .. } => {
                self.hide_and_clear_query();
                let _ = Command::new("/usr/bin/open").arg(path).spawn();
            }
            SearchResult::Web { query } => {
                self.hide_and_clear_query();
                let _ = Command::new("/usr/bin/open")
                    .arg(format!(
                        "https://www.google.com/search?q={}",
                        url_escape(query)
                    ))
                    .spawn();
            }
        }
    }
}

/// Render one extra (non-app) result row.
pub(crate) fn make_extra_row(
    ctrl: &SpotController,
    extra: &SearchResult,
) -> Option<Retained<NSView>> {
    let mtm = ctrl.mtm();
    let view = unsafe {
        NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(ROW_W, ROW_H)),
        )
    };
    let (icon_image, title, subtitle, preview_path): (
        Option<Retained<NSImage>>,
        String,
        String,
        Option<PathBuf>,
    ) = match extra {
        SearchResult::File {
            path, category, ..
        } => {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            let parent = path.parent().map(display_path).unwrap_or_default();
            (
                Some(
                    NSWorkspace::sharedWorkspace()
                        .iconForFile(&NSString::from_str(&path.to_string_lossy())),
                ),
                name,
                parent,
                // Folder rows keep their folder icon; file rows get an
                // async QuickLook preview swapped in when ready.
                (*category != "folders").then(|| path.clone()),
            )
        }
        SearchResult::Web { query } => (
            symbol("globe"),
            format!("Search the web for “{query}”"),
            "Google".to_string(),
            None,
        ),
    };

    if let Some(img) = icon_image {
        let icon_view = unsafe {
            NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(32.0, 32.0)),
            )
        };
        icon_view.setImage(Some(&img));
        icon_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        unsafe { view.addSubview(&icon_view) };
        if let Some(path) = &preview_path {
            thumbnail::request_preview(ctrl, path, &icon_view);
        }
    }

    let main_label = NSTextField::labelWithString(&NSString::from_str(&title), mtm);
    main_label.setFrame(NSRect::new(
        NSPoint::new(58.0, ROW_H - 22.0),
        NSSize::new(ROW_W - 70.0, 18.0),
    ));
    main_label.setFont(Some(&NSFont::systemFontOfSize(14.5)));
    main_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    unsafe { view.addSubview(&main_label) };

    if !subtitle.is_empty() {
        let sub_label = NSTextField::labelWithString(&NSString::from_str(&subtitle), mtm);
        sub_label.setFrame(NSRect::new(
            NSPoint::new(58.0, 8.0),
            NSSize::new(ROW_W - 70.0, 18.0),
        ));
        sub_label.setFont(Some(&NSFont::systemFontOfSize(11.5)));
        sub_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
        sub_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        unsafe { view.addSubview(&sub_label) };
    }
    Some(view)
}

fn symbol(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
}

pub(crate) fn display_path(p: &std::path::Path) -> String {
    let s = p.to_string_lossy();
    if let Some(home) = std::env::var_os("HOME") {
        let home_s = home.to_string_lossy();
        if let Some(rest) = s.strip_prefix(&*home_s) {
            return format!("~{rest}");
        }
    }
    s.into_owned()
}
