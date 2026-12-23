//! Clipboard history: text/image capture (polling NSGeneralPasteboard),
//! storage, copy-back, and panel rows.

use std::ptr;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel, AnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSColor, NSFont, NSImage, NSImageScaling, NSImageView, NSLineBreakMode, NSPasteboard,
    NSPasteboardType, NSTextAlignment, NSTextField, NSView,
};
#[allow(deprecated)]
use objc2_app_kit::NSStringPboardType;
use objc2_foundation::{ns_string, NSData, NSInteger, NSPoint, NSRect, NSSize, NSString};

use crate::core::panel::{Mode, ROW_SHIFT, ROW_W};
use crate::core::util::now_secs;
use crate::core::controller::SpotController;

#[derive(Clone)]
pub(crate) enum ClipKind {
    Text(String),
    /// Raw image bytes plus the canonical pasteboard type to write back
    /// (e.g. "public.png", "public.tiff", "public.jpeg").
    Image(Vec<u8>, String),
}

pub(crate) struct ClipEntry {
    pub(crate) kind: ClipKind,
    pub(crate) ts: i64, // unix seconds
}

pub(crate) const CLIP_IMAGE_MAX: usize = 10;
pub(crate) const CLIP_IMAGE_MAX_BYTES: usize = 10 * 1024 * 1024;

pub(crate) fn pboard_type_for(t: &str) -> &'static NSPasteboardType {
    // Intentionally leaked strings: these type names live forever.
    fn cached(addr: usize) -> &'static NSPasteboardType {
        unsafe { &*(addr as *const NSPasteboardType) }
    }
    match t {
        "public.tiff" => {
            static TYPE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            cached(*TYPE.get_or_init(|| {
                Retained::into_raw(NSString::from_str("public.tiff")) as *const NSString as usize
            }))
        }
        "public.jpeg" => {
            static TYPE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            cached(*TYPE.get_or_init(|| {
                Retained::into_raw(NSString::from_str("public.jpeg")) as *const NSString as usize
            }))
        }
        "com.compuserve.gif" => {
            static TYPE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            cached(*TYPE.get_or_init(|| {
                Retained::into_raw(NSString::from_str("com.compuserve.gif"))
                    as *const NSString as usize
            }))
        }
        _ => {
            static TYPE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            cached(*TYPE.get_or_init(|| {
                Retained::into_raw(NSString::from_str("public.png")) as *const NSString as usize
            }))
        }
    }
}

/// Identify an image format by magic bytes; returns its canonical
/// pasteboard type. Clipboard images often arrive under dynamic types
/// (`dyn.…`), so the bytes are inspected instead of the type name.
pub(crate) fn sniff_image_type(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("public.png")
    } else if b.starts_with(b"II*\x00") || b.starts_with(b"MM\x00*") {
        Some("public.tiff")
    } else if b.starts_with(b"\xff\xd8\xff") {
        Some("public.jpeg")
    } else if b.starts_with(b"GIF8") {
        Some("com.compuserve.gif")
    } else {
        None
    }
}

/// "Spotlele-2026-12-23-142530.png" from unix seconds (UTC-based civil date).
pub(crate) const CLIP_ROW_H: f64 = 56.0;
/// Height of the selected image row when expanded to a full-width
/// preview (hover/keyboard selection).
pub(crate) const CLIP_EXPANDED_H: f64 = 156.0;
pub(crate) const CLIP_MAX: usize = 50;
pub(crate) fn fmt_bytes(n: usize) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{} KB", (n + 512) / 1024)
    } else {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    }
}

pub(crate) fn relative_time(ts: i64) -> String {
    let diff = (now_secs() - ts).max(0);
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else if diff < 86400 * 30 {
        format!("{}d ago", diff / 86400)
    } else {
        "older".to_string()
    }
}

// ---------------------------------------------------------------------------

impl SpotController {
    /// True when the currently selected clipboard entry is an image
    /// (its row expands to a full-width preview).
    pub(crate) fn selected_clip_is_image(&self) -> bool {
        let ivars = self.ivars();
        let sel = self.table().selectedRow();
        let idx = if sel >= 0 {
            ivars.results.borrow().get(sel as usize).copied()
        } else {
            ivars.results.borrow().first().copied()
        };
        let Some(idx) = idx else { return false };
        matches!(
            ivars.clipboard.borrow().get(idx).map(|e| &e.kind),
            Some(ClipKind::Image(..))
        )
    }

    /// Hide the panel, then post a synthetic Cmd+V into the active app.
    pub(crate) fn schedule_paste(&self) {
        self.hide_and_clear_query();
        unsafe {
            let _: () = msg_send![self,
                performSelector: sel!(doPaste:),
                withObject: ptr::null::<AnyObject>(),
                afterDelay: 0.08f64];
            let _: () = msg_send![self,
                performSelector: sel!(clearPasteGuard:),
                withObject: ptr::null::<AnyObject>(),
                afterDelay: 0.35f64];
        }
    }

    /// Set clipboard text without hiding (used by Copy Path context action).
    pub(crate) fn set_clipboard_text(&self, text: &str) {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        #[allow(deprecated)]
        let pboard_type = unsafe { NSStringPboardType };
        pb.setString_forType(&NSString::from_str(text), pboard_type);
        self.ivars().clip_last_change.set(pb.changeCount());
    }

    /// Copy text to the pasteboard and hide (no auto-paste; used by calculator).
    pub(crate) fn copy_text_only(&self, text: &str) {
        self.set_clipboard_text(text);
        self.hide_and_clear_query();
    }

    /// Copy text to the pasteboard, hide, then paste into the active app.
    pub(crate) fn copy_and_paste(&self, text: &str) {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        #[allow(deprecated)]
        let pboard_type = unsafe { NSStringPboardType };
        pb.setString_forType(&NSString::from_str(text), pboard_type);
        self.ivars().clip_last_change.set(pb.changeCount());
        self.schedule_paste();
    }

    /// Put raw image bytes on the pasteboard under the given type.
    pub(crate) fn set_clipboard_image(&self, bytes: &[u8], ty: &str) {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let data = NSData::with_bytes(bytes);
        pb.setData_forType(Some(&data), pboard_type_for(ty));
        self.ivars().clip_last_change.set(pb.changeCount());
    }

    /// Copy an image entry to the pasteboard, hide, then paste it.
    pub(crate) fn copy_image_and_paste(&self, bytes: &[u8], ty: &str) {
        self.set_clipboard_image(bytes, ty);
        self.schedule_paste();
    }

    /// Insert an image at the front of clipboard history (deduped, capped).
    pub(crate) fn push_clip_image(&self, bytes: Vec<u8>, ty: &str) {
        let ivars = self.ivars();
        {
            let mut clip = ivars.clipboard.borrow_mut();
            clip.retain(|e| !matches!(&e.kind, ClipKind::Image(b, _) if *b == bytes));
            clip.insert(
                0,
                ClipEntry {
                    kind: ClipKind::Image(bytes, ty.to_string()),
                    ts: now_secs(),
                },
            );
            // Cap image entries at CLIP_IMAGE_MAX (drop oldest images first).
            let mut images = 0usize;
            let mut i = clip.len();
            while i > 0 {
                i -= 1;
                if matches!(clip[i].kind, ClipKind::Image(..)) {
                    images += 1;
                    if images > CLIP_IMAGE_MAX {
                        clip.remove(i);
                    }
                }
            }
            clip.truncate(CLIP_MAX);
        }
        if ivars.visible.get() && ivars.mode.get() == Mode::Clipboard {
            self.apply_filter();
        }
    }

    pub(crate) fn poll_clipboard(&self) {
        let ivars = self.ivars();
        let pb = NSPasteboard::generalPasteboard();
        let count = pb.changeCount();
        if count == ivars.clip_last_change.get() {
            return;
        }
        ivars.clip_last_change.set(count);
        if ivars.clip_paused.get() {
            return;
        }
        // Skip transient/concealed content (e.g. from password managers).
        if let Some(types) = pb.types() {
            for t in types.iter() {
                if format!("{t}").starts_with("org.nspasteboard.") {
                    return;
                }
            }
        }
        #[allow(deprecated)]
        let pboard_type = unsafe { NSStringPboardType };
        if let Some(s) = pb.stringForType(pboard_type) {
            let text = s.to_string();
            if !text.trim().is_empty() {
                {
                    let mut clip = ivars.clipboard.borrow_mut();
                    clip.retain(|e| !matches!(&e.kind, ClipKind::Text(t) if *t == text));
                    clip.insert(
                        0,
                        ClipEntry {
                            kind: ClipKind::Text(text),
                            ts: now_secs(),
                        },
                    );
                    clip.truncate(CLIP_MAX);
                }
                if ivars.visible.get() && ivars.mode.get() == Mode::Clipboard {
                    self.apply_filter();
                }
                return;
            }
        }
        // Image fallback: inspect every offered type and identify the
        // format by magic bytes (clipboard images often arrive under
        // dynamic types like `dyn.…`, not `public.png`).
        if let Some(types) = pb.types() {
            for t in types.iter() {
                let Some(data) = pb.dataForType(&t) else {
                    continue;
                };
                let bytes = data.to_vec();
                if bytes.is_empty() || bytes.len() > CLIP_IMAGE_MAX_BYTES {
                    continue;
                }
                if let Some(ty) = sniff_image_type(&bytes) {
                    self.push_clip_image(bytes, ty);
                    break;
                }
            }
        }
    }

}

pub(crate) fn make_clipboard_row(ctrl: &SpotController, row: NSInteger) -> Option<Retained<NSView>> {
    let ivars = ctrl.ivars();

                let owned = ivars
                    .results
                    .borrow()
                    .get(row as usize)
                    .copied()
                    .and_then(|idx| {
                        ivars
                            .clipboard
                            .borrow()
                            .get(idx)
                            .map(|e| (e.kind.clone(), e.ts))
                    });
                match owned {
                    None => None,
                    Some((ClipKind::Text(text), ts)) => {
                        let mtm = ctrl.mtm();
                        let view = unsafe {
                            NSView::initWithFrame(
                                NSView::alloc(mtm),
                                NSRect::new(
                                    NSPoint::new(0.0, 0.0),
                                    NSSize::new(ROW_W, CLIP_ROW_H),
                                ),
                            )
                        };
                        if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                            ns_string!("doc.text"),
                            None,
                        ) {
                            let icon_view = unsafe {
                                NSImageView::initWithFrame(
                                    NSImageView::alloc(mtm),
                                    NSRect::new(
                                        NSPoint::new(20.0 + ROW_SHIFT, CLIP_ROW_H / 2.0 - 13.0),
                                        NSSize::new(26.0, 26.0),
                                    ),
                                )
                            };
                            icon_view.setImage(Some(&img));
                            icon_view.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                            unsafe { view.addSubview(&icon_view) };
                        }
                        let collapsed: String =
                            text.split_whitespace().collect::<Vec<_>>().join(" ");
                        let preview: String = if collapsed.chars().count() > 160 {
                            format!("{}…", collapsed.chars().take(159).collect::<String>())
                        } else {
                            collapsed
                        };
                        let main_label =
                            NSTextField::labelWithString(&NSString::from_str(&preview), mtm);
                        main_label.setFrame(NSRect::new(
                            NSPoint::new(58.0 + ROW_SHIFT, 22.0),
                            NSSize::new(ROW_W - 200.0, 34.0),
                        ));
                        main_label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
                        main_label.setMaximumNumberOfLines(2);
                        main_label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
                        unsafe { view.addSubview(&main_label) };

                        let sub_text = format!("Text · {}", fmt_bytes(text.len()));
                        let sub_label = NSTextField::labelWithString(
                            &NSString::from_str(&sub_text),
                            mtm,
                        );
                        sub_label.setFrame(NSRect::new(
                            NSPoint::new(58.0 + ROW_SHIFT, 6.0),
                            NSSize::new(ROW_W - 200.0, 14.0),
                        ));
                        sub_label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
                        sub_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
                        sub_label.setMaximumNumberOfLines(1);
                        sub_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                        unsafe { view.addSubview(&sub_label) };

                        let time_label = NSTextField::labelWithString(
                            &NSString::from_str(&relative_time(ts)),
                            mtm,
                        );
                        time_label.setFrame(NSRect::new(
                            NSPoint::new(ROW_W - 190.0 + ROW_SHIFT, 24.0),
                            NSSize::new(100.0, 15.0),
                        ));
                        time_label.setAlignment(NSTextAlignment::Right);
                        time_label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
                        time_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
                        time_label.setMaximumNumberOfLines(1);
                        unsafe { view.addSubview(&time_label) };

                        if row < 9 {
                            let hotkey_label = NSTextField::labelWithString(
                                &NSString::from_str(&format!("⌘{}", row + 1)),
                                mtm,
                            );
                            hotkey_label.setFrame(NSRect::new(
                                NSPoint::new(ROW_W - 82.0 + ROW_SHIFT, 24.0),
                                NSSize::new(62.0, 15.0),
                            ));
                            hotkey_label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
                            hotkey_label
                                .setTextColor(Some(&NSColor::secondaryLabelColor()));
                            hotkey_label.setMaximumNumberOfLines(1);
                            unsafe { view.addSubview(&hotkey_label) };
                        }

                        Some(view)
                    }
                    Some((ClipKind::Image(bytes, _ty), ts)) => {
                        let mtm = ctrl.mtm();
                        // Selected (hovered / keyboard-focused) image
                        // rows expand to a full-width preview with no
                        // meta labels; unselected rows keep the compact
                        // aspect-fit thumbnail + labels.
                        let enlarged = ctrl.table().selectedRow() == row;
                        let row_h = if enlarged { CLIP_EXPANDED_H } else { CLIP_ROW_H };
                        let view = unsafe {
                            NSView::initWithFrame(
                                NSView::alloc(mtm),
                                NSRect::new(
                                    NSPoint::new(0.0, 0.0),
                                    NSSize::new(ROW_W, row_h),
                                ),
                            )
                        };
                        let data = NSData::with_bytes(&bytes);
                        let mut dims = String::new();
                        let mut label_x = 146.0 + ROW_SHIFT;
                        if let Some(img) =
                            unsafe { NSImage::initWithData(NSImage::alloc(), &data) }
                        {
                            let size = img.size();
                            dims = format!("{}×{} · ", size.width as i32, size.height as i32);
                            if enlarged {
                                let thumb = unsafe {
                                    NSImageView::initWithFrame(
                                        NSImageView::alloc(mtm),
                                        NSRect::new(
                                            NSPoint::new(16.0 + ROW_SHIFT, 8.0),
                                            NSSize::new(ROW_W - 20.0, CLIP_EXPANDED_H - 16.0),
                                        ),
                                    )
                                };
                                thumb.setImage(Some(&img));
                                thumb.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                                unsafe { view.addSubview(&thumb) };
                            } else {
                                let aspect = if size.height > 0.0 {
                                    size.width / size.height
                                } else {
                                    1.0
                                };
                                let thumb_w = (44.0 * aspect).min(120.0).max(20.0);
                                label_x = 16.0 + ROW_SHIFT + thumb_w + 12.0;
                                let thumb = unsafe {
                                    NSImageView::initWithFrame(
                                        NSImageView::alloc(mtm),
                                        NSRect::new(
                                            NSPoint::new(16.0 + ROW_SHIFT, 6.0),
                                            NSSize::new(thumb_w, 44.0),
                                        ),
                                    )
                                };
                                thumb.setImage(Some(&img));
                                thumb.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                                unsafe { view.addSubview(&thumb) };
                            }
                        }
                        if !enlarged {
                            let main_label =
                                NSTextField::labelWithString(ns_string!("Image"), mtm);
                            main_label.setFrame(NSRect::new(
                                NSPoint::new(label_x, 30.0),
                                NSSize::new(ROW_W - 200.0, 17.0),
                            ));
                            main_label.setFont(Some(&NSFont::systemFontOfSize(13.5)));
                            main_label.setMaximumNumberOfLines(1);
                            main_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                            unsafe { view.addSubview(&main_label) };

                            let sub_text = format!("{}{}", dims, fmt_bytes(bytes.len()));
                            let sub_label = NSTextField::labelWithString(
                                &NSString::from_str(&sub_text),
                                mtm,
                            );
                            sub_label.setFrame(NSRect::new(
                                NSPoint::new(label_x, 8.0),
                                NSSize::new(ROW_W - 200.0, 14.0),
                            ));
                            sub_label.setMaximumNumberOfLines(1);
                            sub_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                            sub_label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
                            sub_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
                            unsafe { view.addSubview(&sub_label) };

                            let time_label = NSTextField::labelWithString(
                                &NSString::from_str(&relative_time(ts)),
                                mtm,
                            );
                            time_label.setFrame(NSRect::new(
                                NSPoint::new(ROW_W - 190.0 + ROW_SHIFT, 24.0),
                                NSSize::new(100.0, 15.0),
                            ));
                            time_label.setAlignment(NSTextAlignment::Right);
                            time_label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
                            time_label.setTextColor(Some(&NSColor::secondaryLabelColor()));
                            time_label.setMaximumNumberOfLines(1);
                            unsafe { view.addSubview(&time_label) };

                            if row < 9 {
                                let hotkey_label = NSTextField::labelWithString(
                                    &NSString::from_str(&format!("⌘{}", row + 1)),
                                    mtm,
                                );
                                hotkey_label.setFrame(NSRect::new(
                                    NSPoint::new(ROW_W - 82.0 + ROW_SHIFT, 24.0),
                                    NSSize::new(62.0, 15.0),
                                ));
                                hotkey_label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
                                hotkey_label
                                    .setTextColor(Some(&NSColor::secondaryLabelColor()));
                                hotkey_label.setMaximumNumberOfLines(1);
                                unsafe { view.addSubview(&hotkey_label) };
                            }
                        }

                        Some(view)
                    }
                }
}
