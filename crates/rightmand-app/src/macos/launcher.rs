//! Carrying out application, file and URL targets.
//!
//! Everything here runs on the main thread, after the event tap has already
//! returned. The only calls that can wait on another process are the
//! Accessibility queries used for window cycling, and those are capped by a
//! short messaging timeout.

use std::cell::RefCell;
use std::fmt;
use std::ptr::{self, NonNull};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration,
};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType};
use objc2_foundation::{NSArray, NSError, NSString, NSURL};
use rightmand_core::palette::{
    AppRef, AppTarget, BookmarkedPath, FileTarget, RepressAction, UrlTarget,
};

use super::apps;
use super::bookmark;
use super::ffi;
use super::notify::{self, Notice};
use super::permissions;

/// How long an Accessibility query may wait for the target app to answer.
const AX_TIMEOUT_SECONDS: f32 = 0.25;

/// Parameters of [`Launcher::open_app`].
#[derive(Clone, Copy, Debug)]
pub struct OpenAppRequest<'a> {
    /// The shortcut's name, used in failure notifications.
    pub name: &'a str,
    /// The application to launch or focus.
    pub target: &'a AppTarget,
    /// The global re-press behaviour, used when the target has no override.
    pub default_repress: RepressAction,
}

/// Parameters of [`Launcher::open_file`].
#[derive(Clone, Copy, Debug)]
pub struct OpenFileRequest<'a> {
    /// The shortcut's name, used in failure notifications.
    pub name: &'a str,
    /// The file, folder or project to open.
    pub target: &'a FileTarget,
}

/// Parameters of [`Launcher::open_url`].
#[derive(Clone, Copy, Debug)]
pub struct OpenUrlRequest<'a> {
    /// The shortcut's name, used in failure notifications.
    pub name: &'a str,
    /// The URL to open.
    pub target: &'a UrlTarget,
}

/// Runs targets and remembers the window-cycling position for the current
/// Right ⌘ hold.
pub struct Launcher {
    cycle: RefCell<Option<WindowCycle>>,
}

impl fmt::Debug for Launcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Launcher").finish_non_exhaustive()
    }
}

/// The windows of one app, in the order they were stacked when cycling
/// began, and which of them is raised now.
struct WindowCycle {
    pid: i32,
    windows: Vec<CFRetained<CFType>>,
    position: usize,
}

impl Launcher {
    /// A launcher with no cycling in progress.
    pub fn new() -> Launcher {
        Launcher {
            cycle: RefCell::new(None),
        }
    }

    /// Launches the app, focuses it, or — when it is already frontmost —
    /// applies the re-press action.
    ///
    /// Returns a corrected location when the stored one turned out to be
    /// out of date, for the caller to write back into the config.
    pub fn open_app(&self, req: OpenAppRequest<'_>) -> Option<BookmarkedPath> {
        let OpenAppRequest {
            name,
            target,
            default_repress,
        } = req;
        let Some(running) = find_running(&target.app) else {
            return launch(LaunchRequest {
                name,
                app: &target.app,
            });
        };
        if running.isActive() {
            match target.repress.unwrap_or(default_repress) {
                RepressAction::HideApp => {
                    running.hide();
                }
                RepressAction::CycleWindows => self.cycle_windows(running.processIdentifier()),
                RepressAction::DoNothing => {}
            }
            return None;
        }
        if running.isHidden() {
            running.unhide();
        }
        // No `ActivateAllWindows`: only the app's most recent window comes
        // forward, the rest stay where they are in the window stack.
        let activated = running.activateWithOptions(NSApplicationActivationOptions(0));
        if !activated || has_no_open_window(running.processIdentifier()) {
            // Either macOS declined the activation, or there is nothing to
            // show. Opening the bundle again is what a Dock click does: it
            // activates the app and asks it to reopen a window.
            return launch(LaunchRequest {
                name,
                app: &target.app,
            });
        }
        None
    }

    /// Opens a file, folder or project with its default or chosen app.
    ///
    /// Returns a corrected location, as [`Launcher::open_app`] does.
    pub fn open_file(&self, req: OpenFileRequest<'_>) -> Option<BookmarkedPath> {
        let OpenFileRequest { name, target } = req;
        let located = bookmark::locate(&target.location);
        if !located.path.exists() {
            notify::post(Notice {
                title: name.to_owned(),
                body: format!("{} no longer exists.", located.path.display()),
            });
            return None;
        }
        let url = bookmark::file_url(&located.path);
        let workspace = NSWorkspace::sharedWorkspace();
        let handler = target.open_with.as_ref().and_then(application_url);
        match handler {
            Some(handler) => {
                let completion = failure_reporter(name);
                workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
                    &NSArray::from_retained_slice(&[url]),
                    &handler.url,
                    &NSWorkspaceOpenConfiguration::configuration(),
                    Some(&completion),
                );
            }
            None => {
                if !workspace.openURL(&url) {
                    notify::post(Notice {
                        title: name.to_owned(),
                        body: format!("macOS could not open {}.", located.path.display()),
                    });
                }
            }
        }
        located.refreshed
    }

    /// Opens a URL with its default handler.
    pub fn open_url(&self, req: OpenUrlRequest<'_>) {
        let OpenUrlRequest { name, target } = req;
        let text = normalize_url(&target.url);
        let opened = NSURL::URLWithString(&NSString::from_str(&text))
            .is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url));
        if !opened {
            notify::post(Notice {
                title: name.to_owned(),
                body: format!("Could not open the URL “{}”.", target.url),
            });
        }
    }

    /// Forgets the window-cycling position. Called when Right ⌘ is released,
    /// so the next hold starts from the then-current window order.
    pub fn end_session(&self) {
        self.cycle.borrow_mut().take();
    }

    /// Raises the next window of the frontmost app, most recently used
    /// first, wrapping around.
    fn cycle_windows(&self, pid: i32) {
        let mut slot = self.cycle.borrow_mut();
        let cycle = match slot.take() {
            Some(cycle) if cycle.pid == pid => cycle,
            _ => WindowCycle {
                pid,
                windows: open_windows(pid),
                position: 0,
            },
        };
        if cycle.windows.len() < 2 {
            *slot = Some(cycle);
            return;
        }
        let position = (cycle.position + 1) % cycle.windows.len();
        raise(&cycle.windows[position]);
        *slot = Some(WindowCycle { position, ..cycle });
    }
}

impl Default for Launcher {
    fn default() -> Launcher {
        Launcher::new()
    }
}

/// Adds a scheme to bare host names so `example.com` works as typed.
fn normalize_url(url: &str) -> String {
    let trimmed = url.trim();
    let has_scheme = trimmed.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && !looks_like_host_and_port(trimmed)
    });
    if has_scheme || trimmed.is_empty() {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    }
}

/// `localhost:3000` has a colon but no scheme.
fn looks_like_host_and_port(url: &str) -> bool {
    url.split_once(':').is_some_and(|(_, rest)| {
        let port = rest.split('/').next().unwrap_or_default();
        !port.is_empty() && port.chars().all(|c| c.is_ascii_digit())
    })
}

/// Where an application bundle is, and whether that differs from what the
/// config has on record.
struct ApplicationUrl {
    url: Retained<NSURL>,
    refreshed: Option<BookmarkedPath>,
}

/// Finds an application's bundle: the stored location first (following its
/// bookmark), then Launch Services by bundle identifier.
fn application_url(app: &AppRef) -> Option<ApplicationUrl> {
    let located = bookmark::locate(&app.location);
    if located.path.exists() {
        return Some(ApplicationUrl {
            url: bookmark::file_url(&located.path),
            refreshed: located.refreshed,
        });
    }
    let bundle_id = app.bundle_id.as_deref()?;
    let url = NSWorkspace::sharedWorkspace()
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))?;
    let refreshed = bookmark::url_path(&url).map(|path| bookmark::capture(&path));
    Some(ApplicationUrl { url, refreshed })
}

/// The running instance of an application, if any.
fn find_running(app: &AppRef) -> Option<Retained<NSRunningApplication>> {
    if let Some(bundle_id) = app.bundle_id.as_deref() {
        let instances = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str(bundle_id),
        );
        return instances.iter().find(|instance| !instance.isTerminated());
    }
    let wanted = bookmark::canonical(&bookmark::locate(&app.location).path);
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .find(|instance| {
            !instance.isTerminated()
                && apps::bundle_path(instance)
                    .is_some_and(|path| bookmark::canonical(&path) == wanted)
        })
}

struct LaunchRequest<'a> {
    name: &'a str,
    app: &'a AppRef,
}

/// Opens an application bundle through Launch Services and activates it.
fn launch(req: LaunchRequest<'_>) -> Option<BookmarkedPath> {
    let LaunchRequest { name, app } = req;
    let Some(found) = application_url(app) else {
        notify::post(Notice {
            title: name.to_owned(),
            body: format!("{} could not be found.", app.location.display_name()),
        });
        return None;
    };
    let configuration = NSWorkspaceOpenConfiguration::configuration();
    configuration.setActivates(true);
    let completion = failure_reporter(name);
    NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
        &found.url,
        &configuration,
        Some(&completion),
    );
    found.refreshed
}

type OpenCompletion = RcBlock<dyn Fn(*mut NSRunningApplication, *mut NSError)>;

/// A Launch Services completion handler that reports a failure, if any.
/// It runs on a background queue; `notify::post` is thread-safe.
fn failure_reporter(name: &str) -> OpenCompletion {
    let name = name.to_owned();
    RcBlock::new(
        move |_app: *mut NSRunningApplication, error: *mut NSError| {
            // SAFETY: Launch Services passes either null or a valid error
            // that lives for the duration of the handler.
            if let Some(error) = unsafe { error.as_ref() } {
                notify::post(Notice {
                    title: name.clone(),
                    body: error.localizedDescription().to_string(),
                });
            }
        },
    )
}

/// Whether an app has no window on screen (none at all, or all minimised).
/// Without Accessibility permission the answer is unknown and reported as
/// `false`, which leaves a plain activation as it is.
fn has_no_open_window(pid: i32) -> bool {
    permissions::accessibility_trusted() && open_windows(pid).is_empty()
}

/// An app's non-minimised windows, frontmost first.
fn open_windows(pid: i32) -> Vec<CFRetained<CFType>> {
    // SAFETY: creating an element for any pid is valid; the result is +1.
    let Some(app) = NonNull::new(unsafe { ffi::AXUIElementCreateApplication(pid) }) else {
        return Vec::new();
    };
    // SAFETY: `app` is the +1 reference returned just above.
    let app: CFRetained<CFType> = unsafe { CFRetained::from_raw(app) };
    // SAFETY: `app` is a valid AXUIElement.
    unsafe { ffi::AXUIElementSetMessagingTimeout(&app, AX_TIMEOUT_SECONDS) };
    let Some(windows) = copy_attribute(AttributeRequest {
        element: &app,
        name: "AXWindows",
    }) else {
        return Vec::new();
    };
    let Ok(windows) = windows.downcast::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY: `AXWindows` is documented to hold AXUIElements, which are
    // Core Foundation objects.
    let windows: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(windows) };
    windows
        .to_vec()
        .into_iter()
        .filter(|window| !is_minimized(window))
        .collect()
}

fn is_minimized(window: &CFType) -> bool {
    copy_attribute(AttributeRequest {
        element: window,
        name: "AXMinimized",
    })
    .and_then(|value| value.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
    .unwrap_or(false)
}

/// Brings one window to the front of its (already frontmost) app.
fn raise(window: &CFType) {
    let main: &CFType = CFBoolean::new(true).as_ref();
    // SAFETY: `window` is a valid AXUIElement and both strings are valid
    // attribute/action names. A window closed since the snapshot makes the
    // calls fail with an error code, which is ignored.
    unsafe {
        ffi::AXUIElementPerformAction(window, &CFString::from_static_str("AXRaise"));
        ffi::AXUIElementSetAttributeValue(window, &CFString::from_static_str("AXMain"), main);
    }
}

struct AttributeRequest<'a> {
    element: &'a ffi::AXUIElement,
    name: &'static str,
}

/// Reads one Accessibility attribute, or `None` on any error.
fn copy_attribute(req: AttributeRequest<'_>) -> Option<CFRetained<CFType>> {
    let AttributeRequest { element, name } = req;
    let mut value: *const CFType = ptr::null();
    // SAFETY: `element` is a valid AXUIElement and `value` a valid
    // out-pointer; on success it receives a +1 reference.
    let status = unsafe {
        ffi::AXUIElementCopyAttributeValue(element, &CFString::from_static_str(name), &mut value)
    };
    if status != ffi::kAXErrorSuccess {
        return None;
    }
    let value = NonNull::new(value.cast_mut())?;
    // SAFETY: a successful copy hands over ownership of a +1 reference.
    Some(unsafe { CFRetained::from_raw(value) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_hosts_get_https() {
        assert_eq!(normalize_url("example.com"), "https://example.com");
        assert_eq!(
            normalize_url(" example.com/a?b=c "),
            "https://example.com/a?b=c"
        );
        assert_eq!(normalize_url("localhost:3000"), "https://localhost:3000");
        assert_eq!(
            normalize_url("localhost:3000/x"),
            "https://localhost:3000/x"
        );
    }

    #[test]
    fn existing_schemes_are_kept() {
        assert_eq!(normalize_url("https://example.com"), "https://example.com");
        assert_eq!(normalize_url("mailto:a@b.c"), "mailto:a@b.c");
        assert_eq!(
            normalize_url("obsidian://open?vault=x"),
            "obsidian://open?vault=x"
        );
        assert_eq!(
            normalize_url("x-apple.systempreferences:com.apple.x"),
            "x-apple.systempreferences:com.apple.x"
        );
        assert_eq!(normalize_url(""), "");
    }

    #[test]
    fn system_apps_resolve_by_path_and_by_bundle_id() {
        let by_path = AppRef {
            bundle_id: None,
            location: BookmarkedPath::from_path("/System/Library/CoreServices/Finder.app"),
        };
        assert!(application_url(&by_path).is_some());

        let moved = AppRef {
            bundle_id: Some("com.apple.finder".to_owned()),
            location: BookmarkedPath::from_path("/Applications/Finder-was-here.app"),
        };
        let found = application_url(&moved).expect("found through Launch Services");
        let refreshed = found.refreshed.expect("the stale path is corrected");
        assert!(refreshed.path.ends_with("Finder.app"));

        let missing = AppRef {
            bundle_id: Some("dev.rightmand.does-not-exist".to_owned()),
            location: BookmarkedPath::from_path("/Applications/Missing.app"),
        };
        assert!(application_url(&missing).is_none());
    }
}
