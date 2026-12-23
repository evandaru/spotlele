pub mod data;

// Emoji picker data: categories, grid navigation, and row rendering.

use objc2::rc::Retained;
use objc2::{msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSButton, NSColor, NSFont, NSFontWeightSemibold,
    NSLineBreakMode, NSTextField, NSView,
};
use objc2_foundation::{NSInteger, NSPoint, NSRect, NSSize, NSString};

use crate::core::controller::SpotController;
use crate::core::panel::WIDTH;
use crate::features::emoji::data::EMOJI;

#[derive(Clone)]
pub(crate) enum EmojiRow {
    Header(String),
    /// Start index into the flat emoji results for this grid row.
    Items(usize),
}

pub(crate) const EMOJI_CATEGORIES: [&str; 7] = [
    "Smileys & People",
    "Animals & Nature",
    "Food & Drink",
    "Activities",
    "Travel & Places",
    "Objects",
    "Symbols",
];

pub(crate) fn emoji_category(cp: u32) -> &'static str {
    match cp {
        0x1F600..=0x1F64F
        | 0x1F9D0..=0x1F9FF
        | 0x1F466..=0x1F487
        | 0x1F44B..=0x1F450
        | 0x1F90C..=0x1F93A
        | 0x1FAF0..=0x1FAF6
        | 0x261D
        | 0x270A..=0x270D => "Smileys & People",
        0x1F34E..=0x1F37F | 0x1F9C8..=0x1F9CF => "Food & Drink",
        0x1F400..=0x1F43F
        | 0x1F980..=0x1F9CF
        | 0x1FAB0..=0x1FABF
        | 0x1F331..=0x1F33F
        | 0x1F324..=0x1F32F
        | 0x1F300..=0x1F30F
        | 0x2600..=0x2605
        | 0x2614..=0x2615
        | 0x26C4..=0x26C5
        | 0x26C8
        | 0x26CE..=0x26CF
        | 0x26D4
        | 0x26EA
        | 0x26F2..=0x26F3 => "Animals & Nature",
        0x1F3A0..=0x1F3C4 | 0x1F3C6..=0x1F3CC | 0x1F93B..=0x1F945 | 0x26BD..=0x26BE => {
            "Activities"
        }
        0x1F3E0..=0x1F3F5 | 0x1F680..=0x1F6FF | 0x2708 | 0x26F9 => "Travel & Places",
        0x1F300..=0x1F5FF | 0x1F000..=0x1F0FF | 0x1F900..=0x1F9FF | 0x1FA70..=0x1FAFF
        | 0x2300..=0x23FF => "Objects",
        _ => "Symbols",
    }
}

// ---------------------------------------------------------------------------
pub(crate) const EMOJI_COLS: usize = 10;
pub(crate) const EMOJI_HEADER_H: f64 = 30.0;
pub(crate) const EMOJI_ROW_H: f64 = 48.0;

impl SpotController {
    pub(crate) fn emoji_table_row(&self, flat_pos: usize) -> usize {
        let rows = self.ivars().emoji_rows.borrow();
        for (idx, r) in rows.iter().enumerate() {
            if let EmojiRow::Items(start) = r {
                if flat_pos >= *start && flat_pos < start + EMOJI_COLS {
                    return idx;
                }
            }
        }
        rows.len().saturating_sub(1)
    }

    pub(crate) fn move_emoji(&self, delta: i32) {
        let ivars = self.ivars();
        let n = ivars.results.borrow().len();
        if n == 0 {
            return;
        }
        let cur = ivars.selected_emoji.get() as i32;
        let next = (cur + delta).clamp(0, n as i32 - 1) as usize;
        ivars.selected_emoji.set(next);
        self.select_row(self.emoji_table_row(next));
        self.table().reloadData();
    }

    pub(crate) fn activate_emoji_index(&self, result_idx: usize) {
        let ivars = self.ivars();
        let glyph = {
            let results = ivars.results.borrow();
            let Some(&emoji_idx) = results.get(result_idx) else {
                return;
            };
            EMOJI.get(emoji_idx).map(|(g, _)| *g)
        };
        let Some(glyph) = glyph else { return };
        self.copy_and_paste(glyph);
    }

}

pub(crate) fn make_emoji_row(ctrl: &SpotController, row: NSInteger) -> Option<Retained<NSView>> {
    let ivars = ctrl.ivars();

                match ivars.emoji_rows.borrow().get(row as usize).cloned() {
                    Some(EmojiRow::Header(name)) => {
                        let mtm = ctrl.mtm();
                        let view = unsafe {
                            NSView::initWithFrame(
                                NSView::alloc(mtm),
                                NSRect::new(
                                    NSPoint::new(0.0, 0.0),
                                    NSSize::new(WIDTH - 20.0, EMOJI_HEADER_H),
                                ),
                            )
                        };
                        let label = NSTextField::labelWithString(
                            &NSString::from_str(&name.to_uppercase()),
                            mtm,
                        );
                        label.setFrame(NSRect::new(
                            NSPoint::new(14.0, 7.0),
                            NSSize::new(WIDTH - 40.0, 16.0),
                        ));
                        let font = unsafe {
                            NSFont::systemFontOfSize_weight(11.5, NSFontWeightSemibold)
                        };
                        label.setFont(Some(&font));
                        label.setTextColor(Some(&NSColor::secondaryLabelColor()));
                        label.setMaximumNumberOfLines(1);
                        label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                        unsafe { view.addSubview(&label) };
                        Some(view)
                    }
                    Some(EmojiRow::Items(start)) => {
                        let mtm = ctrl.mtm();
                        let view = unsafe {
                            NSView::initWithFrame(
                                NSView::alloc(mtm),
                                NSRect::new(
                                    NSPoint::new(0.0, 0.0),
                                    NSSize::new(WIDTH - 20.0, EMOJI_ROW_H),
                                ),
                            )
                        };
                        let results = ivars.results.borrow();
                        let selected = ivars.selected_emoji.get();
                        let font = NSFont::systemFontOfSize(26.0);
                        for col in 0..EMOJI_COLS {
                            let pos = start + col;
                            let Some(&emoji_idx) = results.get(pos) else {
                                break;
                            };
                            let (glyph, _) = EMOJI[emoji_idx];
                            let button = unsafe {
                                NSButton::initWithFrame(
                                    NSButton::alloc(mtm),
                                    NSRect::new(
                                        NSPoint::new(10.0 + col as f64 * 64.0, 2.0),
                                        NSSize::new(56.0, EMOJI_ROW_H - 4.0),
                                    ),
                                )
                            };
                            button.setTitle(&NSString::from_str(glyph));
                            button.setFont(Some(&font));
                            button.setBordered(false);
                            button.setTag(pos as NSInteger);
                            unsafe {
                                button.setTarget(Some(ctrl));
                                button.setAction(Some(sel!(emojiClicked:)));
                            }
                            if pos == selected {
                                button.setWantsLayer(true);
                                if let Some(layer) = button.layer() {
                                    let bg =
                                        NSColor::unemphasizedSelectedContentBackgroundColor();
                                    let cg = bg.CGColor();
                                    unsafe {
                                        let _: () = msg_send![&*layer,
                                            setBackgroundColor: Retained::as_ptr(&cg)];
                                        let _: () =
                                            msg_send![&*layer, setCornerRadius: 8.0f64];
                                    }
                                }
                            }
                            unsafe { view.addSubview(&button) };
                        }
                        Some(view)
                    }
                    None => None,
                }
}
