//! Discovering applications: the frontmost one, the running ones and the
//! ones installed in the standard folders.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSBundle, NSString};
use rightmand_core::palette::AppRef;

use super::bookmark;

/// Folders scanned for installed applications, one level deep plus their
/// `Utilities` subfolder.
const APPLICATION_FOLDERS: [&str; 4] = [
    "/Applications",
    "/System/Applications",
    "/System/Library/CoreServices/Applications",
    "~/Applications",
];

/// Builds the reference RightMand stores for the application at `path`:
/// its bundle identifier, its path and a bookmark.
pub fn describe(path: &Path) -> AppRef {
    let bundle_id = NSBundle::bundleWithPath(&NSString::from_str(&path.to_string_lossy()))
        .and_then(|bundle| bundle.bundleIdentifier())
        .map(|id| id.to_string());
    AppRef {
        bundle_id,
        location: bookmark::capture(path),
    }
}

/// The application the user is working in, unless that is RightMand itself.
pub fn frontmost() -> Option<AppRef> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    if is_self(&app) {
        return None;
    }
    bundle_path(&app).map(|path| describe(&path))
}

/// Bundle paths of the running applications that have a Dock presence,
/// sorted by name.
pub fn running() -> Vec<PathBuf> {
    let apps = NSWorkspace::sharedWorkspace().runningApplications();
    let paths: BTreeSet<PathBuf> = apps
        .iter()
        .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
        .filter(|app| !is_self(app))
        .filter_map(|app| bundle_path(&app))
        .collect();
    sorted_by_name(paths)
}

/// Bundle paths of the applications installed in the standard folders,
/// sorted by name.
pub fn installed() -> Vec<PathBuf> {
    let mut found = BTreeSet::new();
    for folder in APPLICATION_FOLDERS {
        let folder = bookmark::expand_tilde(folder);
        found.extend(apps_in(&folder));
        found.extend(apps_in(&folder.join("Utilities")));
    }
    sorted_by_name(found)
}

/// The bundle path of a running application.
pub fn bundle_path(app: &NSRunningApplication) -> Option<PathBuf> {
    app.bundleURL().and_then(|url| bookmark::url_path(&url))
}

/// Whether `path` names an application bundle.
pub fn is_app_bundle(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "app") && path.is_dir()
}

fn is_self(app: &Retained<NSRunningApplication>) -> bool {
    app.processIdentifier() == NSRunningApplication::currentApplication().processIdentifier()
}

/// The application bundles directly inside `folder`.
fn apps_in(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_app_bundle(path))
        .collect()
}

fn sorted_by_name(paths: BTreeSet<PathBuf>) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = paths.into_iter().collect();
    paths.sort_by_key(|path| {
        path.file_stem()
            .map(|stem| stem.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_apps_include_system_apps_sorted_by_name() {
        let apps = installed();
        assert!(
            apps.iter().any(|path| path.ends_with("Safari.app")),
            "Safari is found among {} apps",
            apps.len()
        );
        let names: Vec<String> = apps
            .iter()
            .map(|path| path.file_stem().unwrap().to_string_lossy().to_lowercase())
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    #[test]
    fn describe_reads_the_bundle_identifier() {
        let finder = describe(Path::new("/System/Library/CoreServices/Finder.app"));
        assert_eq!(finder.bundle_id.as_deref(), Some("com.apple.finder"));
        assert!(finder.location.bookmark.is_some());
    }

    #[test]
    fn only_app_directories_count_as_bundles() {
        assert!(is_app_bundle(Path::new(
            "/System/Library/CoreServices/Finder.app"
        )));
        assert!(!is_app_bundle(Path::new("/System/Library/CoreServices")));
        assert!(!is_app_bundle(Path::new("/Applications/Missing.app")));
    }
}
