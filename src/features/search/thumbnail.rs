//! Async QuickLook thumbnail previews for file result rows.
//!
//! The generic document icon is shown immediately; a real preview
//! (PDF first page, image, video frame, epub cover, audio artwork,
//! office document page) produced by the system thumbnail daemon
//! replaces it when ready. Results are cached by macOS, so repeat
//! rows are effectively instant. Failures are silent — the generic
//! icon simply stays.
//!
//! The completion handler may fire on any queue, so the image is
//! always applied to the view on the main thread via
//! `performSelectorOnMainThread:withObject:` (`setImage:`).

use std::path::Path;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{msg_send, sel, AnyThread};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSError, NSString, NSURL};
use objc2_quick_look_thumbnailing::{
    QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes,
    QLThumbnailGenerator, QLThumbnailRepresentation,
};
use objc2_app_kit::{NSImage, NSImageView};

use crate::features::search::files::{DOC_EXTS, IMAGE_EXTS, MEDIA_EXTS};

fn is_previewable(path: &Path) -> bool {
    let Some(ext) = path.extension().map(|e| e.to_string_lossy().to_lowercase()) else {
        return false;
    };
    let ext = ext.as_str();
    DOC_EXTS.contains(&ext) || IMAGE_EXTS.contains(&ext) || MEDIA_EXTS.contains(&ext)
}

/// Request a QuickLook preview for `path` and swap it into `icon_view`
/// when it arrives. No-op for non-previewable types.
pub(crate) fn request_preview(path: &Path, icon_view: &Retained<NSImageView>) {
    if !is_previewable(path) {
        return;
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // LowQualityThumbnail | Thumbnail representation types.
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

    let icon_view = icon_view.clone();
    let handler: RcBlock<dyn Fn(*mut QLThumbnailRepresentation, *mut NSError)> =
        RcBlock::new(move |rep: *mut QLThumbnailRepresentation, _err: *mut NSError| {
            if rep.is_null() {
                return;
            }
            let image: Retained<NSImage> = unsafe { (&*rep).NSImage() };
            // Hop to the main thread by performing the view's own
            // setImage: selector there (retain-until-performed is
            // handled by NSObject). Safe from any handler queue.
            let _: () = unsafe {
                msg_send![
                    &*icon_view,
                    performSelectorOnMainThread: sel!(setImage:),
                    withObject: &*image,
                    waitUntilDone: false
                ]
            };
        });

    let generator = unsafe { QLThumbnailGenerator::sharedGenerator() };
    unsafe {
        generator.generateBestRepresentationForRequest_completionHandler(&request, &handler);
    }
}
