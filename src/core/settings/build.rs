//! Settings window construction: sidebar, detail pages (General,
//! Keyboard Shortcuts, Clipboard, Search), and initial placement.

use super::*;

impl SpotController {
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
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Spotlele Settings"));
        window.setContentMinSize(NSSize::new(680.0, 500.0));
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
        sidebar_bg.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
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
        search.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinYMargin | NSAutoresizingMaskOptions::ViewMaxXMargin,
        );
        unsafe { content.addSubview(&search) };

        let mut sidebar_btns: Vec<Retained<NSButton>> = Vec::new();
        for (i, (title, symbol)) in [
            ("General", "gearshape"),
            ("Keyboard Shortcuts", "keyboard"),
            ("Clipboard", "doc.on.clipboard"),
            ("Search", "magnifyingglass"),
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
            btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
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
        detail.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        unsafe { content.addSubview(&detail) };

        let mk_page = |detail: &NSView| -> Retained<NSView> {
            let page = unsafe {
                NSView::initWithFrame(
                    NSView::alloc(mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(detail_w, h)),
                )
            };
            page.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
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
        ap_note.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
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
        about_desc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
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
        about_sub.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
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
            btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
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
        reset.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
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
        desc.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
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
        formats.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        unsafe { card_history.addSubview(&formats) };

        // Search page
        let page_search = mk_page(&detail);
        settings_label(&page_search, "Search Categories", 20.0, 466.0, 340.0, 20.0, true);
        let card_search = settings_card(&page_search, 16.0, 126.0, 488.0, 324.0, &ivars.settings_cards);
        settings_label(&card_search, "Show results from", 16.0, 282.0, 300.0, 13.5, true);
        let row_h = 32.0;
        let top_y = 238.0;
        let mut chk_btns: Vec<Retained<NSButton>> = Vec::new();
        let apps_btn = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Applications (always on)"),
                Some(self),
                None,
                mtm,
            )
        };
        apps_btn.setButtonType(NSButtonType::Switch);
        apps_btn.setState(1);
        apps_btn.setEnabled(false);
        apps_btn.setFrame(NSRect::new(
            NSPoint::new(12.0, top_y),
            NSSize::new(456.0, 26.0),
        ));
        apps_btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        unsafe { card_search.addSubview(&apps_btn) };
        chk_btns.push(apps_btn);
        let cats_now = ivars.search_cats.borrow().clone();
        for (i, (id, title)) in crate::core::config::SEARCH_CAT_DEFS.iter().enumerate() {
            let btn = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    Some(self),
                    Some(sel!(searchCatToggled:)),
                    mtm,
                )
            };
            btn.setButtonType(NSButtonType::Switch);
            btn.setState(if cats_now.enabled(id) { 1 } else { 0 });
            btn.setTag((i + 1) as NSInteger);
            btn.setFrame(NSRect::new(
                NSPoint::new(12.0, top_y - row_h * (i as f64 + 1.0)),
                NSSize::new(456.0, 26.0),
            ));
            btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            unsafe { card_search.addSubview(&btn) };
            chk_btns.push(btn);
        }
        let search_note = NSTextField::labelWithString(
            ns_string!("File results use the macOS index — nothing extra is scanned or stored."),
            mtm,
        );
        search_note.setFrame(NSRect::new(
            NSPoint::new(16.0, 12.0),
            NSSize::new(456.0, 15.0),
        ));
        search_note.setFont(Some(&NSFont::systemFontOfSize(11.0)));
        search_note.setTextColor(Some(&NSColor::secondaryLabelColor()));
        search_note.setMaximumNumberOfLines(1);
        search_note.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        search_note.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        unsafe { card_search.addSubview(&search_note) };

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
        let _ = ivars.page_search.set(page_search);
        *ivars.search_chk_btns.borrow_mut() = chk_btns;
        self.show_settings_page(0);
    }
}
