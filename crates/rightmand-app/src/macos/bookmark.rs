//! `NSURL` bookmarks: file references that survive renames and moves.
//!
//! A [`BookmarkedPath`] stores a plain path (readable, hand-editable) plus an
//! optional *minimal* bookmark, base64-encoded so it fits in a TOML string.
//! When a target is used the bookmark is tried first; if the file moved, the
//! stored path is corrected, and if macOS reports the bookmark stale it is
//! regenerated. Hand-written configs without bookmarks simply use the path.

use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::AnyThread;
use objc2_foundation::{
    NSData, NSDataBase64DecodingOptions, NSDataBase64EncodingOptions, NSString,
    NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions, NSURL,
};
use rightmand_core::palette::BookmarkedPath;

/// Where a [`BookmarkedPath`] points right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    /// The path to use.
    pub path: PathBuf,
    /// A corrected record to store back into the config, when the file moved
    /// or its bookmark went stale.
    pub refreshed: Option<BookmarkedPath>,
}

/// Records `path` together with a fresh bookmark (when the file exists).
pub fn capture(path: &Path) -> BookmarkedPath {
    BookmarkedPath {
        path: path.to_string_lossy().into_owned(),
        bookmark: create(path),
    }
}

/// Resolves a stored location, preferring its bookmark over its path.
pub fn locate(location: &BookmarkedPath) -> Located {
    let stored = expand_tilde(&location.path);
    let Some(resolved) = location.bookmark.as_deref().and_then(resolve) else {
        return Located {
            path: stored,
            refreshed: None,
        };
    };
    // Bookmarks resolve to canonical paths (`/private/var/…`), so compare
    // canonical forms: a stored path that merely goes through a symlink has
    // not moved and keeps the spelling the user gave it.
    let moved = canonical(&stored) != canonical(&resolved.path);
    let path = if moved { resolved.path } else { stored };
    let refreshed = (moved || resolved.stale).then(|| BookmarkedPath {
        path: if moved {
            path.to_string_lossy().into_owned()
        } else {
            location.path.clone()
        },
        bookmark: if resolved.stale {
            create(&path).or_else(|| location.bookmark.clone())
        } else {
            location.bookmark.clone()
        },
    });
    Located { path, refreshed }
}

/// Expands a leading `~` to the user's home directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match (path.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}

/// The path with symlinks resolved, or unchanged if it cannot be resolved
/// (for instance because nothing exists there).
pub fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Converts a path to a file `NSURL`.
pub fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

/// Converts a file `NSURL` back to a path.
pub fn url_path(url: &NSURL) -> Option<PathBuf> {
    url.path().map(|path| PathBuf::from(path.to_string()))
}

struct ResolvedBookmark {
    path: PathBuf,
    stale: bool,
}

fn create(path: &Path) -> Option<String> {
    if !path.exists() {
        return None;
    }
    let data = file_url(path)
        .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
            NSURLBookmarkCreationOptions::MinimalBookmark,
            None,
            None,
        )
        .ok()?;
    let encoded = data.base64EncodedStringWithOptions(NSDataBase64EncodingOptions(0));
    Some(encoded.to_string())
}

fn resolve(bookmark: &str) -> Option<ResolvedBookmark> {
    let data = NSData::initWithBase64EncodedString_options(
        NSData::alloc(),
        &NSString::from_str(bookmark),
        NSDataBase64DecodingOptions::IgnoreUnknownCharacters,
    )?;
    let mut stale = Bool::NO;
    // SAFETY: `stale` outlives the call and is a valid `BOOL` out-pointer.
    let url = unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            &data,
            NSURLBookmarkResolutionOptions::WithoutUI
                | NSURLBookmarkResolutionOptions::WithoutMounting,
            None,
            &mut stale,
        )
    }
    .ok()?;
    Some(ResolvedBookmark {
        path: url_path(&url)?,
        stale: stale.as_bool(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expands_to_home() {
        let home = PathBuf::from(std::env::var_os("HOME").expect("HOME is set"));
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/Documents"), home.join("Documents"));
        assert_eq!(expand_tilde("/usr/bin"), PathBuf::from("/usr/bin"));
        assert_eq!(expand_tilde("~other/x"), PathBuf::from("~other/x"));
    }

    #[test]
    fn bookmark_follows_a_renamed_file() {
        let dir = std::env::temp_dir().join(format!("rightmand-bookmark-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let before = dir.join("before.txt");
        let after = dir.join("after.txt");
        std::fs::write(&before, b"x").expect("write file");

        let location = capture(&before);
        assert!(location.bookmark.is_some(), "a bookmark was created");
        assert_eq!(locate(&location).refreshed, None);

        std::fs::rename(&before, &after).expect("rename file");
        let located = locate(&location);
        let canonical = std::fs::canonicalize(&after).expect("canonical path");
        assert_eq!(
            std::fs::canonicalize(&located.path).expect("canonical path"),
            canonical
        );
        assert!(located.refreshed.is_some(), "the stored path is corrected");

        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn missing_bookmark_falls_back_to_the_path() {
        let location = BookmarkedPath::from_path("/Applications/Nope.app");
        let located = locate(&location);
        assert_eq!(located.path, PathBuf::from("/Applications/Nope.app"));
        assert_eq!(located.refreshed, None);
    }

    #[test]
    fn garbage_bookmark_falls_back_to_the_path() {
        let location = BookmarkedPath {
            path: "/tmp/somewhere".to_owned(),
            bookmark: Some("not a bookmark".to_owned()),
        };
        assert_eq!(locate(&location).path, PathBuf::from("/tmp/somewhere"));
    }
}
