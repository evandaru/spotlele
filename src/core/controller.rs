//! App controller: shared state (ivars) and the thin delegate glue that
//! forwards AppKit callbacks to the feature modules.

use std::cell::{Cell, OnceCell, RefCell};
use std::env;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::Ordering;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationDelegate, NSButton, NSImageView,
    NSPasteboard, NSSearchField, NSScrollView, NSStatusItem, NSTableColumn, NSTableView,
    NSTableViewDataSource, NSTableViewDelegate, NSTextField, NSTextFieldDelegate, NSView,
    NSWindow, NSWindowDelegate, NSControlTextEditingDelegate, NSSearchFieldDelegate,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSInteger, NSNotification, NSObject, NSObjectProtocol, NSString,
    NSTimer, NSUserDefaults,
};

use crate::core::config::{load_shortcuts, save_shortcut, Shortcuts};
use crate::core::input::{
    ax_trusted, install_tap, open_ax_settings, post_paste, prompt_ax_permission, PASTE_GUARD,
};
use crate::core::panel::{Mode, SpotPanel};
use crate::core::settings::set_launch_at_login;
use crate::features::apps::AppEntry;
use crate::features::clipboard::ClipEntry;
use crate::features::emoji::{EmojiRow, EMOJI_HEADER_H, EMOJI_ROW_H};

#[derive(Default)]
pub(crate) struct SpotControllerIvars {
    pub(crate) panel: OnceCell<Retained<SpotPanel>>,
    pub(crate) search: OnceCell<Retained<NSTextField>>,
    pub(crate) magnifier: OnceCell<Retained<NSImageView>>,
    pub(crate) scroll: OnceCell<Retained<NSScrollView>>,
    pub(crate) hint: OnceCell<Retained<NSTextField>>,
    pub(crate) table: OnceCell<Retained<NSTableView>>,
    pub(crate) status_item: OnceCell<Retained<NSStatusItem>>,
    pub(crate) monitor: OnceCell<Retained<AnyObject>>,
    pub(crate) settings_window: OnceCell<Retained<NSWindow>>,
    pub(crate) sc_search_btn: OnceCell<Retained<NSButton>>,
    pub(crate) sc_clip_btn: OnceCell<Retained<NSButton>>,
    pub(crate) sc_emoji_btn: OnceCell<Retained<NSButton>>,
    pub(crate) sc_shot_btn: OnceCell<Retained<NSButton>>,
    pub(crate) login_check: OnceCell<Retained<NSButton>>,
    pub(crate) pause_check: OnceCell<Retained<NSButton>>,
    pub(crate) clip_timer: OnceCell<Retained<NSTimer>>,
    pub(crate) settings_search: OnceCell<Retained<NSSearchField>>,
    pub(crate) page_general: OnceCell<Retained<NSView>>,
    pub(crate) page_shortcuts: OnceCell<Retained<NSView>>,
    pub(crate) page_clipboard: OnceCell<Retained<NSView>>,
    pub(crate) sidebar_btns: RefCell<Vec<Retained<NSButton>>>,
    pub(crate) ap_btns: RefCell<Vec<Retained<NSButton>>>,
    pub(crate) settings_cards: RefCell<Vec<Retained<NSView>>>,
    pub(crate) apps: RefCell<Vec<AppEntry>>,
    pub(crate) results: RefCell<Vec<usize>>,
    pub(crate) emoji_rows: RefCell<Vec<EmojiRow>>,
    pub(crate) clipboard: RefCell<Vec<ClipEntry>>,
    pub(crate) shortcuts: RefCell<Shortcuts>,
    pub(crate) mode: Cell<Mode>,
    pub(crate) visible: Cell<bool>,
    pub(crate) selected_emoji: Cell<usize>,
    pub(crate) recording: Cell<Option<usize>>,
    pub(crate) clip_last_change: Cell<NSInteger>,
    pub(crate) clip_paused: Cell<bool>,
    pub(crate) pending_shot: RefCell<Option<PathBuf>>,
    pub(crate) calc_result: Cell<Option<f64>>,
    pub(crate) appearance: Cell<i32>,
    pub(crate) settings_page: Cell<usize>,
}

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
            if is_panel && self.ivars().visible.get() {
                self.hide_panel();
            }
        }

        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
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
        #[unsafe(method(numberOfRowsInTableView:))]
        fn numberOfRowsInTableView(&self, _table_view: &NSTableView) -> NSInteger {
            let ivars = self.ivars();
            match ivars.mode.get() {
                Mode::Apps => {
                    let calc = if ivars.calc_result.get().is_some() { 1 } else { 0 };
                    (ivars.results.borrow().len() + calc) as NSInteger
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
            if ivars.mode.get() == Mode::Emoji {
                return match ivars.emoji_rows.borrow().get(row as usize) {
                    Some(EmojiRow::Header(_)) => EMOJI_HEADER_H,
                    _ => EMOJI_ROW_H,
                };
            }
            table_view.rowHeight()
        }

        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn tableView_viewForTableColumn_row(
            &self,
            _table_view: &NSTableView,
            _table_column: Option<&NSTableColumn>,
            row: NSInteger,
        ) -> Option<Retained<NSView>> {
            match self.ivars().mode.get() {
                Mode::Apps => crate::core::panel::make_apps_row(self, row),
                Mode::Clipboard => crate::features::clipboard::make_clipboard_row(self, row),
                Mode::Emoji => crate::features::emoji::make_emoji_row(self, row),
            }
        }
    }

    impl SpotController {
        #[unsafe(method(toggleSpotlele:))]
        fn toggle_action(&self, _sender: Option<&AnyObject>) {
            self.toggle_panel();
        }

        #[unsafe(method(quitSpotlele:))]
        fn quit_action(&self, _sender: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }

        #[unsafe(method(openAccessibilitySettings:))]
        fn ax_action(&self, _sender: Option<&AnyObject>) {
            open_ax_settings();
            if ax_trusted() {
                install_tap(self);
            }
        }

        #[unsafe(method(launchSelected:))]
        fn launch_action(&self, _sender: Option<&AnyObject>) {
            self.launch_selected_row();
        }

        #[unsafe(method(toggleClipboard:))]
        fn toggle_clipboard(&self, _sender: Option<&AnyObject>) {
            self.toggle_mode(Mode::Clipboard);
        }

        #[unsafe(method(toggleEmoji:))]
        fn toggle_emoji(&self, _sender: Option<&AnyObject>) {
            self.toggle_mode(Mode::Emoji);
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

        #[unsafe(method(takeScreenshot:))]
        fn take_screenshot_action(&self, _sender: Option<&AnyObject>) {
            self.take_screenshot();
        }

        #[unsafe(method(screenshotDone:))]
        fn screenshot_done(&self, _sender: Option<&AnyObject>) {
            self.finish_screenshot();
        }

        #[unsafe(method(resetShortcuts:))]
        fn reset_shortcuts(&self, _sender: Option<&AnyObject>) {
            let defaults = Shortcuts::default();
            *self.ivars().shortcuts.borrow_mut() = defaults;
            for slot in 0..4 {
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
