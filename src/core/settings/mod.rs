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
    NSAutoresizingMaskOptions, NSBackingStoreType, NSButton, NSButtonType, NSColor,
    NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSLineBreakMode,
    NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSSearchField, NSTextField,
    NSTextAlignment, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSAttributedString, NSDictionary, NSInteger, NSString, NSPoint,
    NSRect, NSSize,
};
use objc2::AnyThread;

pub mod build;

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
    label.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinYMargin | NSAutoresizingMaskOptions::ViewMaxXMargin,
    );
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
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
    );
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
    settings_label(parent, title, 16.0, 32.0, w - 110.0, 13.5, false);
    let sub = NSTextField::labelWithString(&NSString::from_str(subtitle), mtm);
    sub.setFrame(NSRect::new(
        NSPoint::new(16.0, 10.0),
        NSSize::new(w - 110.0, 15.0),
    ));
    sub.setFont(Some(&NSFont::systemFontOfSize(11.5)));
    sub.setTextColor(Some(&NSColor::secondaryLabelColor()));
    sub.setMaximumNumberOfLines(1);
    sub.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    sub.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    unsafe { parent.addSubview(&sub) };
    let btn = unsafe {
        NSButton::buttonWithTitle_target_action(ns_string!(""), Some(target), Some(action), mtm)
    };
    btn.setButtonType(NSButtonType::Switch);
    btn.setFrame(NSRect::new(
        NSPoint::new(w - 70.0, 13.0),
        NSSize::new(54.0, 30.0),
    ));
    btn.setState(if on { 1 } else { 0 });
    btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    unsafe { parent.addSubview(&btn) };
    btn
}


/// Left-aligned page title (macOS settings have no other header
/// chrome on these pages: no icon tile, no subtitle).
fn page_title(page: &NSView, title: &str, top: f64) {
    let mtm = MainThreadMarker::new().expect("main thread");
    let label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
    label.setFrame(NSRect::new(
        NSPoint::new(20.0, top - 54.0),
        NSSize::new(400.0, 28.0),
    ));
    label.setFont(Some(&NSFont::boldSystemFontOfSize(22.0)));
    label.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinYMargin | NSAutoresizingMaskOptions::ViewMaxXMargin,
    );
    unsafe { page.addSubview(&label) };
}

impl SpotController {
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
        if let Some(b) = ivars.sc_ql_btn.get() {
            b.setTitle(&NSString::from_str(&self.shortcut_display(4)));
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
        {
            let cats = ivars.search_cats.borrow();
            for (i, btn) in ivars.search_chk_btns.borrow().iter().enumerate() {
                if i == 0 {
                    continue;
                }
                if let Some((id, _)) = crate::core::config::SEARCH_CAT_DEFS.get(i - 1) {
                    btn.setState(if cats.enabled(id) { 1 } else { 0 });
                }
            }
        }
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
        if let Some(v) = ivars.page_search.get() {
            v.setHidden(idx != 3);
        }
        let titles = ["General", "Keyboard Shortcuts", "Clipboard", "Search"];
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
            // Uniform attributed titles for every row: a paragraph
            // first-line indent gives the selected pill the same left
            // padding as unselected rows (plain titles get cell inset,
            // attributed ones start at the edge — mixing them made the
            // selected label hug the pill's left border).
            let text_color = if i == idx {
                NSColor::whiteColor()
            } else {
                NSColor::labelColor()
            };
            let paragraph = NSMutableParagraphStyle::new();
            paragraph.setFirstLineHeadIndent(10.0);
            paragraph.setAlignment(NSTextAlignment::Left);
            let font = NSFont::systemFontOfSize(13.5);
            let keys = [
                unsafe { NSForegroundColorAttributeName },
                unsafe { NSFontAttributeName },
                unsafe { NSParagraphStyleAttributeName },
            ];
            let objs: [&AnyObject; 3] = [&*text_color, &*font, &*paragraph];
            let attrs: Retained<NSDictionary<NSString, AnyObject>> =
                NSDictionary::from_slices(&keys, &objs);
            let attr = unsafe {
                NSAttributedString::initWithString_attributes(
                    NSAttributedString::alloc(),
                    &NSString::from_str(titles[i]),
                    Some(&attrs),
                )
            };
            btn.setAttributedTitle(&attr);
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
        let names = ["general", "keyboard shortcuts", "clipboard", "search"];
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

}
