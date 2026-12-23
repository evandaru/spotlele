//! Panel sizing and positioning: height calculation, frame layout, resize.
use super::*;

impl SpotController {
    pub(crate) fn panel_height(&self) -> f64 {
        let ivars = self.ivars();
        let n = ivars.results.borrow().len();
        match ivars.mode.get() {
            Mode::Apps => {
                let total = n
                    + if ivars.calc_result.get().is_some() { 1 } else { 0 }
                    + ivars.extras.borrow().len()
                    + ivars.sync_extras.borrow().len();
                if total > 0 {
                    // Generous bottom padding so the last row's
                    // subtitle never feels clipped by the panel edge.
                    SEARCH_H + total.min(MAX_ROWS) as f64 * ROW_H + 28.0
                } else if self.query_is_empty() {
                    SEARCH_H
                } else {
                    SEARCH_H + 40.0
                }
            }
            Mode::Clipboard => {
                if n > 0 {
                    let extra = if self.selected_clip_is_image() {
                        CLIP_EXPANDED_H - CLIP_ROW_H
                    } else {
                        0.0
                    };
                    SEARCH_H + n.min(7) as f64 * CLIP_ROW_H + 20.0 + extra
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
                            EmojiRow::Items(..) => EMOJI_ROW_H,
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
            // Search icon/field stay vertically centered in the
            // (taller) search zone at the top of the panel.
            m.setFrame(NSRect::new(
                NSPoint::new(18.0, h - SEARCH_H + (SEARCH_H - 24.0) / 2.0),
                NSSize::new(24.0, 24.0),
            ));
        }
        if let Some(s) = ivars.search.get() {
            // Frame height matches the font's line height and the frame is
            // centered in the search zone, so glyphs sit optically centered.
            s.setFrame(NSRect::new(
                NSPoint::new(54.0, h - SEARCH_H + (SEARCH_H - 26.0) / 2.0),
                NSSize::new(WIDTH - 74.0, 26.0),
            ));
        }
        let n = match ivars.mode.get() {
            Mode::Apps => {
                ivars.results.borrow().len()
                    + if ivars.calc_result.get().is_some() { 1 } else { 0 }
                    + ivars.extras.borrow().len()
                    + ivars.sync_extras.borrow().len()
            }
            Mode::Clipboard => ivars.results.borrow().len(),
            Mode::Emoji => ivars.emoji_rows.borrow().len(),
        };
        if let Some(scroll) = ivars.scroll.get() {
            scroll.setHidden(n == 0);
            // Row subviews are shifted left by ROW_INSET at creation
            // (see ROW_SHIFT in panel/mod.rs): NSTableView insets row
            // content ~18pt, which the shift compensates while the
            // table-drawn selection highlight stays symmetric.
            scroll.setFrame(NSRect::new(
                NSPoint::new(ROW_INSET, 12.0),
                NSSize::new(ROW_W, (h - SEARCH_H - 12.0).max(0.0)),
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

}
