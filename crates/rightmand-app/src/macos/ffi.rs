//! Hand-written declarations for the few C APIs that have no `objc2`
//! framework crate in our dependency set.
//!
//! Everything `extern` that RightMand declares itself lives in this one file
//! so the whole FFI surface can be audited at a glance. Each item is used
//! through a safe wrapper in the module that owns the concept (`keymap`,
//! `permissions`, `launcher`); nothing outside `macos/` touches these.
//!
//! Ownership follows the Core Foundation naming rule: functions with `Copy`
//! or `Create` in their name return a +1 reference the caller must release;
//! `Get` functions return a borrowed reference.

#![allow(non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;

use objc2_core_foundation::{CFArray, CFDictionary, CFIndex, CFString, CFType};

/// `AXError`; `0` is `kAXErrorSuccess`.
pub type AXError = i32;
/// `kAXErrorSuccess`.
pub const kAXErrorSuccess: AXError = 0;

/// Opaque `AXUIElementRef` target. It is a Core Foundation type, so pointers
/// to it are managed with `CFRetained<CFType>`.
pub type AXUIElement = CFType;

/// Opaque `TISInputSourceRef` target; likewise a Core Foundation type.
pub type TISInputSource = CFType;

/// `kUCKeyActionDown`.
pub const kUCKeyActionDown: u16 = 0;
/// `1 << kUCKeyTranslateNoDeadKeysBit`.
pub const kUCKeyTranslateNoDeadKeysMask: u32 = 1;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    pub static kAXTrustedCheckOptionPrompt: &'static CFString;

    pub fn AXIsProcessTrusted() -> u8;
    pub fn AXIsProcessTrustedWithOptions(options: Option<&CFDictionary>) -> u8;

    /// Returns a +1 reference.
    pub fn AXUIElementCreateApplication(pid: i32) -> *mut AXUIElement;
    /// On success `*value` holds a +1 reference.
    pub fn AXUIElementCopyAttributeValue(
        element: &AXUIElement,
        attribute: &CFString,
        value: *mut *const CFType,
    ) -> AXError;
    pub fn AXUIElementSetAttributeValue(
        element: &AXUIElement,
        attribute: &CFString,
        value: &CFType,
    ) -> AXError;
    pub fn AXUIElementPerformAction(element: &AXUIElement, action: &CFString) -> AXError;
    pub fn AXUIElementSetMessagingTimeout(element: &AXUIElement, seconds: f32) -> AXError;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    pub static kTISPropertyUnicodeKeyLayoutData: &'static CFString;

    /// Returns a +1 reference, or null.
    pub fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut TISInputSource;
    /// Returns a borrowed reference owned by `source`, or null.
    pub fn TISGetInputSourceProperty(
        source: &TISInputSource,
        property_key: &CFString,
    ) -> *const c_void;

    pub fn UCKeyTranslate(
        key_layout: *const c_void,
        virtual_key_code: u16,
        key_action: u16,
        modifier_key_state: u32,
        keyboard_type: u32,
        key_translate_options: u32,
        dead_key_state: *mut u32,
        max_string_length: usize,
        actual_string_length: *mut usize,
        unicode_string: *mut u16,
    ) -> i32;

    pub fn LMGetKbdType() -> u8;

    pub fn IsSecureEventInputEnabled() -> u8;
}

extern "C" {
    /// `pthread_set_qos_class_self_np` from libSystem.
    pub fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
}

/// `QOS_CLASS_USER_INTERACTIVE`.
pub const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;

// Compile-time reminders that the aliases above stay pointer-compatible with
// what the declarations assume.
const _: () = {
    assert!(std::mem::size_of::<CFIndex>() == std::mem::size_of::<isize>());
    assert!(std::mem::size_of::<*const CFArray>() == std::mem::size_of::<usize>());
};
