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
    NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType, NSBorderType, NSColor,
    NSDragOperation,
    NSEvent, NSEventMask,
    NSFocusRingType, NSFont, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSMenu,
    NSPanel, NSScreen, NSScrollView, NSStatusBar, NSTableColumn,
    NSTableColumnResizingOptions, NSTableView, NSTableViewSelectionHighlightStyle, NSTextField,
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
    NSFontWeightMedium, NSStatusWindowLevel,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSIndexSet, NSInteger, NSObjectProtocol, NSPoint, NSRange,
    NSRect, NSSize, NSString, NSTimer,
};

use objc2_quick_look_ui::QLPreviewPanel;
use crate::features::apps::{filter_apps, scan_apps, token_score, MAX_ROWS};
use crate::features::calculator::{eval_calc, format_num};
use crate::features::clipboard::{ClipKind, CLIP_EXPANDED_H, CLIP_ROW_H};
use crate::core::config::{save_shortcut, Shortcut, MOD_ALT, MOD_CMD, MOD_CTRL};
use crate::features::emoji::{
    emoji_category, EmojiRow, EMOJI_CATEGORIES, EMOJI_COLS, EMOJI_HEADER_H, EMOJI_ROW_H,
};
use crate::features::emoji::data::EMOJI;
use crate::core::input::{
    ax_trusted, install_tap, mods_of, CGEventGetIntegerValueField, CGPathCreateWithRoundedRect,
    CGPathRelease, TAP_PORT,
};
use crate::core::controller::SpotController;

pub(crate) const WIDTH: f64 = 680.0;
pub(crate) const SEARCH_H: f64 = 66.0;
pub(crate) const ROW_H: f64 = 48.0;
/// Horizontal inset of the results scroll view inside the panel.
pub(crate) const ROW_INSET: f64 = 18.0;
/// Width shared by scroll view, table, column, and every row view
/// (panel width minus both insets). Row labels are sized from this
/// so they can never overflow the row.
pub(crate) const ROW_W: f64 = WIDTH - 2.0 * ROW_INSET;
/// NSTableView insets row-view content by ~18pt on the leading edge
/// (measured), while its selection highlight is drawn unshifted.
/// Row subviews are therefore created shifted left by this amount
/// so icons/labels land at their designed positions and the
/// highlight stays symmetric.
pub(crate) const ROW_SHIFT: f64 = -ROW_INSET;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Mode {
    #[default]
    Apps,
    Clipboard,
    Emoji,
}

/// What an Apps-mode table row represents (context menu / drag support).
pub(crate) enum RowKind {
    Calc(f64),
    App(std::path::PathBuf),
    Extra(crate::features::search::SearchResult),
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

pub mod actions;
pub mod build;
pub mod filter;
pub mod layout;
pub mod row;

pub(crate) use row::make_apps_row;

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

}
