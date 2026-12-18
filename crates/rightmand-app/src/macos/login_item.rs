//! Launch at login through `SMAppService` (macOS 13+).
//!
//! `SMAppService.mainApp` registers the running *bundle*, so the feature is
//! only available when RightMand runs from `RightMand.app`; a bare
//! `cargo run` binary reports [`LoginItemState::Unavailable`].

use objc2_foundation::NSBundle;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

/// Whether RightMand starts when the user logs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginItemState {
    /// Registered and allowed.
    Enabled,
    /// Not registered.
    Disabled,
    /// Registered, but the user must approve it in System Settings.
    RequiresApproval,
    /// Not running from an app bundle.
    Unavailable,
}

impl LoginItemState {
    /// Whether the menu item should show a checkmark.
    pub fn is_on(self) -> bool {
        matches!(
            self,
            LoginItemState::Enabled | LoginItemState::RequiresApproval
        )
    }
}

/// Whether the process runs from a bundle with an identifier.
pub fn is_bundled() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

/// The current registration state.
pub fn state() -> LoginItemState {
    if !is_bundled() {
        return LoginItemState::Unavailable;
    }
    // SAFETY: `mainAppService` and `status` have no preconditions beyond
    // running inside an app bundle, checked above.
    let status = unsafe { SMAppService::mainAppService().status() };
    if status == SMAppServiceStatus::Enabled {
        LoginItemState::Enabled
    } else if status == SMAppServiceStatus::RequiresApproval {
        LoginItemState::RequiresApproval
    } else {
        LoginItemState::Disabled
    }
}

/// Registers or unregisters the login item.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    if !is_bundled() {
        return Err("Launch at Login needs RightMand to run from RightMand.app.".to_owned());
    }
    // SAFETY: as in `state`; both calls are synchronous and self-contained.
    let result = unsafe {
        let service = SMAppService::mainAppService();
        if enabled {
            service.registerAndReturnError()
        } else {
            service.unregisterAndReturnError()
        }
    };
    result.map_err(|error| error.localizedDescription().to_string())
}
