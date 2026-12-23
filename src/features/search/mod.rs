//! Extra search categories beyond Applications: Documents, Media,
//! Pictures, Folders (via the system Spotlight index) and Websites.
//!
//! Everything is on-demand and index-free: file results come from a
//! single `mdfind` round-trip on a background thread, classified
//! client-side by extension. Nothing is scanned, watched, or stored.

pub mod files;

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
use crate::core::panel::{ROW_H, WIDTH};

#[derive(Clone)]
pub(crate) enum SearchResult {
    File {
        path: PathBuf,
        category: &'static str,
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

/// Synchronous categories (cheap, main thread): only Websites remains.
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

/// Run the file search on a background thread and deliver results back on
/// the main thread. Debounced: only the latest generation actually runs.
pub(crate) fn spawn_worker(ctrl_ptr: usize, gen: u64, query: String, cats: SearchCats) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(60));
        if SEARCH_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen {
            return;
        }
        let out = files::search_files(&query, &cats);
        if let Ok(mut slot) = PENDING.lock() {
            *slot = Some((gen, out));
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

impl SpotController {
    /// Main-thread delivery of background file results (see spawn_worker).
    pub(crate) fn file_search_done(&self) {
        let pending = PENDING.lock().ok().and_then(|mut g| g.take());
        let Some((gen, results)) = pending else { return };
        let ivars = self.ivars();
        if gen != ivars.search_gen.get() || ivars.mode.get() != crate::core::panel::Mode::Apps {
            return;
        }
        let app_paths: HashSet<PathBuf> =
            ivars.apps.borrow().iter().map(|a| a.path.clone()).collect();
        let mut extras = ivars.extras.borrow_mut();
        let mut seen: HashSet<PathBuf> = extras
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
            extras.push(r);
        }
        drop(extras);
        self.table().reloadData();
        if self.table().selectedRow() < 0 {
            self.select_row(0);
        }
        self.resize_panel();
    }

    pub(crate) fn activate_extra(&self, extra: &SearchResult) {
        match extra {
            SearchResult::File { path, .. } => {
                self.hide_panel();
                let _ = Command::new("/usr/bin/open").arg(path).spawn();
            }
            SearchResult::Web { query } => {
                self.hide_panel();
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
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH - 20.0, ROW_H)),
        )
    };
    let (icon_image, title, subtitle): (Option<Retained<NSImage>>, String, String) = match extra {
        SearchResult::File { path, .. } => {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            let parent = path
                .parent()
                .map(display_path)
                .unwrap_or_default();
            (
                Some(NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(
                    &path.to_string_lossy(),
                ))),
                name,
                parent,
            )
        }
        SearchResult::Web { query } => (
            symbol("globe"),
            format!("Search the web for “{query}”"),
            "Google".to_string(),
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
    }

    let main_label = NSTextField::labelWithString(&NSString::from_str(&title), mtm);
    main_label.setFrame(NSRect::new(
        NSPoint::new(58.0, ROW_H - 22.0),
        NSSize::new(WIDTH - 90.0, 18.0),
    ));
    main_label.setFont(Some(&NSFont::systemFontOfSize(14.5)));
    main_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    unsafe { view.addSubview(&main_label) };

    if !subtitle.is_empty() {
        let sub_label = NSTextField::labelWithString(&NSString::from_str(&subtitle), mtm);
        sub_label.setFrame(NSRect::new(
            NSPoint::new(58.0, 8.0),
            NSSize::new(WIDTH - 90.0, 18.0),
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
