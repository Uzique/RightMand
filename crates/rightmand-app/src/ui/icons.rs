//! Icons for palette entries.
//!
//! An entry's icon is described by a pure [`IconSpec`] (testable without
//! AppKit) and turned into an `NSImage` on demand. File icons come from
//! `NSWorkspace` and are cached for the life of the process, since the HUD
//! asks for the same handful of icons every time it appears.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2_app_kit::{NSImage, NSWorkspace};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use rightmand_core::palette::{Entry, Target};

use super::ns;
use crate::macos::bookmark;

thread_local! {
    static FILE_ICONS: RefCell<HashMap<PathBuf, Retained<NSImage>>> = RefCell::new(HashMap::new());
}

/// What to draw next to an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconSpec {
    /// An SF Symbol, by name.
    Symbol(String),
    /// An emoji (or any short text), drawn as text.
    Emoji(String),
    /// The Finder icon of a file, folder or application.
    File(PathBuf),
}

impl IconSpec {
    /// The icon for a palette entry: its override if it has one, otherwise
    /// one derived from its target.
    pub fn for_entry(entry: &Entry) -> IconSpec {
        if let Some(icon) = entry.icon.as_deref().filter(|icon| !icon.trim().is_empty()) {
            return if entry.icon_is_symbol() {
                IconSpec::Symbol(icon.to_owned())
            } else {
                IconSpec::Emoji(icon.to_owned())
            };
        }
        match &entry.target {
            Target::App(app) => IconSpec::File(bookmark::expand_tilde(&app.app.location.path)),
            Target::File(file) => IconSpec::File(bookmark::expand_tilde(&file.location.path)),
            Target::Shell(_) => IconSpec::Symbol("terminal".to_owned()),
            Target::AppleScript(_) => IconSpec::Symbol("applescript".to_owned()),
            Target::Url(_) => IconSpec::Symbol("globe".to_owned()),
            Target::Subpalette(_) => IconSpec::Symbol("square.grid.2x2".to_owned()),
        }
    }

    /// The image to draw, or `None` for an emoji (drawn as text) and for a
    /// symbol name macOS does not know.
    pub fn image(&self) -> Option<Retained<NSImage>> {
        match self {
            IconSpec::Symbol(name) => symbol(name),
            IconSpec::Emoji(_) => None,
            IconSpec::File(path) => Some(file_icon(path)),
        }
    }
}

/// An SF Symbol image, if the running macOS has one by that name.
pub fn symbol(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), None)
}

/// The Finder icon for a path, cached.
pub fn file_icon(path: &Path) -> Retained<NSImage> {
    FILE_ICONS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(image) = cache.get(path) {
            return image.clone();
        }
        // Resolve symlinks first: `/Applications/Safari.app` is one, and its
        // own icon would carry an alias arrow.
        let real = bookmark::canonical(path);
        let image = NSWorkspace::sharedWorkspace().iconForFile(&ns(&real.to_string_lossy()));
        // Icon Services hands back a lazy image; asking for a bitmap now
        // makes it load, so the first HUD that shows it is not blank.
        let mut rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(64.0, 64.0));
        // SAFETY: `rect` is a valid in/out pointer for the duration of the
        // call; nil context and hints are allowed.
        let _ = unsafe { image.CGImageForProposedRect_context_hints(&mut rect, None, None) };
        cache.insert(path.to_path_buf(), image.clone());
        image
    })
}

/// Loads the icons of every entry ahead of time, so showing the HUD does no
/// icon lookups. Cheap when they are already cached.
pub fn warm(specs: &[IconSpec]) {
    for spec in specs {
        if let IconSpec::File(path) = spec {
            file_icon(path);
        }
    }
}

/// Drops every cached file icon. Called after the config changes, so an app
/// that was updated or replaced gets its new icon.
pub fn forget_file_icons() {
    FILE_ICONS.with(|cache| cache.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use rightmand_core::key::Key;
    use rightmand_core::palette::{
        AppRef, AppTarget, BookmarkedPath, NewEntryRequest, SubpaletteTarget, UrlTarget,
    };

    use super::*;

    fn entry(target: Target) -> Entry {
        Entry::new(NewEntryRequest {
            key: Key::new('x'),
            name: "X".to_owned(),
            target,
        })
    }

    #[test]
    fn targets_get_sensible_default_icons() {
        let app = entry(Target::App(AppTarget {
            app: AppRef {
                bundle_id: None,
                location: BookmarkedPath::from_path("/Applications/Safari.app"),
            },
            repress: None,
        }));
        assert_eq!(
            IconSpec::for_entry(&app),
            IconSpec::File(PathBuf::from("/Applications/Safari.app"))
        );
        let url = entry(Target::Url(UrlTarget {
            url: "https://example.com".to_owned(),
        }));
        assert_eq!(
            IconSpec::for_entry(&url),
            IconSpec::Symbol("globe".to_owned())
        );
        let palette = entry(Target::Subpalette(SubpaletteTarget::default()));
        assert_eq!(
            IconSpec::for_entry(&palette),
            IconSpec::Symbol("square.grid.2x2".to_owned())
        );
    }

    #[test]
    fn overrides_win_and_are_classified() {
        let mut item = entry(Target::Url(UrlTarget {
            url: "https://example.com".to_owned(),
        }));
        item.icon = Some("folder.fill".to_owned());
        assert_eq!(
            IconSpec::for_entry(&item),
            IconSpec::Symbol("folder.fill".to_owned())
        );
        item.icon = Some("🚀".to_owned());
        assert_eq!(IconSpec::for_entry(&item), IconSpec::Emoji("🚀".to_owned()));
        item.icon = Some("  ".to_owned());
        assert_eq!(
            IconSpec::for_entry(&item),
            IconSpec::Symbol("globe".to_owned())
        );
    }
}
