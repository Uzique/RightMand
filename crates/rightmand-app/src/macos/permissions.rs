//! Privacy permissions: Accessibility, Input Monitoring and Secure Input.
//!
//! RightMand needs exactly one grant — **Accessibility** — because an event
//! tap that can swallow keystrokes is gated behind it. Input Monitoring only
//! governs listen-only taps, but its state is reported too since macOS shows
//! the app in that list and users reasonably ask about it.

use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CFBoolean, CFDictionary, CFString, CFType};
use objc2_core_graphics::CGPreflightListenEventAccess;
use objc2_foundation::{NSString, NSURL};

use super::ffi;

/// A snapshot of the privacy grants RightMand cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PermissionStatus {
    /// Accessibility: required for the event tap and for window cycling.
    pub accessibility: bool,
    /// Input Monitoring: informational only.
    pub input_monitoring: bool,
}

impl PermissionStatus {
    /// Reads the current grants. Cheap; safe to call whenever a menu opens.
    pub fn current() -> PermissionStatus {
        PermissionStatus {
            accessibility: accessibility_trusted(),
            input_monitoring: CGPreflightListenEventAccess(),
        }
    }
}

/// A pane of System Settings that RightMand can deep-link to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPane {
    /// Privacy & Security → Accessibility.
    Accessibility,
    /// Privacy & Security → Input Monitoring.
    InputMonitoring,
}

impl SettingsPane {
    fn url(self) -> &'static str {
        match self {
            SettingsPane::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            SettingsPane::InputMonitoring => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
            }
        }
    }
}

/// Whether this process is a trusted Accessibility client.
pub fn accessibility_trusted() -> bool {
    // SAFETY: takes no arguments and only reads the TCC database.
    unsafe { ffi::AXIsProcessTrusted() != 0 }
}

/// Asks macOS to show its "grant Accessibility" dialog if the process is not
/// trusted yet. Returns the current trust state; the dialog itself is
/// asynchronous, so a `false` here is normal on first launch.
pub fn prompt_for_accessibility() -> bool {
    // SAFETY: reading an immutable framework constant.
    let key: &CFString = unsafe { ffi::kAXTrustedCheckOptionPrompt };
    let prompt: &CFType = CFBoolean::new(true).as_ref();
    let key: &CFType = key.as_ref();
    let options = CFDictionary::<CFType, CFType>::from_slices(&[key], &[prompt]);
    let options: &CFDictionary = options.as_opaque();
    // SAFETY: `options` is a valid dictionary of the documented shape.
    unsafe { ffi::AXIsProcessTrustedWithOptions(Some(options)) != 0 }
}

/// Whether some app (a password field, Terminal's "Secure Keyboard Entry")
/// has Secure Input on. While it is, macOS withholds keystrokes from every
/// event tap, so RightMand cannot work until the other app lets go.
pub fn secure_input_active() -> bool {
    // SAFETY: takes no arguments and reads a process-global flag.
    unsafe { ffi::IsSecureEventInputEnabled() != 0 }
}

/// Opens System Settings at `pane`. Returns whether macOS accepted the URL.
pub fn open_settings(pane: SettingsPane) -> bool {
    match NSURL::URLWithString(&NSString::from_str(pane.url())) {
        Some(url) => NSWorkspace::sharedWorkspace().openURL(&url),
        None => false,
    }
}
