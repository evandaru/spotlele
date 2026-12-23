//! Global input: session event tap for the configurable shortcuts,
//! Accessibility trust helpers, synthetic paste posting, and modifier decoding.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::rc::Retained;
use objc2::DefinedClass;
use objc2_app_kit::{NSEvent, NSEventModifierFlags};
use objc2_foundation::{ns_string, NSDictionary, NSNumber, NSRect, NSString};

use crate::core::config::{MOD_ALL, MOD_ALT, MOD_CMD, MOD_CTRL, MOD_SHIFT};
use crate::core::panel::Mode;
use crate::core::controller::SpotController;

pub(crate) fn mods_of(ev: &NSEvent) -> u64 {
    let f = ev.modifierFlags();
    let mut m = 0;
    if f.contains(NSEventModifierFlags::Command) {
        m |= MOD_CMD;
    }
    if f.contains(NSEventModifierFlags::Control) {
        m |= MOD_CTRL;
    }
    if f.contains(NSEventModifierFlags::Option) {
        m |= MOD_ALT;
    }
    if f.contains(NSEventModifierFlags::Shift) {
        m |= MOD_SHIFT;
    }
    m
}

/// Opaque CGPath handle with the real {CGPath=} encoding, so
/// `CAShapeLayer.setPath:` accepts it under debug msg_send checks
/// (a `*mut c_void` encodes as ^v and panics in debug builds).
#[repr(C)]
pub(crate) struct CGPath {
    _private: [u8; 0],
}

unsafe impl Encode for CGPath {
    const ENCODING: Encoding = Encoding::Struct("CGPath", &[]);
}

unsafe impl RefEncode for CGPath {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(
        location: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void,
        user_info: *mut c_void,
    ) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    pub(crate) fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
    fn CGEventGetFlags(event: *const c_void) -> u64;
    fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        keycode: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventSourceCreate(state_id: u32) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPost(tap_location: u32, event: *mut c_void);
    pub(crate) fn CGPathCreateWithRoundedRect(
        rect: NSRect,
        corner_width: f64,
        corner_height: f64,
        transform: *const c_void,
    ) -> *mut CGPath;
    pub(crate) fn CGPathRelease(path: *mut CGPath);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFMachPortCreateRunLoopSource(
        alloc: *const c_void,
        port: *mut c_void,
        order: isize,
    ) -> *mut c_void;
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopAddSource(runloop: *mut c_void, source: *mut c_void, mode: *const c_void);
    static kCFRunLoopCommonModes: *const c_void;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
}


pub(crate) static TAP_PORT: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());
/// Set while we post a synthetic Cmd+V so our own tap ignores it.
pub(crate) static PASTE_GUARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Post a synthetic Cmd+V keystroke pair to the session event tap stream.
pub(crate) fn post_paste() {
    PASTE_GUARD.store(true, Ordering::SeqCst);
    unsafe {
        let src = CGEventSourceCreate(1); // kCGEventSourceStateHIDSystemState
        let down = CGEventCreateKeyboardEvent(src, 9, true); // kVK_ANSI_V
        let up = CGEventCreateKeyboardEvent(src, 9, false);
        CGEventSetFlags(down, MOD_CMD);
        CGEventSetFlags(up, MOD_CMD);
        CGEventPost(1, down); // kCGSessionEventTap
        CGEventPost(1, up);
    }
}

extern "C" fn tap_callback(
    _proxy: *mut c_void,
    ty: u32,
    event: *mut c_void,
    user: *mut c_void,
) -> *mut c_void {
    // kCGEventTapDisabledByTimeout / ByUserInput: re-enable ourselves.
    if ty == 0xFFFF_FFFE || ty == 0xFFFF_FFFF {
        let port = TAP_PORT.load(Ordering::Relaxed);
        if !port.is_null() {
            unsafe { CGEventTapEnable(port, true) };
        }
        return event;
    }
    if ty != 10 {
        // not kCGEventKeyDown
        return event;
    }
    if PASTE_GUARD.load(Ordering::SeqCst) {
        return event; // our own synthetic paste — let it through
    }
    if user.is_null() {
        return event;
    }
    let keycode = unsafe { CGEventGetIntegerValueField(event, 9) } as u16; // kCGKeyboardEventKeycode
    let flags = unsafe { CGEventGetFlags(event) };
    if flags & MOD_ALL == 0 {
        return event;
    }
    let ctrl = unsafe { &*(user as *const SpotController) };
    if ctrl.ivars().recording.get().is_some() {
        return event; // let the Settings window capture this keystroke
    }
    let shortcuts = *ctrl.ivars().shortcuts.borrow();
    if shortcuts.screenshot.matches(keycode, flags) {
        ctrl.take_screenshot();
        return ptr::null_mut();
    }
    let mode = if shortcuts.search.matches(keycode, flags) {
        Some(Mode::Apps)
    } else if shortcuts.clipboard.matches(keycode, flags) {
        Some(Mode::Clipboard)
    } else if shortcuts.emoji.matches(keycode, flags) {
        Some(Mode::Emoji)
    } else {
        None
    };
    if mode.is_none() {
        if let Some(idx) = ctrl.custom_hotkey_index(keycode, flags) {
            ctrl.run_custom_command(idx);
            return ptr::null_mut();
        }
    }
    match mode {
        Some(m) => {
            ctrl.toggle_mode(m);
            ptr::null_mut() // swallow: built-in Spotlight must not open
        }
        None => event,
    }
}

pub(crate) fn install_tap(ctrl: &SpotController) -> bool {
    if !TAP_PORT.load(Ordering::Relaxed).is_null() {
        return true;
    }
    let port = unsafe {
        CGEventTapCreate(
            1, // kCGSessionEventTap
            0, // kCGHeadEventTap
            0, // kCGEventTapOptionDefault
            1u64 << 10, // kCGEventKeyDown mask
            tap_callback,
            ctrl as *const SpotController as *mut c_void,
        )
    };
    if port.is_null() {
        return false;
    }
    TAP_PORT.store(port, Ordering::Relaxed);
    let src = unsafe { CFMachPortCreateRunLoopSource(ptr::null(), port, 0) };
    if !src.is_null() {
        unsafe { CFRunLoopAddSource(CFRunLoopGetMain(), src, kCFRunLoopCommonModes) };
    }
    true
}

pub(crate) fn ax_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

pub(crate) fn prompt_ax_permission() -> bool {
    let key = ns_string!("AXTrustedCheckOptionPrompt");
    let val = NSNumber::new_bool(true);
    let dict = NSDictionary::from_slices(&[key], &[&*val]);
    unsafe {
        AXIsProcessTrustedWithOptions(
            Retained::<NSDictionary<NSString, NSNumber>>::as_ptr(&dict) as *const c_void,
        )
    }
}


// ---------------------------------------------------------------------------
// Panel subclass: a borderless NSPanel must be able to become key window
// even though Spotlele is an accessory (no Dock icon) app.
// ---------------------------------------------------------------------------

