//! Settings window (sidebar layout): General, Keyboard Shortcuts, and
//! Clipboard pages, plus launch-at-login and appearance handling.

use std::cell::RefCell;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication,
    NSBackingStoreType, NSButton, NSButtonType, NSColor, NSFont, NSImage,
    NSCellImagePosition, NSForegroundColorAttributeName, NSLineBreakMode,
    NSSearchField, NSTextField,
    NSTextAlignment, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSAttributedString, NSDictionary, NSInteger, NSString, NSPoint,
    NSRect, NSSize,
};
use objc2::AnyThread;

use crate::core::controller::SpotController;

fn launch_agent_plist_path() -> Option<PathBuf> {
    let home = env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library/LaunchAgents/com.spotlele.launcher.plist"),
    )
}

pub(crate) fn launch_at_login_enabled() -> bool {
    launch_agent_plist_path().map(|p| p.exists()).unwrap_or(false)
}

fn current_uid() -> String {
    Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

/// Returns whether launch-at-login is in effect after the operation.
pub(crate) fn set_launch_at_login(on: bool) -> bool {
    let Some(plist) = launch_agent_plist_path() else {
        return false;
    };
    let uid = current_uid();
    if on {
        let Ok(exe) = env::current_exe() else {
            return false;
        };
        let exe_s = exe.to_string_lossy().into_owned();
        if !exe_s.contains(".app/Contents/MacOS/") {
            return false;
        }
        let escaped = exe_s
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let content = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n<key>Label</key>\n<string>com.spotlele.launcher</string>\n<key>ProgramArguments</key>\n<array>\n<string>{escaped}</string>\n</array>\n<key>RunAtLoad</key>\n<true/>\n<key>ProcessType</key>\n<string>Background</string>\n</dict>\n</plist>\n"
        );
        if let Some(parent) = plist.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(&plist, content).is_err() {
            return false;
        }
        let _ = Command::new("/bin/launchctl")
            .args(["bootstrap", &format!("gui/{uid}"), &plist.to_string_lossy()])
            .status();
        let _ = Command::new("/bin/launchctl")
            .args(["enable", &format!("gui/{uid}/com.spotlele.launcher")])
            .status();
    } else {
        let _ = Command::new("/bin/launchctl")
            .args(["bootout", &format!("gui/{uid}/com.spotlele.launcher")])
            .status();
        let _ = fs::remove_file(&plist);
    }
    launch_at_login_enabled() == on
}

fn settings_label(parent: &NSView, text: &str, x: f64, y: f64, w: f64, size: f64, bold: bool) {
    let mtm = MainThreadMarker::new().expect("main thread");
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFrame(NSRect::new(
        NSPoint::new(x, y),
        NSSize::new(w, size + 6.0),
    ));
    if bold {
        label.setFont(Some(&NSFont::boldSystemFontOfSize(size)));
    } else {
        label.setFont(Some(&NSFont::systemFontOfSize(size)));
    }
    unsafe { parent.addSubview(&label) };
}

fn settings_card(
    parent: &NSView,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    cards: &RefCell<Vec<Retained<NSView>>>,
) -> Retained<NSView> {
    let mtm = MainThreadMarker::new().expect("main thread");
    let view = unsafe {
        NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)),
        )
    };
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        let bg = NSColor::controlBackgroundColor();
        let cg = bg.CGColor();
        unsafe {
            let _: () = msg_send![&*layer, setCornerRadius: 12.0f64];
            let _: () = msg_send![&*layer, setBackgroundColor: Retained::as_ptr(&cg)];
        }
    }
    unsafe { parent.addSubview(&view) };
    cards.borrow_mut().push(view.clone());
    view
}

/// A title + subtitle row with a switch on the right (card-local coords).
fn settings_switch_row(
    parent: &NSView,
    w: f64,
    title: &str,
    subtitle: &str,
    action: Sel,
    on: bool,
    target: &AnyObject,
) -> Retained<NSButton> {
    let mtm = MainThreadMarker::new().expect("main thread");
    settings_label(parent, title, 16.0, 48.0, w - 110.0, 13.5, false);
    let sub = NSTextField::labelWithString(&NSString::from_str(subtitle), mtm);
    sub.setFrame(NSRect::new(
        NSPoint::new(16.0, 26.0),
        NSSize::new(w - 110.0, 15.0),
    ));
    sub.setFont(Some(&NSFont::systemFontOfSize(11.5)));
    sub.setTextColor(Some(&NSColor::secondaryLabelColor()));
    sub.setMaximumNumberOfLines(1);
    sub.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    unsafe { parent.addSubview(&sub) };
    let btn = unsafe {
        NSButton::buttonWithTitle_target_action(ns_string!(""), Some(target), Some(action), mtm)
    };
    btn.setButtonType(NSButtonType::Switch);
    btn.setFrame(NSRect::new(
        NSPoint::new(w - 70.0, 28.0),
        NSSize::new(54.0, 30.0),
    ));
    btn.setState(if on { 1 } else { 0 });
    unsafe { parent.addSubview(&btn) };
    btn
}


impl SpotController {
    /// Shortcuts currently bound, for the Settings window.
    pub(crate) fn shortcut_display(&self, slot: usize) -> String {
        if self.ivars().recording.get() == Some(slot) {
            "Press keys…".to_string()
        } else {
            self.ivars().shortcuts.borrow().get(slot).display()
        }
    }

    pub(crate) fn refresh_shortcut_buttons(&self) {
        let ivars = self.ivars();
        if let Some(b) = ivars.sc_search_btn.get() {
            b.setTitle(&NSString::from_str(&self.shortcut_display(0)));
        }
        if let Some(b) = ivars.sc_clip_btn.get() {
            b.setTitle(&NSString::from_str(&self.shortcut_display(1)));
        }
        if let Some(b) = ivars.sc_emoji_btn.get() {
            b.setTitle(&NSString::from_str(&self.shortcut_display(2)));
        }
        if let Some(b) = ivars.sc_shot_btn.get() {
            b.setTitle(&NSString::from_str(&self.shortcut_display(3)));
        }
    }

    pub(crate) fn open_settings(&self) {
        let ivars = self.ivars();
        if ivars.settings_window.get().is_none() {
            self.build_settings();
        }
        self.refresh_shortcut_buttons();
        if let Some(b) = ivars.login_check.get() {
            b.setState(if launch_at_login_enabled() { 1 } else { 0 });
        }
        if let Some(b) = ivars.pause_check.get() {
            b.setState(if ivars.clip_paused.get() { 1 } else { 0 });
        }
        self.apply_appearance();
        self.show_settings_page(ivars.settings_page.get());
        if let Some(window) = ivars.settings_window.get() {
            window.makeKeyAndOrderFront(None);
            #[allow(deprecated)]
            NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
        }
    }

    pub(crate) fn show_settings_page(&self, idx: usize) {
        let ivars = self.ivars();
        ivars.settings_page.set(idx);
        if let Some(v) = ivars.page_general.get() {
            v.setHidden(idx != 0);
        }
        if let Some(v) = ivars.page_shortcuts.get() {
            v.setHidden(idx != 1);
        }
        if let Some(v) = ivars.page_clipboard.get() {
            v.setHidden(idx != 2);
        }
        let titles = ["General", "Keyboard Shortcuts", "Clipboard"];
        for (i, btn) in ivars.sidebar_btns.borrow().iter().enumerate() {
            btn.setWantsLayer(true);
            if let Some(layer) = btn.layer() {
                let color = if i == idx {
                    NSColor::controlAccentColor().CGColor()
                } else {
                    NSColor::clearColor().CGColor()
                };
                unsafe {
                    let _: () =
                        msg_send![&*layer, setBackgroundColor: Retained::as_ptr(&color)];
                }
            }
            if i == idx {
                // White title on the accent pill.
                let white = NSColor::whiteColor();
                let key = unsafe { NSForegroundColorAttributeName };
                let objs: [&AnyObject; 1] = [&*white];
                let attrs: Retained<NSDictionary<NSString, AnyObject>> =
                    NSDictionary::from_slices(&[key], &objs);
                let attr = unsafe {
                    NSAttributedString::initWithString_attributes(
                        NSAttributedString::alloc(),
                        &NSString::from_str(titles[i]),
                        Some(&attrs),
                    )
                };
                btn.setAttributedTitle(&attr);
            } else {
                btn.setTitle(&NSString::from_str(titles[i]));
            }
        }
    }

    pub(crate) fn settings_search_changed(&self) {
        let ivars = self.ivars();
        let Some(field) = ivars.settings_search.get() else {
            return;
        };
        let q = field.stringValue().to_string().to_lowercase();
        let q = q.trim();
        if q.is_empty() {
            return;
        }
        let names = ["general", "keyboard shortcuts", "clipboard"];
        if let Some(pos) = names.iter().position(|n| n.contains(q)) {
            self.show_settings_page(pos);
        }
    }

    pub(crate) fn apply_appearance(&self) {
        let ivars = self.ivars();
        let mode = ivars.appearance.get();
        let appearance = match mode {
            1 => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
            2 => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }),
            _ => None,
        };
        if let Some(panel) = ivars.panel.get() {
            panel.setAppearance(appearance.as_deref());
        }
        if let Some(window) = ivars.settings_window.get() {
            window.setAppearance(appearance.as_deref());
        }
        for (i, btn) in ivars.ap_btns.borrow().iter().enumerate() {
            btn.setState(if i as i32 == mode { 1 } else { 0 });
        }
        // Dynamic colors (card backgrounds, pill, panel border) bake into
        // CGColors resolved against the *current* appearance, so re-resolve
        // them inside performAsCurrentAppearance for the target appearance.
        let resolved: Retained<NSAppearance> = match &appearance {
            Some(a) => a.clone(),
            None => NSApplication::sharedApplication(self.mtm()).effectiveAppearance(),
        };
        let ctrl_ptr = self as *const SpotController as usize;
        let block = RcBlock::new(move || {
            let ctrl = unsafe { &*(ctrl_ptr as *const SpotController) };
            ctrl.refresh_dynamic_colors();
        });
        resolved.performAsCurrentDrawingAppearance(&block);
    }

    pub(crate) fn refresh_dynamic_colors(&self) {
        let ivars = self.ivars();
        for card in ivars.settings_cards.borrow().iter() {
            if let Some(layer) = card.layer() {
                let bg = NSColor::controlBackgroundColor();
                let cg = bg.CGColor();
                unsafe {
                    let _: () =
                        msg_send![&*layer, setBackgroundColor: Retained::as_ptr(&cg)];
                }
            }
        }
        self.show_settings_page(ivars.settings_page.get());
        if ivars.panel.get().is_some() {
            self.layout();
        }
    }

    pub(crate) fn build_settings(&self) {
        let mtm = self.mtm();
        let ivars = self.ivars();
        let (w, h) = (760.0, 520.0);
        let sidebar_w = 240.0;
        let detail_w = w - sidebar_w;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Spotlele Settings"));
        window.setDelegate(Some(ProtocolObject::from_ref(self)));
        let content = window.contentView().expect("content view");

        // --- Sidebar ---------------------------------------------------------
        let sidebar_bg = unsafe {
            NSVisualEffectView::initWithFrame(
                NSVisualEffectView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(sidebar_w, h)),
            )
        };
        sidebar_bg.setMaterial(NSVisualEffectMaterial::Sidebar);
        sidebar_bg.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        sidebar_bg.setState(NSVisualEffectState::Active);
        unsafe { content.addSubview(&sidebar_bg) };

        let search = unsafe {
            NSSearchField::initWithFrame(
                NSSearchField::alloc(mtm),
                NSRect::new(NSPoint::new(16.0, h - 46.0), NSSize::new(sidebar_w - 32.0, 28.0)),
            )
        };
        search.setPlaceholderString(Some(ns_string!("Search settings")));
        search.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        unsafe { search.setDelegate(Some(ProtocolObject::from_ref(self))) };
        unsafe { content.addSubview(&search) };

        let mut sidebar_btns: Vec<Retained<NSButton>> = Vec::new();
        for (i, (title, symbol)) in [
            ("General", "gearshape"),
            ("Keyboard Shortcuts", "keyboard"),
            ("Clipboard", "doc.on.clipboard"),
        ]
        .iter()
        .enumerate()
        {
            let btn = unsafe {
                NSButton::initWithFrame(
                    NSButton::alloc(mtm),
                    NSRect::new(
                        NSPoint::new(14.0, h - 88.0 - i as f64 * 42.0),
                        NSSize::new(sidebar_w - 28.0, 32.0),
                    ),
                )
            };
            btn.setBordered(false);
            btn.setTitle(&NSString::from_str(title));
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(symbol),
                None,
            ) {
                btn.setImage(Some(&img));
            }
            btn.setImagePosition(NSCellImagePosition::ImageLeft);
            btn.setAlignment(NSTextAlignment::Left);
            btn.setFont(Some(&NSFont::systemFontOfSize(13.5)));
            btn.setTag(i as NSInteger);
            btn.setWantsLayer(true);
            if let Some(layer) = btn.layer() {
                unsafe {
                    let _: () = msg_send![&*layer, setCornerRadius: 8.0f64];
                }
            }
            unsafe {
                btn.setTarget(Some(self));
                btn.setAction(Some(sel!(sidebarSelect:)));
            }
            unsafe { content.addSubview(&btn) };
            sidebar_btns.push(btn);
        }

        // --- Detail area -------------------------------------------------------
        let detail = unsafe {
            NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::new(sidebar_w, 0.0), NSSize::new(detail_w, h)),
            )
        };
        unsafe { content.addSubview(&detail) };

        let mk_page = |detail: &NSView| -> Retained<NSView> {
            let page = unsafe {
                NSView::initWithFrame(
                    NSView::alloc(mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(detail_w, h)),
                )
            };
            unsafe { detail.addSubview(&page) };
            page
        };

        // General page
        let page_general = mk_page(&detail);
        settings_label(&page_general, "General", 20.0, 466.0, 300.0, 20.0, true);
        let card_general = settings_card(&page_general, 16.0, 352.0, 488.0, 92.0, &ivars.settings_cards);
        let login = settings_switch_row(
            &card_general,
            488.0,
            "Launch at login",
            "Opens by itself every time you turn on your Mac.",
            sel!(toggleLogin:),
            launch_at_login_enabled(),
            self,
        );
        let card_appearance = settings_card(&page_general, 16.0, 182.0, 488.0, 150.0, &ivars.settings_cards);
        settings_label(&card_appearance, "Appearance", 16.0, 112.0, 300.0, 13.5, true);
        let mut ap_btns: Vec<Retained<NSButton>> = Vec::new();
        for (i, title) in ["System", "Light", "Dark"].iter().enumerate() {
            let btn = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    Some(self),
                    Some(sel!(appearanceChanged:)),
                    mtm,
                )
            };
            btn.setButtonType(NSButtonType::Radio);
            btn.setFrame(NSRect::new(
                NSPoint::new(16.0 + i as f64 * 130.0, 74.0),
                NSSize::new(110.0, 22.0),
            ));
            btn.setTag(i as NSInteger);
            unsafe { card_appearance.addSubview(&btn) };
            ap_btns.push(btn);
        }
        let ap_note = NSTextField::labelWithString(
            ns_string!("Applies to Spotlele's own windows and panels, not the whole Mac."),
            mtm,
        );
        ap_note.setFrame(NSRect::new(
            NSPoint::new(16.0, 28.0),
            NSSize::new(456.0, 15.0),
        ));
        ap_note.setFont(Some(&NSFont::systemFontOfSize(11.5)));
        ap_note.setTextColor(Some(&NSColor::secondaryLabelColor()));
        ap_note.setMaximumNumberOfLines(1);
        ap_note.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        unsafe { card_appearance.addSubview(&ap_note) };

        let _card_about = settings_card(&page_general, 16.0, 24.0, 488.0, 138.0, &ivars.settings_cards);
        settings_label(&_card_about, "About", 16.0, 104.0, 300.0, 13.5, true);
        let about_desc = NSTextField::labelWithString(
            ns_string!("Spotlele 0.1.0 — a tiny, fast Spotlight clone for macOS: app search, clipboard history, emoji picker, and screenshot selection."),
            mtm,
        );
        about_desc.setFrame(NSRect::new(
            NSPoint::new(16.0, 62.0),
            NSSize::new(456.0, 34.0),
        ));
        about_desc.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        about_desc.setTextColor(Some(&NSColor::secondaryLabelColor()));
        about_desc.setMaximumNumberOfLines(2);
        about_desc.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        unsafe { _card_about.addSubview(&about_desc) };
        let about_sub = NSTextField::labelWithString(
            ns_string!("App search · Clipboard · Emoji · Screenshot · Calculator"),
            mtm,
        );
        about_sub.setFrame(NSRect::new(
            NSPoint::new(16.0, 28.0),
            NSSize::new(456.0, 15.0),
        ));
        about_sub.setFont(Some(&NSFont::systemFontOfSize(11.5)));
        about_sub.setTextColor(Some(&NSColor::secondaryLabelColor()));
        about_sub.setMaximumNumberOfLines(1);
        about_sub.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        unsafe { _card_about.addSubview(&about_sub) };

        // Shortcuts page
        let page_shortcuts = mk_page(&detail);
        settings_label(&page_shortcuts, "Keyboard Shortcuts", 20.0, 466.0, 340.0, 20.0, true);
        let card_shortcuts = settings_card(&page_shortcuts, 16.0, 116.0, 488.0, 334.0, &ivars.settings_cards);
        settings_label(&card_shortcuts, "Global shortcuts", 16.0, 296.0, 300.0, 13.5, true);
        let mk_shortcut_btn = |title: &str, action: Sel| -> Retained<NSButton> {
            unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    Some(self),
                    Some(action),
                    mtm,
                )
            }
        };
        let shortcut_rows: [(&str, &str, Sel); 4] = [
            ("Spotlele Search", "⌘Space", sel!(recordSearch:)),
            ("Clipboard History", "⌃⌘V", sel!(recordClipboard:)),
            ("Emoji Picker", "⌘⇧:", sel!(recordEmoji:)),
            ("Screenshot Selection", "⌃⌘S", sel!(recordScreenshot:)),
        ];
        let mut sc_btns: Vec<Retained<NSButton>> = Vec::new();
        for (i, (label, title, action)) in shortcut_rows.iter().enumerate() {
            let y = 250.0 - i as f64 * 40.0;
            let btn = mk_shortcut_btn(title, *action);
            btn.setFrame(NSRect::new(
                NSPoint::new(300.0, y),
                NSSize::new(172.0, 28.0),
            ));
            unsafe { card_shortcuts.addSubview(&btn) };
            settings_label(&card_shortcuts, label, 16.0, y + 6.0, 280.0, 13.0, false);
            sc_btns.push(btn);
        }
        let hint = NSTextField::labelWithString(
            ns_string!("Esc cancels recording."),
            mtm,
        );
        hint.setFrame(NSRect::new(NSPoint::new(16.0, 64.0), NSSize::new(300.0, 15.0)));
        hint.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
        unsafe { card_shortcuts.addSubview(&hint) };
        let reset = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Reset to Defaults"),
                Some(self),
                Some(sel!(resetShortcuts:)),
                mtm,
            )
        };
        reset.setFrame(NSRect::new(
            NSPoint::new(334.0, 56.0),
            NSSize::new(138.0, 28.0),
        ));
        unsafe { card_shortcuts.addSubview(&reset) };

        let sc_foot = NSTextField::labelWithString(
            ns_string!("Changes take effect immediately."),
            mtm,
        );
        sc_foot.setFrame(NSRect::new(
            NSPoint::new(20.0, 80.0),
            NSSize::new(300.0, 15.0),
        ));
        sc_foot.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        sc_foot.setTextColor(Some(&NSColor::secondaryLabelColor()));
        unsafe { page_shortcuts.addSubview(&sc_foot) };

        // Clipboard page
        let page_clipboard = mk_page(&detail);
        settings_label(&page_clipboard, "Clipboard", 20.0, 466.0, 300.0, 20.0, true);
        let card_pause = settings_card(&page_clipboard, 16.0, 358.0, 488.0, 92.0, &ivars.settings_cards);
        let pause = settings_switch_row(
            &card_pause,
            488.0,
            "Pause clipboard history",
            "Temporarily stop recording new copies.",
            sel!(togglePause:),
            ivars.clip_paused.get(),
            self,
        );
        let card_history = settings_card(&page_clipboard, 16.0, 176.0, 488.0, 162.0, &ivars.settings_cards);
        settings_label(&card_history, "History", 16.0, 124.0, 300.0, 13.5, true);
        let desc = NSTextField::labelWithString(
            ns_string!("Stores up to 50 text and image entries. Screenshots you capture are saved to Pictures/Screenshots too."),
            mtm,
        );
        desc.setFrame(NSRect::new(
            NSPoint::new(16.0, 76.0),
            NSSize::new(456.0, 36.0),
        ));
        desc.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        desc.setTextColor(Some(&NSColor::secondaryLabelColor()));
        desc.setMaximumNumberOfLines(2);
        desc.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        unsafe { card_history.addSubview(&desc) };
        let clear = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Clear Clipboard History"),
                Some(self),
                Some(sel!(clearHistory:)),
                mtm,
            )
        };
        clear.setFrame(NSRect::new(
            NSPoint::new(16.0, 36.0),
            NSSize::new(200.0, 28.0),
        ));
        unsafe { card_history.addSubview(&clear) };
        let formats = NSTextField::labelWithString(
            ns_string!("Supports PNG, TIFF, JPEG, and GIF images up to 10 MB each."),
            mtm,
        );
        formats.setFrame(NSRect::new(
            NSPoint::new(16.0, 12.0),
            NSSize::new(456.0, 13.0),
        ));
        formats.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        formats.setTextColor(Some(&NSColor::secondaryLabelColor()));
        unsafe { card_history.addSubview(&formats) };

        window.center();
        let _ = ivars.settings_window.set(window);
        let _ = ivars.settings_search.set(search);
        *ivars.sidebar_btns.borrow_mut() = sidebar_btns;
        *ivars.ap_btns.borrow_mut() = ap_btns;
        let _ = ivars.page_general.set(page_general);
        let _ = ivars.page_shortcuts.set(page_shortcuts);
        let _ = ivars.page_clipboard.set(page_clipboard);
        let _ = ivars.sc_search_btn.set(sc_btns.remove(0));
        let _ = ivars.sc_clip_btn.set(sc_btns.remove(0));
        let _ = ivars.sc_emoji_btn.set(sc_btns.remove(0));
        let _ = ivars.sc_shot_btn.set(sc_btns.remove(0));
        let _ = ivars.login_check.set(login);
        let _ = ivars.pause_check.set(pause);
        self.show_settings_page(0);
    }

}
