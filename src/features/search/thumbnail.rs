//! Async QuickLook thumbnail previews for file result rows, with a
//! small main-thread cache (48 entries, FIFO eviction) and an
//! in-flight set so the same path is never requested twice
//! concurrently. Cache hits install the image synchronously without
//! touching the thumbnail daemon.
//!
//! The QuickLook completion handler may fire on any queue. It only
//! extracts the CGImage (as a raw pointer) into a pending queue and
//! posts `thumbnailReady:` to the controller; all AppKit work
//! (NSImage creation, cache insert, view updates) happens on the
//! main thread in `thumbnail_ready`. Views are verified by row path
//! + the identifier tag set on the icon view before `setImage:`, so
//! a stale/reused row view never receives another file's preview.
//! Failures are silent — the generic icon simply stays.

use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Mutex;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel, AnyThread, DefinedClass};
use objc2_app_kit::{NSImage, NSImageView};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSError, NSString, NSURL};
use objc2_quick_look_thumbnailing::{
    QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes,
    QLThumbnailGenerator, QLThumbnailRepresentation,
};

use crate::core::controller::SpotController;
use crate::core::panel::RowKind;
use crate::features::search::files::{IMAGE_EXTS, MEDIA_EXTS};
use crate::features::search::SearchResult;

const CACHE_CAP: usize = 48;

/// Completed thumbnails waiting for main-thread delivery:
/// (path, NSImage pointer as usize; 0 = generation failed). The
/// pointer is +1-retained by the handler and owned by the queue
/// until `thumbnail_ready` reconstructs the Retained<NSImage>.
static THUMB_PENDING: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(Vec::new());

fn is_previewable(path: &Path) -> bool {
    let Some(ext) = path.extension().map(|e| e.to_string_lossy().to_lowercase()) else {
        return false;
    };
    let ext = ext.as_str();
    // Deliberately excluded (generic icon is enough, and the daemon
    // should not work for them): archives/installers and text formats.
    const PREVIEW_DOC_EXTS: &[&str] = &[
        "pdf", "epub", "mobi", "azw3", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "pages",
        "numbers", "key", "odt", "ods", "odp", "rtf",
    ];
    PREVIEW_DOC_EXTS.contains(&ext) || IMAGE_EXTS.contains(&ext) || MEDIA_EXTS.contains(&ext)
}

/// Request a QuickLook preview for `path` into `icon_view`: cache hit
/// installs synchronously, in-flight paths are not re-requested,
/// otherwise the daemon is asked once and `thumbnail_ready` swaps
/// the image in when it arrives. No-op for non-previewable types.
pub(crate) fn request_preview(
    ctrl: &SpotController,
    path: &Path,
    icon_view: &Retained<NSImageView>,
) {
    if !is_previewable(path) {
        return;
    }
    let path_s = path.to_string_lossy().into_owned();
    // Tag the view with its path; delivery verifies this tag (plus
    // the row's current path) before touching the view.
    let _: () = unsafe {
        msg_send![
            &**icon_view,
            setIdentifier: &*NSString::from_str(&path_s)
        ]
    };
    let ivars = ctrl.ivars();
    if let Some((_, img)) = ivars
        .thumb_cache
        .borrow()
        .iter()
        .find(|(p, _)| p.as_path() == path)
    {
        icon_view.setImage(Some(img));
        return;
    }
    if !ivars.thumb_inflight.borrow_mut().insert(path.to_path_buf()) {
        return; // already being generated; delivery will update rows
    }

    let url = NSURL::fileURLWithPath(&NSString::from_str(&path_s));
    let representation_types = QLThumbnailGenerationRequestRepresentationTypes(
        QLThumbnailGenerationRequestRepresentationTypes::LowQualityThumbnail.0
            | QLThumbnailGenerationRequestRepresentationTypes::Thumbnail.0,
    );
    let request = unsafe {
        QLThumbnailGenerationRequest::initWithFileAtURL_size_scale_representationTypes(
            QLThumbnailGenerationRequest::alloc(),
            &url,
            CGSize::new(64.0, 64.0),
            2.0,
            representation_types,
        )
    };

    let ctrl_ptr = ctrl as *const SpotController as usize;
    let path_owned = path.to_path_buf();
    let handler: RcBlock<dyn Fn(*mut QLThumbnailRepresentation, *mut NSError)> =
        RcBlock::new(move |rep: *mut QLThumbnailRepresentation, _err: *mut NSError| {
            let raw = if rep.is_null() {
                0usize
            } else {
                Retained::into_raw(unsafe { (&*rep).NSImage() }) as usize
            };
            if let Ok(mut q) = THUMB_PENDING.lock() {
                q.push((path_owned.clone(), raw));
            }
            let ctrl_obj = unsafe { &*(ctrl_ptr as *const AnyObject) };
            let _: () = unsafe {
                msg_send![
                    ctrl_obj,
                    performSelectorOnMainThread: sel!(thumbnailReady:),
                    withObject: ptr::null::<AnyObject>(),
                    waitUntilDone: false
                ]
            };
        });

    let generator = unsafe { QLThumbnailGenerator::sharedGenerator() };
    unsafe {
        generator.generateBestRepresentationForRequest_completionHandler(&request, &handler);
    }
}

impl SpotController {
    /// Main-thread delivery of completed thumbnails (posted by the
    /// QL completion handlers): drain the pending queue, insert into
    /// the FIFO cache, release in-flight markers, and swap images
    /// into every currently-displayed row for each path — verifying
    /// the row's path and the icon view's identifier tag first.
    pub(crate) fn thumbnail_ready(&self) {
        let pending: Vec<(PathBuf, usize)> = match THUMB_PENDING.lock() {
            Ok(mut q) => std::mem::take(&mut *q),
            Err(_) => Vec::new(),
        };
        if pending.is_empty() {
            return;
        }
        let ivars = self.ivars();
        for (path, raw) in pending {
            ivars.thumb_inflight.borrow_mut().remove(&path);
            if raw == 0 {
                continue; // generation failed: generic icon stays
            }
            let Some(image) = (unsafe { Retained::from_raw(raw as *mut NSImage) }) else {
                continue;
            };
            {
                let mut cache = ivars.thumb_cache.borrow_mut();
                if let Some(slot) = cache.iter_mut().find(|(p, _)| *p == path) {
                    slot.1 = image.clone();
                } else {
                    cache.push((path.clone(), image.clone()));
                    while cache.len() > CACHE_CAP {
                        cache.remove(0);
                    }
                }
            }
            // Update visible rows showing this path, verifying both
            // the row's current path and the icon view's identifier.
            let path_s = path.to_string_lossy().into_owned();
            let table = self.table();
            for row in 0..table.numberOfRows() {
                let is_match = matches!(
                    self.row_kind(row as usize),
                    Some(RowKind::Extra(SearchResult::File { path: p, .. })) if p == path
                );
                if !is_match {
                    continue;
                }
                let Some(row_view) =
                    table.viewAtColumn_row_makeIfNecessary(0, row, false)
                else {
                    continue;
                };
                for sub in row_view.subviews().iter() {
                    let id: Option<Retained<NSString>> =
                        unsafe { msg_send![&**sub, identifier] };
                    if id.map(|s| s.to_string()) == Some(path_s.clone()) {
                        let _: () = unsafe { msg_send![&**sub, setImage: &*image] };
                        break;
                    }
                }
            }
        }
    }
}
