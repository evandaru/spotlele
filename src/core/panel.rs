//! Search panel window: layout, filtering, keyboard navigation,
//! activation, and the main UI construction (build_ui).

use std::ptr::{self, NonNull};
use std::process::Command;
use std::sync::atomic::Ordering;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBorderType, NSColor,
    NSEvent, NSEventMask,
    NSFocusRingType, NSFont, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSMenu,
    NSMenuItem, NSPanel, NSScreen, NSScrollView, NSStatusBar, NSTableColumn,
    NSTableColumnResizingOptions, NSTableView, NSTableViewSelectionHighlightStyle, NSTextField,
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
    NSFontWeightMedium, NSStatusWindowLevel,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSIndexSet, NSInteger, NSObjectProtocol, NSPoint,
    NSRect, NSSize, NSString, NSTimer,
};

use crate::features::apps::{filter_apps, scan_apps, token_score, MAX_ROWS};
use crate::features::calculator::{eval_calc, format_num};
use crate::features::clipboard::{ClipKind, CLIP_ROW_H};
use crate::core::config::{save_shortcut, Shortcut, MOD_ALT, MOD_CMD, MOD_CTRL};
use crate::features::emoji::{
    emoji_category, EmojiRow, EMOJI_CATEGORIES, EMOJI_COLS, EMOJI_HEADER_H, EMOJI_ROW_H,
};
use crate::features::emoji::data::EMOJI;
use crate::core::input::{
    ax_trusted, install_tap, mods_of, CGPathCreateWithRoundedRect, CGPathRelease, TAP_PORT,
};
use crate::core::controller::SpotController;

pub(crate) const WIDTH: f64 = 680.0;
pub(crate) const SEARCH_H: f64 = 56.0;
pub(crate) const ROW_H: f64 = 48.0;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Mode {
    #[default]
    Apps,
    Clipboard,
    Emoji,
}

#[derive(Debug, Default)]
pub(crate) struct SpotPanelIvars {}

define_class!(
    // SAFETY:
    // - NSPanel has no subclassing restrictions relevant here.
    // - MainThreadOnly: panels only live on the main thread.
    // - SpotPanel does not implement Drop.
    #[unsafe(super = NSPanel)]
    #[thread_kind = MainThreadOnly]
    #[ivars = SpotPanelIvars]
    pub(crate) struct SpotPanel;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for SpotPanel {}

    impl SpotPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }
    }
);

// ---------------------------------------------------------------------------
// Controller: NSApplication + NSWindow + NSTextField + NSTableView delegates
// ---------------------------------------------------------------------------


impl SpotController {
    pub(crate) fn panel(&self) -> &Retained<SpotPanel> {
        self.ivars().panel.get().expect("panel built")
    }

    pub(crate) fn table(&self) -> &Retained<NSTableView> {
        self.ivars().table.get().expect("table built")
    }

    pub(crate) fn query_is_empty(&self) -> bool {
        match self.ivars().search.get() {
            Some(search) => search.stringValue().to_string().trim().is_empty(),
            None => true,
        }
    }

    pub(crate) fn panel_height(&self) -> f64 {
        let ivars = self.ivars();
        let n = ivars.results.borrow().len();
        match ivars.mode.get() {
            Mode::Apps => {
                let total = n + if ivars.calc_result.get().is_some() { 1 } else { 0 };
                if total > 0 {
                    SEARCH_H + total as f64 * ROW_H + 12.0
                } else if self.query_is_empty() {
                    // Empty state: just the pill search bar, no results list.
                    SEARCH_H
                } else {
                    SEARCH_H + 40.0
                }
            }
            Mode::Clipboard => {
                if n > 0 {
                    SEARCH_H + n.min(7) as f64 * CLIP_ROW_H + 12.0
                } else {
                    SEARCH_H + 40.0
                }
            }
            Mode::Emoji => {
                let rows = ivars.emoji_rows.borrow();
                if rows.is_empty() {
                    SEARCH_H + 40.0
                } else {
                    let mut h = 0.0f64;
                    for r in rows.iter() {
                        h += match r {
                            EmojiRow::Header(_) => EMOJI_HEADER_H,
                            EmojiRow::Items(_) => EMOJI_ROW_H,
                        };
                        if h >= 260.0 {
                            break;
                        }
                    }
                    SEARCH_H + h.min(260.0) + 12.0
                }
            }
        }
    }

    pub(crate) fn layout(&self) {
        let ivars = self.ivars();
        let h = self.panel_height();
        let Some(content) = self.panel().contentView() else {
            return;
        };
        content.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(WIDTH, h),
        ));
        // Pill shape for the search-only empty state, rounded card otherwise.
        // The visual-effect backdrop ignores the layer's own corner radius,
        // so clip the whole content view with a rounded-rect shape mask.
        let radius = if h <= SEARCH_H + 1.0 { h / 2.0 } else { 18.0 };
        if let Some(layer) = content.layer() {
            let border = NSColor::labelColor().colorWithAlphaComponent(0.14);
            let cg = border.CGColor();
            unsafe {
                let _: () = msg_send![&*layer, setCornerRadius: radius];
                let _: () = msg_send![&*layer, setBorderWidth: 1.0f64];
                let _: () = msg_send![&*layer, setBorderColor: Retained::as_ptr(&cg)];
                if let Some(cls) = objc2::runtime::AnyClass::get(c"CAShapeLayer") {
                    let shape: Retained<AnyObject> = msg_send![cls, layer];
                    let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, h));
                    let _: () = msg_send![&*shape, setFrame: bounds];
                    let path = CGPathCreateWithRoundedRect(bounds, radius, radius, ptr::null());
                    if !path.is_null() {
                        let _: () = msg_send![&*shape, setPath: path];
                        CGPathRelease(path);
                    }
                    let _: () = msg_send![&*layer, setMask: &*shape];
                }
            }
        }
        if let Some(m) = ivars.magnifier.get() {
            m.setFrame(NSRect::new(
                NSPoint::new(18.0, h - 40.0),
                NSSize::new(24.0, 24.0),
            ));
        }
        if let Some(s) = ivars.search.get() {
            // Frame height matches the font's line height and the frame is
            // centered in the search zone, so glyphs sit optically centered.
            s.setFrame(NSRect::new(
                NSPoint::new(54.0, h - 41.0),
                NSSize::new(WIDTH - 74.0, 26.0),
            ));
        }
        let n = match ivars.mode.get() {
            Mode::Apps => {
                ivars.results.borrow().len()
                    + if ivars.calc_result.get().is_some() { 1 } else { 0 }
            }
            Mode::Clipboard => ivars.results.borrow().len(),
            Mode::Emoji => ivars.emoji_rows.borrow().len(),
        };
        if let Some(scroll) = ivars.scroll.get() {
            scroll.setHidden(n == 0);
            scroll.setFrame(NSRect::new(
                NSPoint::new(18.0, 12.0),
                NSSize::new(WIDTH - 36.0, (h - SEARCH_H - 12.0).max(0.0)),
            ));
        }
        if let Some(hint) = ivars.hint.get() {
            let (show_hint, text): (bool, &str) = if n > 0 {
                (false, "")
            } else {
                match ivars.mode.get() {
                    Mode::Apps => {
                        if self.query_is_empty() {
                            (false, "")
                        } else {
                            (true, "No applications found")
                        }
                    }
                    Mode::Clipboard => {
                        if self.query_is_empty() {
                            (true, "Clipboard history is empty — copy some text first")
                        } else {
                            (true, "No matches in clipboard history")
                        }
                    }
                    Mode::Emoji => (true, "No emoji found"),
                }
            };
            hint.setHidden(!show_hint);
            hint.setStringValue(&NSString::from_str(text));
            hint.setFrame(NSRect::new(
                NSPoint::new(18.0, 14.0),
                NSSize::new(WIDTH - 36.0, 20.0),
            ));
        }
    }

    /// Resize the panel keeping its top edge fixed.
    pub(crate) fn resize_panel(&self) {
        let panel = self.panel();
        let h = self.panel_height();
        let mut frame = panel.frame();
        frame.origin.y = frame.origin.y + frame.size.height - h;
        frame.size = NSSize::new(WIDTH, h);
        panel.setFrame_display(frame, true);
        self.layout();
    }

    pub(crate) fn apply_filter(&self) {
        let ivars = self.ivars();
        let query = ivars
            .search
            .get()
            .map(|s| s.stringValue().to_string())
            .unwrap_or_default();
        let query_empty = query.trim().is_empty();
        let mut new_emoji_rows: Vec<EmojiRow> = Vec::new();
        let res: Vec<usize> = match ivars.mode.get() {
            Mode::Apps => {
                ivars
                    .calc_result
                    .set(if query_empty { None } else { eval_calc(&query) });
                if query_empty {
                    Vec::new()
                } else {
                    let apps = ivars.apps.borrow();
                    filter_apps(&apps, &query)
                }
            }
            Mode::Clipboard => {
                let tokens: Vec<String> = query
                    .to_lowercase()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
                let clip = ivars.clipboard.borrow();
                clip.iter()
                    .enumerate()
                    .filter(|(_, e)| match &e.kind {
                        ClipKind::Text(t) => {
                            let lower = t.to_lowercase();
                            tokens.iter().all(|t| lower.contains(t.as_str()))
                        }
                        ClipKind::Image(..) => {
                            tokens.iter().all(|t| "image".contains(t.as_str()))
                        }
                    })
                    .map(|(i, _)| i)
                    .collect()
            }
            Mode::Emoji => {
                if query_empty {
                    // Frequently used (curated head of the table), then the
                    // full list grouped by category.
                    let mut flat: Vec<usize> = (0..EMOJI.len().min(120)).collect();
                    new_emoji_rows.push(EmojiRow::Header("Frequently Used".to_string()));
                    for start in (0..flat.len()).step_by(EMOJI_COLS) {
                        new_emoji_rows.push(EmojiRow::Items(start));
                    }
                    for cat in EMOJI_CATEGORIES {
                        let idxs: Vec<usize> = EMOJI
                            .iter()
                            .enumerate()
                            .filter(|(_, (glyph, _))| {
                                let cp = glyph.chars().next().map(|c| c as u32).unwrap_or(0);
                                emoji_category(cp) == cat
                            })
                            .map(|(i, _)| i)
                            .collect();
                        if idxs.is_empty() {
                            continue;
                        }
                        new_emoji_rows.push(EmojiRow::Header(cat.to_string()));
                        let base = flat.len();
                        flat.extend(idxs.iter().copied());
                        for off in (0..idxs.len()).step_by(EMOJI_COLS) {
                            new_emoji_rows.push(EmojiRow::Items(base + off));
                        }
                    }
                    flat
                } else {
                    let tokens: Vec<String> = query
                        .to_lowercase()
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect();
                    let needle = query.trim();
                    let mut scored: Vec<(i64, usize)> = EMOJI
                        .iter()
                        .enumerate()
                        .filter_map(|(i, (glyph, kw))| {
                            let mut sum: i64 = 0;
                            for t in &tokens {
                                let score = token_score(t, kw)?;
                                // Drop weak subsequence-only matches (noise).
                                if score < 500 && !glyph.contains(t.as_str()) {
                                    return None;
                                }
                                sum += score as i64;
                            }
                            if glyph.contains(needle) {
                                sum += 5000;
                            }
                            Some((sum, i))
                        })
                        .collect();
                    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                    let flat: Vec<usize> = scored.into_iter().map(|(_, i)| i).collect();
                    if !flat.is_empty() {
                        new_emoji_rows.push(EmojiRow::Header("Results".to_string()));
                        for start in (0..flat.len()).step_by(EMOJI_COLS) {
                            new_emoji_rows.push(EmojiRow::Items(start));
                        }
                    }
                    flat
                }
            }
        };
        *ivars.results.borrow_mut() = res;
        if ivars.mode.get() == Mode::Emoji {
            *ivars.emoji_rows.borrow_mut() = new_emoji_rows;
        }
        ivars.selected_emoji.set(0);
        let table = self.table().clone();
        table.setRowHeight(match ivars.mode.get() {
            Mode::Apps => ROW_H,
            Mode::Clipboard => CLIP_ROW_H,
            Mode::Emoji => EMOJI_ROW_H,
        });
        table.setSelectionHighlightStyle(match ivars.mode.get() {
            Mode::Emoji => NSTableViewSelectionHighlightStyle::None,
            _ => NSTableViewSelectionHighlightStyle::Regular,
        });
        table.reloadData();
        let has_rows = !ivars.results.borrow().is_empty()
            || (ivars.mode.get() == Mode::Apps && ivars.calc_result.get().is_some());
        if has_rows {
            if ivars.mode.get() == Mode::Emoji {
                // Select without scrolling so the category header stays visible.
                let row = self.emoji_table_row(0);
                self.table()
                    .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
            } else {
                self.select_row(0);
            }
        }
        self.resize_panel();
    }

    pub(crate) fn select_row(&self, row: usize) {
        let table = self.table();
        table.selectRowIndexes_byExtendingSelection(
            &NSIndexSet::indexSetWithIndex(row),
            false,
        );
        table.scrollRowToVisible(row as NSInteger);
    }

    pub(crate) fn move_selection(&self, delta: i32) {
        let ivars = self.ivars();
        if ivars.mode.get() == Mode::Emoji {
            self.move_emoji(delta);
            return;
        }
        let n = ivars.results.borrow().len();
        if n == 0 {
            return;
        }
        let cur = self.table().selectedRow();
        let next = if cur < 0 {
            0
        } else {
            (cur as i32 + delta).clamp(0, n as i32 - 1) as usize
        };
        self.select_row(next);
    }

    pub(crate) fn toggle_panel(&self) {
        self.toggle_mode(Mode::Apps);
    }

    pub(crate) fn toggle_mode(&self, mode: Mode) {
        let ivars = self.ivars();
        if ivars.visible.get() && ivars.mode.get() == mode {
            self.hide_panel();
        } else {
            self.show_panel_mode(mode);
        }
    }

    pub(crate) fn show_panel_mode(&self, mode: Mode) {
        let ivars = self.ivars();
        ivars.mode.set(mode);
        if mode == Mode::Apps {
            *ivars.apps.borrow_mut() = scan_apps();
        }
        if let Some(search) = ivars.search.get() {
            search.setStringValue(ns_string!(""));
            let placeholder = match mode {
                Mode::Apps => "Search applications",
                Mode::Clipboard => "Search clipboard…",
                Mode::Emoji => "Search emoji…",
            };
            search.setPlaceholderString(Some(&NSString::from_str(placeholder)));
        }
        ivars.visible.set(true);
        self.apply_filter();

        let panel = self.panel();
        let h = self.panel_height();
        if let Some(screen) = NSScreen::mainScreen(self.mtm()) {
            let vf = screen.visibleFrame();
            let x = vf.origin.x + (vf.size.width - WIDTH) / 2.0;
            let top = vf.origin.y + vf.size.height - vf.size.height * 0.16;
            panel.setFrame_display(
                NSRect::new(NSPoint::new(x, top - h), NSSize::new(WIDTH, h)),
                false,
            );
        }
        self.layout();
        panel.makeKeyAndOrderFront(None);
        if let Some(search) = ivars.search.get() {
            search.becomeFirstResponder();
        }
        // Permission may have been granted while we were running: retry.
        if TAP_PORT.load(Ordering::Relaxed).is_null() && ax_trusted() {
            install_tap(self);
        }
    }

    pub(crate) fn hide_panel(&self) {
        let ivars = self.ivars();
        if !ivars.visible.get() {
            return;
        }
        ivars.visible.set(false);
        self.panel().orderOut(None);
    }

    /// Enter / double-click: dispatch on the current mode.
    pub(crate) fn launch_selected_row(&self) {
        let ivars = self.ivars();
        match ivars.mode.get() {
            Mode::Apps => {
                if self.table().selectedRow() == 0 {
                    if let Some(v) = ivars.calc_result.get() {
                        self.copy_text_only(&format_num(v));
                        return;
                    }
                }
                let row = self.table().selectedRow();
                let path = {
                    let results = ivars.results.borrow();
                    let idx = if row >= 0 {
                        results.get(row as usize).copied()
                    } else {
                        results.first().copied()
                    };
                    let Some(idx) = idx else { return };
                    ivars.apps.borrow().get(idx).map(|a| a.path.clone())
                };
                let Some(path) = path else { return };
                self.hide_panel();
                let _ = Command::new("/usr/bin/open").arg(&path).spawn();
            }
            Mode::Clipboard => {
                let row = self.table().selectedRow();
                let kind = {
                    let results = ivars.results.borrow();
                    let idx = if row >= 0 {
                        results.get(row as usize).copied()
                    } else {
                        results.first().copied()
                    };
                    let Some(idx) = idx else { return };
                    let mut clip = ivars.clipboard.borrow_mut();
                    if idx >= clip.len() {
                        return;
                    }
                    let entry = clip.remove(idx);
                    let kind = entry.kind.clone();
                    clip.insert(0, entry);
                    kind
                };
                match kind {
                    ClipKind::Text(t) => self.copy_and_paste(&t),
                    ClipKind::Image(bytes, ty) => self.copy_image_and_paste(&bytes, &ty),
                }
            }
            Mode::Emoji => {
                let idx = ivars.selected_emoji.get();
                self.activate_emoji_index(idx);
            }
        }
    }

    pub(crate) fn build_ui(&self, mtm: MainThreadMarker) {
        let ivars = self.ivars();

        // --- Panel -------------------------------------------------------
        let allocated = SpotPanel::alloc(mtm).set_ivars(SpotPanelIvars::default());
        let panel: Retained<SpotPanel> = unsafe {
            msg_send![super(allocated),
                initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, SEARCH_H)),
                styleMask: NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false]
        };
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setLevel(NSStatusWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel.setHidesOnDeactivate(false);
        panel.setFloatingPanel(true);
        panel.setDelegate(Some(ProtocolObject::from_ref(self)));

        // --- Frosted-glass backdrop ---------------------------------------
        let effect = unsafe {
            NSVisualEffectView::initWithFrame(
                NSVisualEffectView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, SEARCH_H)),
            )
        };
        effect.setMaterial(NSVisualEffectMaterial::HUDWindow);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::Active);
        effect.setWantsLayer(true);
        if let Some(layer) = effect.layer() {
            unsafe {
                let _: () = msg_send![&*layer, setCornerRadius: 14.0f64];
                let _: () = msg_send![&*layer, setMasksToBounds: true];
            }
        }
        // The visual-effect backdrop ignores clipping on its own layer, so
        // host it in a plain container and mask/round the container instead.
        let container = unsafe {
            NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, SEARCH_H)),
            )
        };
        container.setWantsLayer(true);
        if let Some(layer) = container.layer() {
            unsafe {
                let _: () = msg_send![&*layer, setMasksToBounds: true];
            }
        }
        effect.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        unsafe { container.addSubview(&effect) };
        panel.setContentView(Some(&container));

        // --- Magnifier icon -------------------------------------------------
        let magnifier = unsafe {
            NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                NSRect::new(NSPoint::new(18.0, SEARCH_H - 40.0), NSSize::new(24.0, 24.0)),
            )
        };
        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("magnifyingglass"),
            None,
        ) {
            magnifier.setImage(Some(&img));
        }
        magnifier.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        unsafe { container.addSubview(&magnifier) };

        // --- Search field ---------------------------------------------------
        let search = unsafe {
            NSTextField::initWithFrame(
                NSTextField::alloc(mtm),
                NSRect::new(
                    NSPoint::new(54.0, SEARCH_H - 41.0),
                    NSSize::new(WIDTH - 74.0, 26.0),
                ),
            )
        };
        search.setBordered(false);
        search.setDrawsBackground(false);
        search.setFocusRingType(NSFocusRingType::None);
        search.setPlaceholderString(Some(ns_string!("Search applications")));
        search.setFont(Some(&NSFont::systemFontOfSize(21.0)));
        search.setStringValue(ns_string!(""));
        unsafe { search.setDelegate(Some(ProtocolObject::from_ref(self))) };
        unsafe { container.addSubview(&search) };

        // --- Results table ----------------------------------------------------
        let table = unsafe {
            NSTableView::initWithFrame(
                NSTableView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(0.0, 0.0),
                    NSSize::new(WIDTH - 20.0, MAX_ROWS as f64 * ROW_H),
                ),
            )
        };
        let column = unsafe {
            NSTableColumn::initWithIdentifier(
                NSTableColumn::alloc(mtm),
                ns_string!("app"),
            )
        };
        column.setWidth(WIDTH - 36.0);
        column.setResizingMask(NSTableColumnResizingOptions::AutoresizingMask);
        column.setEditable(false);
        unsafe { table.addTableColumn(&column) };
        table.setHeaderView(None);
        table.setRowHeight(ROW_H);
        table.setAllowsMultipleSelection(false);
        table.setAllowsEmptySelection(true);
        table.setSelectionHighlightStyle(NSTableViewSelectionHighlightStyle::Regular);
        table.setIntercellSpacing(NSSize::new(0.0, 0.0));
        table.setBackgroundColor(&NSColor::clearColor());
        unsafe { table.setDataSource(Some(ProtocolObject::from_ref(self))) };
        unsafe { table.setDelegate(Some(ProtocolObject::from_ref(self))) };
        unsafe { table.setTarget(Some(self)) };
        unsafe { table.setDoubleAction(Some(sel!(launchSelected:))) };

        let scroll = unsafe {
            NSScrollView::initWithFrame(
                NSScrollView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(10.0, 8.0),
                    NSSize::new(WIDTH - 20.0, MAX_ROWS as f64 * ROW_H),
                ),
            )
        };
        scroll.setBorderType(NSBorderType::NoBorder);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setDocumentView(Some(&table));
        unsafe { container.addSubview(&scroll) };

        // --- Empty-state hint -------------------------------------------------
        let hint = NSTextField::labelWithString(ns_string!("No applications found"), mtm);
        hint.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        hint.setTextColor(Some(&NSColor::secondaryLabelColor()));
        hint.setHidden(true);
        unsafe { container.addSubview(&hint) };

        // --- Status bar item + menu --------------------------------------------
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Spotlele"));
        let show_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Show Spotlele"),
                Some(sel!(toggleSpotlele:)),
                ns_string!(""),
            )
        };
        unsafe { show_item.setTarget(Some(self)) };
        let clip_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Clipboard History"),
                Some(sel!(toggleClipboard:)),
                ns_string!(""),
            )
        };
        unsafe { clip_item.setTarget(Some(self)) };
        let emoji_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Emoji Picker"),
                Some(sel!(toggleEmoji:)),
                ns_string!(""),
            )
        };
        unsafe { emoji_item.setTarget(Some(self)) };
        let shot_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Take Screenshot"),
                Some(sel!(takeScreenshot:)),
                ns_string!(""),
            )
        };
        unsafe { shot_item.setTarget(Some(self)) };
        let ax_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Open Accessibility Settings…"),
                Some(sel!(openAccessibilitySettings:)),
                ns_string!(""),
            )
        };
        unsafe { ax_item.setTarget(Some(self)) };
        let settings_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Settings…"),
                Some(sel!(openSettings:)),
                ns_string!(","),
            )
        };
        unsafe { settings_item.setTarget(Some(self)) };
        unsafe { menu.addItem(&NSMenuItem::separatorItem(mtm)) };
        let quit_item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Quit Spotlele"),
                Some(sel!(quitSpotlele:)),
                ns_string!(""),
            )
        };
        unsafe { quit_item.setTarget(Some(self)) };

        let item = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0);
        if let Some(button) = item.button(mtm) {
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                ns_string!("magnifyingglass"),
                None,
            ) {
                button.setImage(Some(&img));
            }
        }
        item.setMenu(Some(&menu));

        // --- Keyboard handling while the panel is key --------------------------
        // Up/Down/Tab move, Enter launches, Esc hides, Cmd+Space hides.
        let ctrl_ptr = self as *const SpotController as usize;
        let block = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let ctrl = unsafe { &*(ctrl_ptr as *const SpotController) };
            let ivars = ctrl.ivars();
            let ev = unsafe { event.as_ref() };

            // Shortcut recording from the Settings window.
            if let Some(slot) = ivars.recording.get() {
                if ev.keyCode() == 53 {
                    // Esc cancels recording.
                    ivars.recording.set(None);
                    ctrl.refresh_shortcut_buttons();
                } else {
                    let mods = mods_of(ev);
                    if mods & (MOD_CMD | MOD_CTRL | MOD_ALT) != 0 {
                        let sc = Shortcut {
                            keycode: ev.keyCode(),
                            mods,
                        };
                        ivars.shortcuts.borrow_mut().set(slot, sc);
                        save_shortcut(slot, sc);
                        ivars.recording.set(None);
                        ctrl.refresh_shortcut_buttons();
                    }
                }
                return ptr::null_mut();
            }

            if !ivars.visible.get() {
                return event.as_ptr();
            }
            let mode = ivars.mode.get();
            let kc = ev.keyCode();
            let mods = mods_of(ev);
            let shortcuts = *ivars.shortcuts.borrow();
            if shortcuts.screenshot.matches(kc, mods) {
                ctrl.take_screenshot();
                return ptr::null_mut();
            }
            if shortcuts.search.matches(kc, mods) {
                ctrl.toggle_mode(Mode::Apps);
                return ptr::null_mut();
            }
            if shortcuts.clipboard.matches(kc, mods) {
                ctrl.toggle_mode(Mode::Clipboard);
                return ptr::null_mut();
            }
            if shortcuts.emoji.matches(kc, mods) {
                ctrl.toggle_mode(Mode::Emoji);
                return ptr::null_mut();
            }
            // Clipboard quick-pick: Cmd+1..9 activates that entry.
            if mode == Mode::Clipboard && mods == MOD_CMD {
                let digit = match kc {
                    18 => Some(1usize),
                    19 => Some(2),
                    20 => Some(3),
                    21 => Some(4),
                    23 => Some(5),
                    22 => Some(6),
                    26 => Some(7),
                    28 => Some(8),
                    25 => Some(9),
                    _ => None,
                };
                if let Some(d) = digit {
                    if d <= ivars.results.borrow().len() {
                        ctrl.select_row(d - 1);
                        ctrl.launch_selected_row();
                    }
                    return ptr::null_mut();
                }
            }
            match kc {
                125 | 48 => {
                    ctrl.move_selection(if mode == Mode::Emoji { 10 } else { 1 });
                    ptr::null_mut()
                }
                126 => {
                    ctrl.move_selection(if mode == Mode::Emoji { -10 } else { -1 });
                    ptr::null_mut()
                }
                123 if mode == Mode::Emoji => {
                    ctrl.move_selection(-1);
                    ptr::null_mut()
                }
                124 if mode == Mode::Emoji => {
                    ctrl.move_selection(1);
                    ptr::null_mut()
                }
                53 => {
                    ctrl.hide_panel();
                    ptr::null_mut()
                }
                36 | 76 => {
                    ctrl.launch_selected_row();
                    ptr::null_mut()
                }
                _ => event.as_ptr(),
            }
        });
        let monitor =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block) };
        std::mem::forget(block); // the monitor owns a copy; keep our block alive forever

        // --- Clipboard history polling -------------------------------------------
        let timer_ctrl_ptr = self as *const SpotController as usize;
        let timer_block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            let ctrl = unsafe { &*(timer_ctrl_ptr as *const SpotController) };
            ctrl.poll_clipboard();
        });
        let clip_timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.7, true, &timer_block)
        };

        // --- Store everything ----------------------------------------------------
        let _ = ivars.panel.set(panel);
        let _ = ivars.search.set(search);
        let _ = ivars.magnifier.set(magnifier);
        let _ = ivars.scroll.set(scroll);
        let _ = ivars.hint.set(hint);
        let _ = ivars.table.set(table);
        let _ = ivars.status_item.set(item);
        let _ = ivars.clip_timer.set(clip_timer);
        if let Some(monitor) = monitor {
            let _ = ivars.monitor.set(monitor);
        }

        *ivars.apps.borrow_mut() = scan_apps();
        self.apply_filter();
        self.apply_appearance();
    }

}

pub(crate) fn make_apps_row(ctrl: &SpotController, row: NSInteger) -> Option<Retained<NSView>> {
    let ivars = ctrl.ivars();

            let calc_offset = if ivars.calc_result.get().is_some() { 1usize } else { 0 };
            if calc_offset == 1 && row == 0 {
                match ivars.calc_result.get() {
                    Some(result) => {
                        let mtm = ctrl.mtm();
                        let view = unsafe {
                            NSView::initWithFrame(
                                NSView::alloc(mtm),
                                NSRect::new(
                                    NSPoint::new(0.0, 0.0),
                                    NSSize::new(WIDTH - 20.0, ROW_H),
                                ),
                            )
                        };
                        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                            ns_string!("plus.forwardslash.minus"),
                            None,
                        ) {
                            let icon_view = unsafe {
                                NSImageView::initWithFrame(
                                    NSImageView::alloc(mtm),
                                    NSRect::new(
                                        NSPoint::new(12.0, 8.0),
                                        NSSize::new(32.0, 32.0),
                                    ),
                                )
                            };
                            icon_view.setImage(Some(&img));
                            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                            unsafe { view.addSubview(&icon_view) };
                        }
                        let main_label = NSTextField::labelWithString(
                            &NSString::from_str(&format!("= {}", format_num(result))),
                            mtm,
                        );
                        main_label.setFrame(NSRect::new(
                            NSPoint::new(58.0, ROW_H / 2.0 - 9.0),
                            NSSize::new(WIDTH - 90.0, 22.0),
                        ));
                        main_label.setFont(Some(&NSFont::boldSystemFontOfSize(17.0)));
                        main_label.setMaximumNumberOfLines(1);
                        main_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                        unsafe { view.addSubview(&main_label) };
                        Some(view)
                    }
                    None => None,
                }
            } else {
            let owned = ivars
                .results
                .borrow()
                .get((row as usize).saturating_sub(calc_offset))
                .copied()
                .and_then(|idx| {
                    ivars
                        .apps
                        .borrow()
                        .get(idx)
                        .map(|a| (a.name.clone(), a.path.clone(), a.subtitle.clone()))
                });
            match owned {
                None => None,
                Some((app_name, app_path, app_subtitle)) => {
            let mtm = ctrl.mtm();

            let view = unsafe {
                NSView::initWithFrame(
                    NSView::alloc(mtm),
                    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH - 20.0, ROW_H)),
                )
            };

            let icon = NSWorkspace::sharedWorkspace()
                .iconForFile(&NSString::from_str(app_path.to_str().unwrap_or("")));
            let icon_view = unsafe {
                NSImageView::initWithFrame(
                    NSImageView::alloc(mtm),
                    NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(32.0, 32.0)),
                )
            };
            icon_view.setImage(Some(&icon));
            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
            unsafe { view.addSubview(&icon_view) };

            let name_label = NSTextField::labelWithString(
                &NSString::from_str(&app_name),
                mtm,
            );
            name_label.setFrame(NSRect::new(
                NSPoint::new(58.0, ROW_H - 22.0),
                NSSize::new(WIDTH - 90.0, 18.0),
            ));
            let name_font =
                unsafe { NSFont::systemFontOfSize_weight(14.5, NSFontWeightMedium) };
            name_label.setFont(Some(&name_font));
            unsafe { view.addSubview(&name_label) };

            let sub_label = NSTextField::labelWithString(
                &NSString::from_str(&app_subtitle),
                mtm,
            );
            sub_label.setFrame(NSRect::new(
                NSPoint::new(58.0, 8.0),
                NSSize::new(WIDTH - 90.0, 18.0),
            ));
            sub_label.setFont(Some(&NSFont::systemFontOfSize(11.5)));
            sub_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
            unsafe { view.addSubview(&sub_label) };

            Some(view)
                }
            }
            }
}
