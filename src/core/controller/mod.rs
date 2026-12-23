//! App controller: shared state (ivars) and the thin delegate glue that
//! forwards AppKit callbacks to the feature modules.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::env;
use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::ptr;
use std::sync::atomic::Ordering;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationDelegate, NSButton, NSImage, NSImageView,
    NSMenu, NSMenuDelegate, NSMenuItem, NSPasteboard, NSPasteboardWriting, NSSearchField,
    NSScrollView,
    NSStatusItem, NSTableColumn, NSTableView,
    NSTableViewDataSource, NSTableViewDelegate, NSTextField, NSTextFieldDelegate, NSView,
    NSWindow, NSWindowDelegate, NSControlTextEditingDelegate, NSSearchFieldDelegate,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSInteger, NSNotification, NSObject, NSObjectProtocol,
    NSNumber, NSString, NSTimer, NSURL, NSUserDefaults,
};
use objc2_quick_look_ui::{
    QLPreviewItem, QLPreviewPanel, QLPreviewPanelDataSource,
};

use crate::core::config::{
    load_shortcuts, save_shortcut, SearchCats, Shortcuts, SEARCH_CAT_DEFS, SYSTEM_ACTION_DEFS,
};
use crate::core::input::{
    ax_trusted, install_tap, post_paste, prompt_ax_permission, PASTE_GUARD,
};
use crate::core::panel::{Mode, RowKind, SpotPanel};
use crate::core::settings::set_launch_at_login;
use crate::features::apps::AppEntry;
use crate::features::clipboard::{ClipEntry, CLIP_EXPANDED_H};
use crate::features::emoji::{EmojiRow, EMOJI_HEADER_H, EMOJI_ROW_H};
use crate::features::search::SearchResult;

mod ivars;

pub(crate) use ivars::SpotControllerIvars;


define_class!(
    // SAFETY:
    // - NSObject has no subclassing requirements.
    // - MainThreadOnly: all AppKit work happens on the main thread.
    // - SpotController does not implement Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = SpotControllerIvars]
    pub(crate) struct SpotController;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for SpotController {}

    // SAFETY: NSApplicationDelegate has no safety requirements.
    unsafe impl NSApplicationDelegate for SpotController {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            let mtm = self.mtm();
            *self.ivars().shortcuts.borrow_mut() = load_shortcuts();
            let appearance = NSUserDefaults::standardUserDefaults()
                .integerForKey(ns_string!("appearance"));
            self.ivars().appearance.set(appearance as i32);
            *self.ivars().search_cats.borrow_mut() = SearchCats::load();
            self.load_emoji_recents();
            self.load_custom_commands();
            let paused = NSUserDefaults::standardUserDefaults()
                .boolForKey(&NSString::from_str("clipboard.paused"));
            self.ivars().clip_paused.set(paused);
            self.build_ui(mtm);
            if ax_trusted() {
                install_tap(self);
            } else if env::var_os("SPOTLELE_SHOW").is_none() {
                prompt_ax_permission();
            }
            if env::var_os("SPOTLELE_SHOW").is_some() {
                unsafe {
                    let _: () = msg_send![self,
                        performSelector: sel!(showFromEnv:),
                        withObject: ptr::null::<AnyObject>(),
                        afterDelay: 0.4f64];
                };
            }
            if env::var_os("SPOTLELE_SETTINGS").is_some() {
                unsafe {
                    let _: () = msg_send![self,
                        performSelector: sel!(openSettings:),
                        withObject: ptr::null::<AnyObject>(),
                        afterDelay: 0.4f64];
                };
            }
        }
    }

    // SAFETY: NSWindowDelegate has no safety requirements.
    unsafe impl NSWindowDelegate for SpotController {
        #[unsafe(method(windowDidResignKey:))]
        fn windowDidResignKey(&self, notification: &NSNotification) {
            // Only the search panel auto-hides on resign-key (the Settings
            // window must not trigger this).
            let is_panel = match (self.ivars().panel.get(), notification.object()) {
                (Some(panel), Some(obj)) => {
                    Retained::as_ptr(&obj) as *const c_void
                        == &**panel as *const SpotPanel as *const c_void
                }
                _ => false,
            };
            // Resigning key because our QLPreviewPanel just took key
            // (flag set in toggle_preview right before makeKey) must
            // not hide the search panel behind it. The flag is
            // consumed once; a later resign (user switching apps)
            // hides panel + preview as before.
            if is_panel && self.ivars().preview_expect_resign.get() {
                self.ivars().preview_expect_resign.set(false);
                return;
            }
            if is_panel && self.ivars().visible.get() {
                self.hide_panel();
            }
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            // NOTE: QLPreviewPanel also posts willClose for its internal
            // content windows while opening/reloading — clearing the
            // preview item here would empty a just-opened preview.
            // Stale items (panel closed via its own Esc/close) are
            // detected by visibility checks in toggle_preview instead.
            if self.ivars().recording.get().is_some() {
                self.ivars().recording.set(None);
                self.refresh_shortcut_buttons();
            }
        }
    }

    // SAFETY: NSControlTextEditingDelegate has no safety requirements.
    unsafe impl NSControlTextEditingDelegate for SpotController {
        #[unsafe(method(controlTextDidChange:))]
        fn controlTextDidChange(&self, obj: &NSNotification) {
            let is_settings_search = match (self.ivars().settings_search.get(), obj.object()) {
                (Some(field), Some(o)) => {
                    Retained::as_ptr(&o) as *const c_void
                        == &**field as *const NSSearchField as *const c_void
                }
                _ => false,
            };
            if is_settings_search {
                self.settings_search_changed();
            } else {
                self.apply_filter();
            }
        }
    }

    // SAFETY: NSTextFieldDelegate has no safety requirements.
    unsafe impl NSTextFieldDelegate for SpotController {}

    // SAFETY: NSSearchFieldDelegate has no safety requirements.
    unsafe impl NSSearchFieldDelegate for SpotController {}

    // SAFETY: NSTableViewDataSource has no safety requirements.
    unsafe impl NSTableViewDataSource for SpotController {
        #[unsafe(method_id(tableView:pasteboardWriterForRow:))]
        fn tableView_pasteboardWriterForRow(
            &self,
            _table_view: &NSTableView,
            row: NSInteger,
        ) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            self.pasteboard_writer_for_row(row)
        }

        #[unsafe(method(numberOfRowsInTableView:))]
        fn numberOfRowsInTableView(&self, table_view: &NSTableView) -> NSInteger {
            let ivars = self.ivars();
            if ivars.cmd_table.get().map(|t| std::ptr::eq(table_view, &**t)).unwrap_or(false) {
                return ivars.custom_commands.borrow().len() as NSInteger;
            }
            match ivars.mode.get() {
                Mode::Apps => {
                    let calc = if ivars.calc_result.get().is_some() { 1 } else { 0 };
                    (ivars.results.borrow().len()
                        + calc
                        + ivars.extras.borrow().len()
                        + ivars.sync_extras.borrow().len()) as NSInteger
                }
                Mode::Clipboard => ivars.results.borrow().len() as NSInteger,
                Mode::Emoji => ivars.emoji_rows.borrow().len() as NSInteger,
            }
        }
    }

    // SAFETY: NSTableViewDelegate has no safety requirements.
    unsafe impl NSTableViewDelegate for SpotController {
        #[unsafe(method(tableView:heightOfRow:))]
        fn tableView_heightOfRow(&self, table_view: &NSTableView, row: NSInteger) -> f64 {
            let ivars = self.ivars();
            if ivars.cmd_table.get().map(|t| std::ptr::eq(table_view, &**t)).unwrap_or(false) {
                return 28.0;
            }
            if ivars.mode.get() == Mode::Emoji {
                return match ivars.emoji_rows.borrow().get(row as usize) {
                    Some(EmojiRow::Header(_)) => EMOJI_HEADER_H,
                    _ => EMOJI_ROW_H,
                };
            }
            // Selected clipboard image rows expand to a preview.
            if ivars.mode.get() == Mode::Clipboard
                && row == self.table().selectedRow()
                && self.selected_clip_is_image()
            {
                return CLIP_EXPANDED_H;
            }
            table_view.rowHeight()
        }

        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn tableView_viewForTableColumn_row(
            &self,
            table_view: &NSTableView,
            table_column: Option<&NSTableColumn>,
            row: NSInteger,
        ) -> Option<Retained<NSView>> {
            if self.ivars().cmd_table.get().map(|t| std::ptr::eq(table_view, &**t)).unwrap_or(false) {
                crate::features::commands::make_command_row(self, row, table_column)
            } else {
                match self.ivars().mode.get() {
                    Mode::Apps => crate::core::panel::make_apps_row(self, row),
                    Mode::Clipboard => crate::features::clipboard::make_clipboard_row(self, row),
                    Mode::Emoji => crate::features::emoji::make_emoji_row(self, row),
                }
            }
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn table_selection_did_change(&self, notification: &NSNotification) {
            let is_cmd_table = match (self.ivars().cmd_table.get(), notification.object()) {
                (Some(table), Some(obj)) => {
                    Retained::as_ptr(&obj) as *const c_void
                        == &**table as *const NSTableView as *const c_void
                }
                _ => false,
            };
            if is_cmd_table {
                self.cmd_load_editor_from_selection();
            }
        }
    }

    // SAFETY: NSMenuDelegate has no safety requirements.
    unsafe impl NSMenuDelegate for SpotController {
        #[unsafe(method(menuWillOpen:))]
        fn menuWillOpen(&self, menu: &NSMenu) {
            self.ivars().menu_tracking.set(true);
            // Status-bar menu: refresh its Memory Usage submenu and
            // leave the context-menu logic below untouched.
            if let Some(status_menu) = self.ivars().status_menu.get() {
                if std::ptr::eq(menu, &**status_menu) {
                    self.rebuild_memory_submenu();
                    self.rebuild_ports_submenu();
                    return;
                }
            }
            // clickedRow is not updated by right-clicks; derive the row
            // from the current event's location instead.
            let row = {
                let recorded = self.ivars().context_row.get();
                if recorded >= 0 {
                    recorded
                } else {
                    let app = NSApplication::sharedApplication(self.mtm());
                    app.currentEvent()
                        .and_then(|ev| {
                            let p =
                                self.table().convertPoint_fromView(ev.locationInWindow(), None);
                            let r = self.table().rowAtPoint(p);
                            if r >= 0 { Some(r) } else { None }
                        })
                        .unwrap_or_else(|| self.table().clickedRow())
                }
            };
            self.ivars().context_row.set(row);
            let kind = if row >= 0 { self.row_kind(row as usize) } else { None };
            let has_path = matches!(
                kind,
                Some(RowKind::App(_))
                    | Some(RowKind::Extra(
                        SearchResult::File { .. }
                    ))
            );
            for (i, item) in menu.itemArray().iter().enumerate() {
                item.setEnabled(match i {
                    0 => kind.is_some(),
                    1 | 2 => has_path,
                    _ => false,
                });
            }
        }

        #[unsafe(method(menuDidClose:))]
        fn menuDidClose(&self, _menu: &NSMenu) {
            self.ivars().menu_tracking.set(false);
        }
    }

    // SAFETY: QLPreviewPanelDataSource has no safety requirements.
    unsafe impl QLPreviewPanelDataSource for SpotController {
        #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
        fn number_of_preview_items(&self, _panel: Option<&QLPreviewPanel>) -> NSInteger {
            if self.ivars().preview_item.borrow().is_some() { 1 } else { 0 }
        }

        #[unsafe(method_id(previewPanel:previewItemAtIndex:))]
        fn preview_item_at_index(
            &self,
            _panel: Option<&QLPreviewPanel>,
            index: NSInteger,
        ) -> Option<Retained<ProtocolObject<dyn QLPreviewItem>>> {
            match (index, self.ivars().preview_item.borrow().clone()) {
                (0, Some(path)) => Some(ProtocolObject::from_retained(
                    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())),
                )),
                _ => None,
            }
        }
    }

    impl SpotController {
        #[unsafe(method(quitSpotlele:))]
        fn quit_action(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }

        #[unsafe(method(launchSelected:))]
        fn launch_action(&self, _sender: Option<&AnyObject>) {
            self.launch_selected_row();
        }

        /// Single-click activation (Apps/Clipboard). Emoji keeps using
        /// the double-action above: its click target does not map to
        /// the keyboard-driven emoji selection.
        #[unsafe(method(thumbnailReady:))]
        fn thumbnail_ready_action(&self, _sender: Option<&AnyObject>) {
            self.thumbnail_ready();
        }

        #[unsafe(method(forceKillApp:))]
        fn force_kill_action(&self, sender: Option<&AnyObject>) {
            // Memory rows carry every pid of the group as a
            // comma-joined string; port rows carry one pid as a
            // number. Both end up as a pid list here.
            let (pids, fallback) = match sender.and_then(|s| s.downcast_ref::<NSMenuItem>()) {
                Some(item) => {
                    let pids: Vec<i32> = match item.representedObject() {
                        Some(obj) => {
                            if let Some(n) = obj.downcast_ref::<NSNumber>() {
                                vec![n.intValue()]
                            } else if let Some(s) = obj.downcast_ref::<NSString>() {
                                s.to_string()
                                    .split(',')
                                    .filter_map(|t| t.trim().parse::<i32>().ok())
                                    .collect()
                            } else {
                                Vec::new()
                            }
                        }
                        None => Vec::new(),
                    };
                    let title = item.title().to_string();
                    let fallback = title
                        .split(" — ")
                        .next()
                        .unwrap_or_default()
                        .to_string();
                    (pids, fallback)
                }
                None => (Vec::new(), String::new()),
            };
            if !pids.is_empty() {
                self.confirm_force_kill(&pids, &fallback);
            }
        }

        #[unsafe(method(launchSelectedSingle:))]
        fn launch_single_action(&self, _sender: Option<&AnyObject>) {
            if self.ivars().mode.get() != Mode::Emoji {
                self.launch_selected_row();
            }
        }

        #[unsafe(method(openSettings:))]
        fn open_settings_action(&self, _sender: Option<&AnyObject>) {
            self.open_settings();
        }

        #[unsafe(method(recordSearch:))]
        fn record_search(&self, _sender: Option<&AnyObject>) {
            self.ivars().recording.set(Some(0));
            self.refresh_shortcut_buttons();
        }

        #[unsafe(method(recordClipboard:))]
        fn record_clipboard(&self, _sender: Option<&AnyObject>) {
            self.ivars().recording.set(Some(1));
            self.refresh_shortcut_buttons();
        }

        #[unsafe(method(recordEmoji:))]
        fn record_emoji(&self, _sender: Option<&AnyObject>) {
            self.ivars().recording.set(Some(2));
            self.refresh_shortcut_buttons();
        }

        #[unsafe(method(recordScreenshot:))]
        fn record_screenshot(&self, _sender: Option<&AnyObject>) {
            self.ivars().recording.set(Some(3));
            self.refresh_shortcut_buttons();
        }

        #[unsafe(method(recordQuickLook:))]
        fn record_quicklook(&self, _sender: Option<&AnyObject>) {
            self.ivars().recording.set(Some(4));
            self.refresh_shortcut_buttons();
        }

        #[unsafe(method(sidebarSelect:))]
        fn sidebar_select(&self, sender: Option<&AnyObject>) {
            let idx = sender
                .and_then(|s| s.downcast_ref::<NSButton>())
                .map(|b| b.tag())
                .unwrap_or(0);
            self.show_settings_page(idx.max(0) as usize);
        }

        #[unsafe(method(appearanceChanged:))]
        fn appearance_changed(&self, sender: Option<&AnyObject>) {
            let tag = sender
                .and_then(|s| s.downcast_ref::<NSButton>())
                .map(|b| b.tag())
                .unwrap_or(0);
            self.ivars().appearance.set(tag as i32);
            NSUserDefaults::standardUserDefaults()
                .setInteger_forKey(tag, ns_string!("appearance"));
            self.apply_appearance();
        }

        #[unsafe(method(searchCatToggled:))]
        fn search_cat_toggled(&self, sender: Option<&AnyObject>) {
            let Some(button) = sender.and_then(|s| s.downcast_ref::<NSButton>()) else {
                return;
            };
            let tag = button.tag();
            if tag < 1 {
                return; // Applications is always on
            }
            let Some((id, _title)) = SEARCH_CAT_DEFS.get((tag - 1) as usize).copied() else {
                return;
            };
            let on = button.state() == 1;
            self.ivars().search_cats.borrow_mut().set(id, on);
            if self.ivars().mode.get() == Mode::Apps {
                self.apply_filter();
            }
        }

        #[unsafe(method(systemToggle:))]
        fn system_toggle(&self, sender: Option<&AnyObject>) {
            let Some(button) = sender.and_then(|s| s.downcast_ref::<NSButton>()) else {
                return;
            };
            let tag = button.tag();
            if tag < 0 {
                return;
            }
            let Some((id, _title)) = SYSTEM_ACTION_DEFS.get(tag as usize).copied() else {
                return;
            };
            let on = button.state() == 1;
            self.ivars().search_cats.borrow_mut().set(id, on);
            if self.ivars().mode.get() == Mode::Apps {
                self.apply_filter();
            }
        }

        #[unsafe(method(cmdAdd:))]
        fn cmd_add_action(&self, _sender: Option<&AnyObject>) {
            self.cmd_add();
        }

        #[unsafe(method(cmdSave:))]
        fn cmd_save_action(&self, _sender: Option<&AnyObject>) {
            self.cmd_save();
        }

        #[unsafe(method(cmdDelete:))]
        fn cmd_delete_action(&self, _sender: Option<&AnyObject>) {
            self.cmd_delete();
        }

        #[unsafe(method(cmdTypeChanged:))]
        fn cmd_type_action(&self, sender: Option<&AnyObject>) {
            self.cmd_type_changed(sender);
        }

        #[unsafe(method(cmdChoose:))]
        fn cmd_choose_action(&self, _sender: Option<&AnyObject>) {
            self.cmd_choose();
        }

        #[unsafe(method(cmdRecordHotkey:))]
        fn cmd_record_action(&self, _sender: Option<&AnyObject>) {
            self.cmd_record_hotkey();
        }

        #[unsafe(method(cmdClearHotkey:))]
        fn cmd_clear_hotkey_action(&self, _sender: Option<&AnyObject>) {
            self.cmd_clear_hotkey();
        }

        #[unsafe(method(cmdEditRow:))]
        fn cmd_edit_row_action(&self, sender: Option<&AnyObject>) {
            self.cmd_edit_row(sender);
        }

        #[unsafe(method(cmdRemoveRow:))]
        fn cmd_remove_row_action(&self, sender: Option<&AnyObject>) {
            self.cmd_remove_row(sender);
        }

        #[unsafe(method(fileSearchDone:))]
        fn file_search_done_action(&self, _sender: Option<&AnyObject>) {
            self.file_search_done();
        }

        #[unsafe(method(ctxOpen:))]
        fn ctx_open(&self, _sender: Option<&AnyObject>) {
            let row = self.ivars().context_row.get();
            if row < 0 {
                return;
            }
            self.select_row(row as usize);
            self.launch_selected_row();
        }

        #[unsafe(method(ctxReveal:))]
        fn ctx_reveal(&self, _sender: Option<&AnyObject>) {
            let row = self.ivars().context_row.get();
            if row < 0 {
                return;
            }
            let path = match self.row_kind(row as usize) {
                Some(RowKind::App(p)) => Some(p),
                Some(RowKind::Extra(
                    SearchResult::File { path, .. },
                )) => Some(path),
                _ => None,
            };
            if let Some(p) = path {
                let _ = Command::new("/usr/bin/open")
                    .args(["-R", &p.to_string_lossy()])
                    .spawn();
            }
        }

        #[unsafe(method(ctxCopyPath:))]
        fn ctx_copy_path(&self, _sender: Option<&AnyObject>) {
            let row = self.ivars().context_row.get();
            if row < 0 {
                return;
            }
            let path = match self.row_kind(row as usize) {
                Some(RowKind::App(p)) => Some(p),
                Some(RowKind::Extra(
                    SearchResult::File { path, .. },
                )) => Some(path),
                _ => None,
            };
            if let Some(p) = path {
                self.set_clipboard_text(&p.to_string_lossy());
            }
        }

        #[unsafe(method(screenshotDone:))]
        fn screenshot_done(&self, _sender: Option<&AnyObject>) {
            self.finish_screenshot();
        }

        #[unsafe(method(resetShortcuts:))]
        fn reset_shortcuts(&self, _sender: Option<&AnyObject>) {
            let defaults = Shortcuts::default();
            *self.ivars().shortcuts.borrow_mut() = defaults;
            for slot in 0..5 {
                save_shortcut(slot, defaults.get(slot));
            }
            self.refresh_shortcut_buttons();
        }

        #[unsafe(method(toggleLogin:))]
        fn toggle_login(&self, sender: Option<&AnyObject>) {
            let on = sender
                .and_then(|s| s.downcast_ref::<NSButton>())
                .map(|b| b.state() == 1)
                .unwrap_or(false);
            if !set_launch_at_login(on) {
                // Not running from a bundle (or launchctl failed): revert.
                if let Some(b) = sender.and_then(|s| s.downcast_ref::<NSButton>()) {
                    b.setState(0);
                }
            }
        }

        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, sender: Option<&AnyObject>) {
            let on = sender
                .and_then(|s| s.downcast_ref::<NSButton>())
                .map(|b| b.state() == 1)
                .unwrap_or(false);
            self.ivars().clip_paused.set(on);
            NSUserDefaults::standardUserDefaults().setBool_forKey(
                on,
                &NSString::from_str("clipboard.paused"),
            );
            if on {
                // Avoid a burst of stale entries after resuming.
                self.ivars()
                    .clip_last_change
                    .set(NSPasteboard::generalPasteboard().changeCount());
            }
        }

        #[unsafe(method(clearHistory:))]
        fn clear_history(&self, _sender: Option<&AnyObject>) {
            self.ivars().clipboard.borrow_mut().clear();
            if self.ivars().mode.get() == Mode::Clipboard {
                self.apply_filter();
            }
        }

        #[unsafe(method(emojiClicked:))]
        fn emoji_clicked(&self, sender: Option<&AnyObject>) {
            let Some(button) = sender.and_then(|s| s.downcast_ref::<NSButton>()) else {
                return;
            };
            let idx = button.tag();
            if idx >= 0 {
                self.activate_emoji_index(idx as usize);
            }
        }

        #[unsafe(method(doPaste:))]
        fn do_paste(&self, _sender: Option<&AnyObject>) {
            post_paste();
        }

        #[unsafe(method(clearPasteGuard:))]
        fn clear_paste_guard(&self, _sender: Option<&AnyObject>) {
            PASTE_GUARD.store(false, Ordering::SeqCst);
        }

        #[unsafe(method(showFromEnv:))]
        fn show_from_env(&self, _sender: Option<&AnyObject>) {
            let mode = match env::var("SPOTLELE_MODE").as_deref() {
                Ok("clipboard") => Mode::Clipboard,
                Ok("emoji") => Mode::Emoji,
                _ => Mode::Apps,
            };
            self.show_panel_mode(mode);
            if let Ok(q) = env::var("SPOTLELE_QUERY") {
                if !q.is_empty() {
                    if let Some(search) = self.ivars().search.get() {
                        search.setStringValue(&NSString::from_str(&q));
                    }
                    self.apply_filter();
                }
            }
        }
    }
);

impl SpotController {
    pub(crate) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SpotControllerIvars::default());
        // SAFETY: NSObject's `init` signature is correct.
        unsafe { msg_send![super(this), init] }
    }
}
