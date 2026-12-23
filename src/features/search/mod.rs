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
use std::time::{Duration, Instant};
use std::process::Command;
use std::ptr;
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSColor, NSFont, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSTextField, NSView,
    NSWorkspace,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSUserDefaults};

use crate::core::config::SearchCats;
use crate::features::apps::token_score;
use crate::features::commands::{CmdKind, CustomCommand};
use crate::core::controller::SpotController;
use crate::core::panel::{RowKind, ROW_H, ROW_W};

/// Typed system commands shown as result rows (shutdown / sleep /
/// dark-mode toggle). Matched by exact keyword or a prefix of it, so
/// they only ever appear once the user has (nearly) typed the word.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SystemAction {
    Shutdown,
    Restart,
    Sleep,
    ToggleDarkMode,
    Bluetooth,
    Wifi,
    Mute,
}

fn system_action_for(q: &str) -> Option<SystemAction> {
    // Normalized query: trimmed, lowercased, single spaces.
    let is_kw = |kw: &str| q == kw || (q.chars().count() >= 3 && kw.starts_with(q));
    if is_kw("shutdown") || is_kw("shut down") {
        Some(SystemAction::Shutdown)
    } else if is_kw("restart") || is_kw("reboot") {
        Some(SystemAction::Restart)
    } else if is_kw("sleep") {
        Some(SystemAction::Sleep)
    } else if is_kw("dark")
        || is_kw("dark mode")
        || is_kw("light")
        || is_kw("light mode")
        || is_kw("toggle dark mode")
    {
        Some(SystemAction::ToggleDarkMode)
    } else if is_kw("bluetooth") || is_kw("bluethoot") || is_kw("blue tooth") {
        Some(SystemAction::Bluetooth)
    } else if is_kw("wifi") || is_kw("wi-fi") || is_kw("wi fi") || is_kw("wireless") {
        Some(SystemAction::Wifi)
    } else if is_kw("mute") || is_kw("unmute") || is_kw("volume") || is_kw("sound") {
        Some(SystemAction::Mute)
    } else {
        None
    }
}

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
    System(SystemAction),
    Custom {
        name: String,
        kind: CmdKind,
        target: String,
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
pub(crate) fn sync_extras(
    query: &str,
    cats: &SearchCats,
    commands: &[CustomCommand],
) -> Vec<SearchResult> {
    let q = query.trim();
    let mut out = Vec::new();
    {
        let normalized: String = q.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(action) = system_action_for(&normalized) {
            let enabled = match action {
                SystemAction::Shutdown => cats.shutdown,
                SystemAction::Restart => cats.restart,
                SystemAction::Sleep => cats.sleep,
                SystemAction::ToggleDarkMode => cats.darkmode,
                SystemAction::Bluetooth => cats.bluetooth,
                SystemAction::Wifi => cats.wifi,
                SystemAction::Mute => cats.mute,
            };
            if enabled {
                out.push(SearchResult::System(action));
            }
        }
        // Custom commands sit with system actions at the top.
        let tokens: Vec<String> = normalized.split_whitespace().map(str::to_owned).collect();
        if !tokens.is_empty() {
            let mut pushed = 0;
            for c in commands {
                let lower = c.name.to_lowercase();
                if tokens.iter().all(|tok| token_score(tok, &lower).is_some()) {
                    out.push(SearchResult::Custom {
                        name: c.name.clone(),
                        kind: c.kind,
                        target: c.target.clone(),
                    });
                    pushed += 1;
                    if pushed >= 5 {
                        break;
                    }
                }
            }
        }
    }
    if cats.websites && q.chars().count() >= 2 {
        out.push(SearchResult::Web {
            query: q.to_string(),
        });
    }
    out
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
            SearchResult::Web { .. } | SearchResult::System(_) | SearchResult::Custom { .. } => {
                i32::MIN
            }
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
        let sys_off = self.top_row_count();
        let total = sys_off + apps_len + calc_off + ordered.len();
        if total > 0 {
            let mut target: Option<usize> = None;
            if let Some(p) = &selected_path {
                if let Some(pos) = ordered
                    .iter()
                    .position(|r| matches!(r, SearchResult::File { path, .. } if path == p))
                {
                    target = Some(sys_off + apps_len + calc_off + pos);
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
            SearchResult::System(action) => {
                self.hide_and_clear_query();
                run_system_action(*action);
            }
            SearchResult::Custom {
                name,
                kind,
                target,
            } => {
                self.hide_and_clear_query();
                crate::features::commands::run_target(&CustomCommand {
                    name: name.clone(),
                    kind: *kind,
                    target: target.clone(),
                    hotkey: None,
                });
            }
        }
    }
}

/// Live state of the toggleable system features, shown in their
/// result rows ("Currently On/Off…"). Each feature is read and
/// cached separately (3 s) and only when its own row is rendered:
/// reading Wi-Fi/mute state must never touch Bluetooth, whose TCC
/// check hard-aborts the process when permission is absent/denied.
static BT_STATE: Mutex<Option<(Instant, Option<bool>)>> = Mutex::new(None);
static WIFI_STATE: Mutex<Option<(Instant, Option<bool>)>> = Mutex::new(None);
static VOLUME_STATE: Mutex<Option<(Instant, Option<(bool, i32)>)>> = Mutex::new(None);

fn bt_state_cached() -> Option<bool> {
    if let Ok(mut slot) = BT_STATE.lock() {
        if let Some((at, v)) = &*slot {
            if at.elapsed() < Duration::from_secs(3) {
                return *v;
            }
        }
        let v = bt_power();
        *slot = Some((Instant::now(), v));
        v
    } else {
        bt_power()
    }
}

fn wifi_state_cached() -> Option<bool> {
    if let Ok(mut slot) = WIFI_STATE.lock() {
        if let Some((at, v)) = &*slot {
            if at.elapsed() < Duration::from_secs(3) {
                return *v;
            }
        }
        let v = wifi_power(&wifi_device());
        *slot = Some((Instant::now(), v));
        v
    } else {
        wifi_power(&wifi_device())
    }
}

fn volume_state_cached() -> Option<(bool, i32)> {
    if let Ok(mut slot) = VOLUME_STATE.lock() {
        if let Some((at, v)) = &*slot {
            if at.elapsed() < Duration::from_secs(3) {
                return *v;
            }
        }
        let v = run_out("/usr/bin/osascript", &["-e", "get volume settings"]).and_then(|out| {
            let vol = out
                .split("output volume:")
                .nth(1)
                .and_then(|rest| rest.trim_start().split(',').next())
                .and_then(|n| n.trim().parse::<i32>().ok())?;
            Some((out.contains("output muted:true"), vol))
        });
        *slot = Some((Instant::now(), v));
        v
    } else {
        None
    }
}

fn run_out(program: &str, args: &[&str]) -> Option<String> {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

fn wifi_device() -> String {
    if let Some(out) = run_out("/usr/sbin/networksetup", &["-listallhardwareports"]) {
        let mut lines = out.lines();
        while let Some(line) = lines.next() {
            if line.trim() == "Hardware Port: Wi-Fi" {
                if let Some(dev) = lines.next() {
                    if let Some(dev) = dev.trim().strip_prefix("Device: ") {
                        return dev.trim().to_string();
                    }
                }
            }
        }
    }
    "en0".to_string()
}

fn wifi_power(device: &str) -> Option<bool> {
    let out = run_out("/usr/sbin/networksetup", &["-getairportpower", device])?;
    if out.contains(": On") {
        Some(true)
    } else if out.contains(": Off") {
        Some(false)
    } else {
        None
    }
}

extern "C" {
    fn dlopen(filename: *const std::ffi::c_char, flag: i32) -> *mut std::ffi::c_void;
}

fn bt_controller() -> Option<Retained<AnyObject>> {
    let path =
        std::ffi::CString::new("/System/Library/Frameworks/IOBluetooth.framework/IOBluetooth")
            .ok()?;
    unsafe {
        dlopen(path.as_ptr(), 1); // RTLD_LAZY
    }
    let cls = AnyClass::get(c"IOBluetoothHostController")?;
    let inst: Retained<AnyObject> = unsafe { msg_send![cls, defaultController] };
    Some(inst)
}

fn bt_power() -> Option<bool> {
    let inst = bt_controller()?;
    // This method's runtime encoding is 'i' (int), not BOOL — the
    // other widths panic under debug msg_send checks.
    let on: i32 = unsafe { msg_send![&*inst, powerState] };
    Some(on != 0)
}

fn bt_set_power(on: bool) {
    if let Some(inst) = bt_controller() {
        let _: () = unsafe { msg_send![&*inst, setPowerState: i32::from(on)] };
    }
}

/// Fire a typed system command. Shutdown/sleep go through System
/// Events (the standard per-user path, with the usual system
/// save/confirmation prompts); the dark-mode toggle runs the user's
/// own ~/toggle_dark_mode.sh when present (it also restyles the
/// Terminal profile), falling back to a bare appearance toggle.
fn run_system_action(action: SystemAction) {
    let osascript = |script: &str| {
        let _ = Command::new("/usr/bin/osascript")
            .args(["-e", script])
            .spawn();
    };
    match action {
        SystemAction::Shutdown => osascript("tell application \"System Events\" to shut down"),
        SystemAction::Restart => osascript("tell application \"System Events\" to restart"),
        SystemAction::Sleep => osascript("tell application \"System Events\" to sleep"),
        SystemAction::Bluetooth => {
            if let Some(on) = bt_power() {
                bt_set_power(!on);
            }
        }
        SystemAction::Wifi => {
            let dev = wifi_device();
            if let Some(on) = wifi_power(&dev) {
                let _ = Command::new("/usr/sbin/networksetup")
                    .args(["-setairportpower", &dev, if on { "off" } else { "on" }])
                    .spawn();
            }
        }
        SystemAction::Mute => {
            let _ = Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    "if output muted of (get volume settings) then",
                    "-e",
                    "set volume without output muted",
                    "-e",
                    "else",
                    "-e",
                    "set volume with output muted",
                    "-e",
                    "end if",
                ])
                .spawn();
        }
        SystemAction::ToggleDarkMode => {
            let script = std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join("toggle_dark_mode.sh"))
                .filter(|p| p.is_file());
            match script {
                Some(path) => {
                    let _ = Command::new("/bin/bash").arg(&path).spawn();
                }
                None => osascript(
                    "tell application \"System Events\" to tell appearance preferences to set dark mode to not dark mode",
                ),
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
        SearchResult::System(action) => {
            // Toggleable actions report their current state in the
            // subtitle ("Currently On — press Enter to turn off").
            let (icon, title, subtitle): (&str, String, String) = match action {
                SystemAction::Shutdown => (
                    "power",
                    "Shut Down".to_string(),
                    "Shut down this Mac".to_string(),
                ),
                SystemAction::Restart => (
                    "arrow.clockwise",
                    "Restart".to_string(),
                    "Restart this Mac".to_string(),
                ),
                SystemAction::Sleep => (
                    "moon.zzz",
                    "Sleep".to_string(),
                    "Put this Mac to sleep".to_string(),
                ),
                SystemAction::ToggleDarkMode => {
                    let dark = NSUserDefaults::standardUserDefaults()
                        .stringForKey(&NSString::from_str("AppleInterfaceStyle"))
                        .map(|s| s.to_string() == "Dark")
                        .unwrap_or(false);
                    let (cur, other) = if dark {
                        ("Dark", "Light")
                    } else {
                        ("Light", "Dark")
                    };
                    (
                        "circle.lefthalf.filled",
                        "Dark Mode".to_string(),
                        format!("Currently {cur} Mode — press Enter to switch to {other} Mode"),
                    )
                }
                SystemAction::Bluetooth => {
                    let sub = match bt_state_cached() {
                        Some(true) => "Currently On — press Enter to turn off",
                        Some(false) => "Currently Off — press Enter to turn on",
                        None => "Press Enter to toggle Bluetooth",
                    };
                    ("bluetooth", "Bluetooth".to_string(), sub.to_string())
                }
                SystemAction::Wifi => {
                    let sub = match wifi_state_cached() {
                        Some(true) => "Currently On — press Enter to turn off",
                        Some(false) => "Currently Off — press Enter to turn on",
                        None => "Press Enter to toggle Wi-Fi",
                    };
                    ("wifi", "Wi-Fi".to_string(), sub.to_string())
                }
                SystemAction::Mute => match volume_state_cached() {
                    Some((true, vol)) => (
                        "speaker.slash",
                        "Unmute".to_string(),
                        format!("Currently muted · volume {vol}%"),
                    ),
                    Some((false, vol)) => (
                        "speaker.wave.2",
                        "Mute".to_string(),
                        format!("Currently unmuted · volume {vol}% — press Enter to mute"),
                    ),
                    None => (
                        "speaker.wave.2",
                        "Mute".to_string(),
                        "Press Enter to toggle mute".to_string(),
                    ),
                },
            };
            (symbol(icon), title, subtitle, None)
        }
        SearchResult::Custom {
            name, kind, target,
        } => {
            let (icon, subtitle): (Option<Retained<NSImage>>, String) = match kind {
                CmdKind::Website => (symbol("globe"), target.clone()),
                CmdKind::File => {
                    let path = crate::features::commands::expand_home(target);
                    (
                        Some(NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(
                            &path.to_string_lossy(),
                        ))),
                        display_path(&path),
                    )
                }
                CmdKind::Script => (
                    symbol("chevron.left.forwardslash.chevron.right"),
                    display_path(&crate::features::commands::expand_home(target)),
                ),
            };
            (icon, name.clone(), subtitle, None)
        }
    };

    if let Some(img) = icon_image {
        let icon_view = unsafe {
            NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                NSRect::new(NSPoint::new(18.0 + crate::core::panel::ROW_SHIFT, 8.0), NSSize::new(32.0, 32.0)),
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
        NSPoint::new(64.0 + crate::core::panel::ROW_SHIFT, ROW_H - 22.0),
        NSSize::new(ROW_W - 70.0, 18.0),
    ));
    main_label.setFont(Some(&NSFont::systemFontOfSize(14.5)));
    main_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    unsafe { view.addSubview(&main_label) };

    if !subtitle.is_empty() {
        let sub_label = NSTextField::labelWithString(&NSString::from_str(&subtitle), mtm);
        sub_label.setFrame(NSRect::new(
            NSPoint::new(64.0 + crate::core::panel::ROW_SHIFT, 8.0),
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
