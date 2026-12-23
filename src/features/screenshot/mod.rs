//! Screenshot selection: interactive region capture via screencapture(1),
//! saved to ~/Pictures/Screenshots and copied to the clipboard.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::ptr;

use objc2::runtime::AnyObject;
use objc2::{msg_send, sel, DefinedClass};

use crate::features::clipboard::CLIP_IMAGE_MAX_BYTES;
use crate::core::util::now_secs;
use crate::core::controller::SpotController;

/// "Spotlele-2026-12-23-142530.png" from unix seconds (UTC-based civil date).
fn screenshot_filename(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    let (y, m, d) = crate::core::util::civil_from_days(days);
    format!(
        "Spotlele-{:04}-{:02}-{:02}-{:02}{:02}{:02}.png",
        y,
        m,
        d,
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

impl SpotController {
    pub(crate) fn take_screenshot(&self) {
        let ivars = self.ivars();
        if ivars.pending_shot.borrow().is_some() {
            return; // a capture is already in progress
        }
        // Keep the panel visible during selection so it can be captured;
        // finish_screenshot hides it when the capture completes.
        let tmp = env::temp_dir().join(format!(
            "spotlele-shot-{}-{}.png",
            std::process::id(),
            now_secs()
        ));
        *ivars.pending_shot.borrow_mut() = Some(tmp.clone());
        let ctrl_ptr = self as *const SpotController as usize;
        std::thread::spawn(move || {
            let _ = Command::new("/usr/sbin/screencapture")
                .args(["-i", "-o", "-t", "png"])
                .arg(&tmp)
                .status();
            // Bound stored size: longest edge 1600px.
            let _ = Command::new("/usr/bin/sips")
                .args(["-Z", "1600"])
                .arg(&tmp)
                .status();
            let ctrl = unsafe { &*(ctrl_ptr as *const AnyObject) };
            unsafe {
                let _: () = msg_send![ctrl,
                    performSelectorOnMainThread: sel!(screenshotDone:),
                    withObject: ptr::null::<AnyObject>(),
                    waitUntilDone: false];
            }
        });
    }

    pub(crate) fn finish_screenshot(&self) {
        let ivars = self.ivars();
        let Some(path) = ivars.pending_shot.borrow_mut().take() else {
            return;
        };
        self.hide_panel();
        let Ok(bytes) = fs::read(&path) else {
            return;
        };
        let _ = fs::remove_file(&path);
        if bytes.is_empty() || bytes.len() > CLIP_IMAGE_MAX_BYTES {
            return; // user cancelled the selection (or absurdly large)
        }
        // Keep a file copy in ~/Pictures/Screenshots.
        if let Some(home) = env::var_os("HOME") {
            let dir = PathBuf::from(home).join("Pictures/Screenshots");
            let _ = fs::create_dir_all(&dir);
            let _ = fs::write(dir.join(screenshot_filename(now_secs())), &bytes);
        }
        self.push_clip_image(bytes.clone(), "public.png");
        // Copy only (no auto-paste): user pastes where they want it.
        self.set_clipboard_image(&bytes, "public.png");
    }

}
