//! Spotlele — a tiny Spotlight clone for macOS: app launcher, file
//! search, calculator, clipboard history, and emoji picker with fully
//! customizable shortcuts.
//!
//! Default shortcuts: Cmd+Space (apps), Ctrl+Cmd+V (clipboard),
//! Cmd+Shift+; (emoji), Ctrl+Cmd+S (screenshot) — all changeable in Settings.
//! Intercepting global shortcuts uses a session event tap, which requires
//! the Accessibility permission (System Settings → Privacy & Security).
//!
//! Layout:
//! - `core/`      — app shell: controller, panel window, settings, config, input
//! - `features/`  — one folder per feature (apps, calculator, clipboard,
//!                  emoji, screenshot, search)

#![allow(unused_unsafe, non_snake_case)]

mod core;
mod features;

use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSWorkspace};
use objc2_foundation::MainThreadMarker;

use crate::core::controller::SpotController;

fn main() {
    let mtm = MainThreadMarker::new().expect("must be called on the main thread");

    // Single instance: bail out if another Spotlele is already running
    // (prevents duplicate event taps / status items when launched twice).
    let workspace = NSWorkspace::sharedWorkspace();
    for other in workspace.runningApplications().iter() {
        let same_bundle = other
            .bundleIdentifier()
            .map(|id| id.to_string() == "com.spotlele.launcher")
            .unwrap_or(false);
        if same_bundle && other.processIdentifier() != std::process::id() as i32 {
            return;
        }
    }

    let app = NSApplication::sharedApplication(mtm);
    // Accessory app: no Dock icon, no main menu; lives in the menu bar.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let controller = SpotController::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    app.run();
}
