//! The editor's decisions, separated from its views.
//!
//! Everything here is a pure function of the palette (plus, for dropped
//! files, the filesystem), so the rules — where a new entry goes, what a
//! dropped file becomes, which drops are legal — are unit-tested without a
//! window.

use std::path::{Path, PathBuf};

use rightmand_core::key::Key;
use rightmand_core::palette::{
    AppTarget, AppleScriptTarget, Entry, EntryId, FileTarget, Issue, NewEntryRequest, Palette,
    ScriptSource, ShellMode, ShellTarget, SubpaletteTarget, SuggestKeyRequest, Target, UrlTarget,
};

use crate::macos::{apps, bookmark};

/// File extensions treated as AppleScript when dropped.
const APPLESCRIPT_EXTENSIONS: [&str; 3] = ["scpt", "scptd", "applescript"];
/// File extensions treated as shell scripts when dropped.
const SHELL_EXTENSIONS: [&str; 5] = ["sh", "zsh", "bash", "fish", "command"];

/// The entry kinds the "Add" menu can create from nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlankKind {
    /// An inline shell script.
    Shell,
    /// An inline AppleScript.
    AppleScript,
    /// A URL.
    Url,
    /// An empty subpalette.
    Subpalette,
}

impl BlankKind {
    /// Every kind, in menu order.
    pub const ALL: [BlankKind; 4] = [
        BlankKind::Shell,
        BlankKind::AppleScript,
        BlankKind::Url,
        BlankKind::Subpalette,
    ];

    /// The menu title.
    pub fn menu_title(self) -> &'static str {
        match self {
            BlankKind::Shell => "Shell Script",
            BlankKind::AppleScript => "AppleScript",
            BlankKind::Url => "Website or Link",
            BlankKind::Subpalette => "Subpalette (Group of Shortcuts)",
        }
    }

    /// A new, keyless entry of this kind with placeholder content.
    pub fn entry(self) -> Entry {
        let (name, target) = match self {
            BlankKind::Shell => (
                "New Shell Script",
                Target::Shell(ShellTarget {
                    source: ScriptSource::Inline("echo \"Hello from RightMand\"".to_owned()),
                    mode: ShellMode::default(),
                    working_dir: None,
                }),
            ),
            BlankKind::AppleScript => (
                "New AppleScript",
                Target::AppleScript(AppleScriptTarget {
                    source: ScriptSource::Inline(
                        "display notification \"Hello from RightMand\"".to_owned(),
                    ),
                }),
            ),
            BlankKind::Url => (
                "New Link",
                Target::Url(UrlTarget {
                    url: "https://".to_owned(),
                }),
            ),
            BlankKind::Subpalette => (
                "New Subpalette",
                Target::Subpalette(SubpaletteTarget::default()),
            ),
        };
        Entry::new(NewEntryRequest {
            key: None,
            name: name.to_owned(),
            target,
        })
    }
}

/// What a file dragged in from Finder (or picked in an open panel) becomes:
/// an application, a script to run, or a file to open.
pub fn entry_for_path(path: &Path) -> Entry {
    let location = bookmark::capture(path);
    let name = location.display_name();
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let target = if apps::is_app_bundle(path) {
        Target::App(AppTarget {
            app: apps::describe(path),
            repress: None,
        })
    } else if APPLESCRIPT_EXTENSIONS.contains(&extension.as_str()) {
        Target::AppleScript(AppleScriptTarget {
            source: ScriptSource::File(location),
        })
    } else if SHELL_EXTENSIONS.contains(&extension.as_str()) {
        Target::Shell(ShellTarget {
            source: ScriptSource::File(location),
            mode: ShellMode::default(),
            working_dir: None,
        })
    } else {
        Target::File(FileTarget {
            location,
            open_with: None,
        })
    };
    Entry::new(NewEntryRequest {
        key: None,
        name,
        target,
    })
}

/// A position in the palette tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    /// The containing subpalette; `None` is the root.
    pub parent: Option<EntryId>,
    /// Position among the siblings; `None` appends.
    pub index: Option<usize>,
}

/// Parameters of [`slot_for_new_entry`].
#[derive(Clone, Copy, Debug)]
pub struct NewEntrySlotRequest<'a> {
    /// The palette being edited.
    pub palette: &'a Palette,
    /// The selected entry, if any.
    pub selection: Option<EntryId>,
}

/// Where "Add" puts a new entry: inside the selected subpalette, right
/// after the selected entry, or at the end of the root palette.
pub fn slot_for_new_entry(req: NewEntrySlotRequest<'_>) -> Slot {
    let NewEntrySlotRequest { palette, selection } = req;
    let end_of_root = Slot {
        parent: None,
        index: None,
    };
    let Some(selected) = selection.and_then(|id| palette.find(id)) else {
        return end_of_root;
    };
    if selected.target.is_subpalette() {
        return Slot {
            parent: Some(selected.id),
            index: None,
        };
    }
    match palette.locate(selected.id) {
        Some(location) => Slot {
            parent: location.parent,
            index: Some(location.index + 1),
        },
        None => end_of_root,
    }
}

/// Parameters of [`slot_for_drop`].
#[derive(Clone, Copy, Debug)]
pub struct DropSlotRequest<'a> {
    /// The palette being edited.
    pub palette: &'a Palette,
    /// The row the outline view proposes to drop on or into; `None` is the
    /// root.
    pub item: Option<EntryId>,
    /// The proposed child index, or a negative number for "on the item".
    pub child_index: isize,
}

/// Translates an outline-view drop proposal into a palette position.
///
/// Dropping *on* a subpalette appends to it; dropping on any other entry
/// means "right after it". Returns `None` when the proposed row is gone.
pub fn slot_for_drop(req: DropSlotRequest<'_>) -> Option<Slot> {
    let DropSlotRequest {
        palette,
        item,
        child_index,
    } = req;
    let index = usize::try_from(child_index).ok();
    let Some(id) = item else {
        return Some(Slot {
            parent: None,
            index,
        });
    };
    let entry = palette.find(id)?;
    if entry.target.is_subpalette() {
        return Some(Slot {
            parent: Some(id),
            index,
        });
    }
    let location = palette.locate(id)?;
    Some(Slot {
        parent: location.parent,
        index: Some(location.index + 1),
    })
}

/// Parameters of [`with_suggested_key`].
#[derive(Clone, Debug)]
pub struct SuggestedKeyRequest<'a> {
    /// The palette the entry is about to join.
    pub palette: &'a Palette,
    /// The subpalette it will sit in.
    pub parent: Option<EntryId>,
    /// The entry to give a key to.
    pub entry: Entry,
}

/// Gives a keyless entry a free key derived from its name.
pub fn with_suggested_key(req: SuggestedKeyRequest<'_>) -> Entry {
    let SuggestedKeyRequest {
        palette,
        parent,
        mut entry,
    } = req;
    if entry.key.is_none() {
        entry.key = palette.suggest_key(SuggestKeyRequest {
            parent,
            name: &entry.name,
        });
    }
    entry
}

/// Parameters of [`can_move`].
#[derive(Clone, Copy, Debug)]
pub struct CanMoveRequest<'a> {
    /// The palette being edited.
    pub palette: &'a Palette,
    /// The entry being dragged.
    pub id: EntryId,
    /// Where it would land.
    pub new_parent: Option<EntryId>,
}

/// Whether a drag may land in `new_parent`: the destination must be the
/// root or a subpalette, and a subpalette cannot be moved into itself.
pub fn can_move(req: CanMoveRequest<'_>) -> bool {
    let CanMoveRequest {
        palette,
        id,
        new_parent,
    } = req;
    if palette.find(id).is_none() {
        return false;
    }
    let Some(destination) = new_parent else {
        return true;
    };
    let Some(target) = palette.find(destination) else {
        return false;
    };
    target.target.is_subpalette()
        && destination != id
        && palette
            .ancestors(destination)
            .is_some_and(|chain| !chain.contains(&id))
}

/// What the text of a key field means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEdit {
    /// The field is empty: remove the binding.
    Clear,
    /// Bind this key.
    Set(Key),
    /// The text is not a bindable key.
    Invalid,
}

impl KeyEdit {
    /// Interprets a key field. Only the last character counts, so typing
    /// over an existing key replaces it.
    pub fn parse(text: &str) -> KeyEdit {
        match text.trim().chars().last() {
            None => KeyEdit::Clear,
            Some(c) => Key::new(c).map_or(KeyEdit::Invalid, KeyEdit::Set),
        }
    }
}

/// Parameters of [`problem`].
#[derive(Clone, Copy, Debug)]
pub struct ProblemRequest<'a> {
    /// The palette being edited.
    pub palette: &'a Palette,
    /// The entry to describe.
    pub id: EntryId,
}

/// A one-line description of what is wrong with an entry, if anything:
/// a key shared with a sibling, or no key at all.
pub fn problem(req: ProblemRequest<'_>) -> Option<String> {
    let ProblemRequest { palette, id } = req;
    for issue in palette.issues() {
        match issue {
            Issue::KeyConflict { key, entries, .. } if entries.contains(&id) => {
                let others: Vec<&str> = entries
                    .iter()
                    .filter(|other| **other != id)
                    .filter_map(|other| palette.find(*other))
                    .map(|entry| entry.name.as_str())
                    .collect();
                return Some(format!(
                    "{} is also used by {}. Only the one higher in the list works.",
                    key.keycap(),
                    others.join(", ")
                ));
            }
            Issue::MissingKey { entry } if entry == id => {
                return Some("Give this shortcut a key so you can use it.".to_owned());
            }
            Issue::TooDeep { entry } if entry == id => {
                return Some("This is nested too deeply to be reached.".to_owned());
            }
            _ => {}
        }
    }
    None
}

/// The label next to the HUD delay slider.
pub fn delay_label(delay_ms: u32) -> String {
    if delay_ms == 0 {
        "Immediately".to_owned()
    } else {
        format!("{delay_ms} ms")
    }
}

/// Rounds a slider position to the 10 ms steps the delay is stored in.
pub fn snap_delay(value: f64) -> u32 {
    let clamped = value.clamp(0.0, f64::from(rightmand_core::config::HUD_DELAY_MAX_MS));
    // The clamp above keeps the value well inside `u32`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let snapped = ((clamped / 10.0).round() * 10.0) as u32;
    snapped
}

/// What a shortcut does, in a few plain words, for the editor's list.
/// Applications need no explanation beyond their name and icon; everything
/// else shows where it points.
pub fn row_detail(entry: &Entry) -> String {
    match &entry.target {
        Target::App(_) => "Application".to_owned(),
        Target::File(file) => match &file.open_with {
            Some(app) => format!(
                "{} · opens with {}",
                file.location.path,
                app.location.display_name()
            ),
            None => file.location.path.clone(),
        },
        Target::Shell(shell) => format!("Shell script · {}", shell.source.summary()),
        Target::AppleScript(script) => format!("AppleScript · {}", script.source.summary()),
        Target::Url(url) => url.url.clone(),
        Target::Subpalette(sub) => match sub.entries.len() {
            0 => "Subpalette · empty".to_owned(),
            1 => "Subpalette · 1 shortcut".to_owned(),
            count => format!("Subpalette · {count} shortcuts"),
        },
    }
}

/// An application the picker can offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerApp {
    /// The name shown in the list.
    pub name: String,
    /// The application bundle.
    pub path: PathBuf,
    /// Whether the application is open right now.
    pub running: bool,
}

/// Parameters of [`picker_apps`].
#[derive(Clone, Copy, Debug)]
pub struct PickerAppsRequest<'a> {
    /// Bundle paths of the applications that are open.
    pub running: &'a [PathBuf],
    /// Bundle paths of the applications installed in the standard folders.
    pub installed: &'a [PathBuf],
}

/// The picker's list: the applications that are open, then every other
/// installed one, each group in alphabetical order. An application that is
/// both open and installed appears once, among the open ones.
pub fn picker_apps(req: PickerAppsRequest<'_>) -> Vec<PickerApp> {
    let mut apps: Vec<PickerApp> = Vec::new();
    for (paths, running) in [(req.running, true), (req.installed, false)] {
        let mut group: Vec<PickerApp> = paths
            .iter()
            .filter_map(|path| {
                let name = path.file_stem()?.to_string_lossy().into_owned();
                Some(PickerApp {
                    name,
                    path: path.clone(),
                    running,
                })
            })
            .collect();
        group.sort_by_key(|app| app.name.to_lowercase());
        for app in group {
            if apps.iter().all(|known| known.name != app.name) {
                apps.push(app);
            }
        }
    }
    apps
}

/// Parameters of [`filter_apps`].
#[derive(Clone, Copy, Debug)]
pub struct FilterAppsRequest<'a> {
    /// The picker's full list.
    pub apps: &'a [PickerApp],
    /// What has been typed into the search field.
    pub query: &'a str,
}

/// Indexes of the applications whose name contains the query, ignoring
/// case. Names that start with it come first, so typing "ch" puts Chrome
/// above "Activity Chart". An empty query matches everything.
pub fn filter_apps(req: FilterAppsRequest<'_>) -> Vec<usize> {
    let FilterAppsRequest { apps, query } = req;
    let query = query.trim().to_lowercase();
    let mut starting = Vec::new();
    let mut containing = Vec::new();
    for (index, app) in apps.iter().enumerate() {
        let name = app.name.to_lowercase();
        if name.starts_with(&query) {
            starting.push(index);
        } else if name.contains(&query) {
            containing.push(index);
        }
    }
    starting.extend(containing);
    starting
}

#[cfg(test)]
mod tests {
    use rightmand_core::palette::InsertRequest;

    use super::*;

    fn url(key: Option<char>, name: &str) -> Entry {
        Entry::new(NewEntryRequest {
            key: key.and_then(Key::new),
            name: name.to_owned(),
            target: Target::Url(UrlTarget {
                url: "https://example.com".to_owned(),
            }),
        })
    }

    struct Fixture {
        palette: Palette,
        safari: EntryId,
        messaging: EntryId,
        slack: EntryId,
        deep: EntryId,
    }

    fn fixture() -> Fixture {
        let slack = url(Some('s'), "Slack");
        let deep = Entry::new(NewEntryRequest {
            key: Key::new('d'),
            name: "Deep".to_owned(),
            target: Target::Subpalette(SubpaletteTarget::default()),
        });
        let ids = (slack.id, deep.id);
        let messaging = Entry::new(NewEntryRequest {
            key: Key::new('m'),
            name: "Messaging".to_owned(),
            target: Target::Subpalette(SubpaletteTarget {
                entries: vec![slack, deep],
            }),
        });
        let safari = url(Some('s'), "Safari");
        Fixture {
            safari: safari.id,
            messaging: messaging.id,
            slack: ids.0,
            deep: ids.1,
            palette: Palette {
                entries: vec![safari, messaging],
            },
        }
    }

    #[test]
    fn new_entries_land_near_the_selection() {
        let f = fixture();
        let slot = |selection| {
            slot_for_new_entry(NewEntrySlotRequest {
                palette: &f.palette,
                selection,
            })
        };
        assert_eq!(
            slot(None),
            Slot {
                parent: None,
                index: None
            }
        );
        assert_eq!(
            slot(Some(f.safari)),
            Slot {
                parent: None,
                index: Some(1)
            }
        );
        assert_eq!(
            slot(Some(f.messaging)),
            Slot {
                parent: Some(f.messaging),
                index: None
            }
        );
        assert_eq!(
            slot(Some(f.slack)),
            Slot {
                parent: Some(f.messaging),
                index: Some(1)
            }
        );
        assert_eq!(
            slot(Some(EntryId::fresh())),
            Slot {
                parent: None,
                index: None
            }
        );
    }

    #[test]
    fn drop_proposals_map_to_palette_positions() {
        let f = fixture();
        let slot = |item, child_index| {
            slot_for_drop(DropSlotRequest {
                palette: &f.palette,
                item,
                child_index,
            })
        };
        let at = |parent, index| Some(Slot { parent, index });
        assert_eq!(slot(None, -1), at(None, None));
        assert_eq!(slot(None, 1), at(None, Some(1)));
        assert_eq!(slot(Some(f.messaging), -1), at(Some(f.messaging), None));
        assert_eq!(slot(Some(f.messaging), 0), at(Some(f.messaging), Some(0)));
        assert_eq!(slot(Some(f.safari), -1), at(None, Some(1)), "after Safari");
        assert_eq!(slot(Some(f.slack), -1), at(Some(f.messaging), Some(1)));
        assert_eq!(slot(Some(EntryId::fresh()), -1), None);
    }

    #[test]
    fn subpalettes_cannot_be_dropped_into_themselves() {
        let f = fixture();
        let can = |id, new_parent| {
            can_move(CanMoveRequest {
                palette: &f.palette,
                id,
                new_parent,
            })
        };
        assert!(can(f.slack, None));
        assert!(can(f.safari, Some(f.messaging)));
        assert!(can(f.safari, Some(f.deep)));
        assert!(!can(f.messaging, Some(f.messaging)));
        assert!(!can(f.messaging, Some(f.deep)));
        assert!(!can(f.safari, Some(f.slack)), "Slack is not a subpalette");
        assert!(!can(EntryId::fresh(), None));
    }

    #[test]
    fn suggested_keys_avoid_siblings() {
        let f = fixture();
        let entry = with_suggested_key(SuggestedKeyRequest {
            palette: &f.palette,
            parent: None,
            entry: url(None, "Slack"),
        });
        assert_eq!(
            entry.key,
            Key::new('l'),
            "s is Safari's, so the next letter"
        );
        let kept = with_suggested_key(SuggestedKeyRequest {
            palette: &f.palette,
            parent: None,
            entry: url(Some('z'), "Slack"),
        });
        assert_eq!(kept.key, Key::new('z'), "an existing key is left alone");
    }

    #[test]
    fn key_fields_take_the_last_character() {
        assert_eq!(KeyEdit::parse(""), KeyEdit::Clear);
        assert_eq!(KeyEdit::parse("  "), KeyEdit::Clear);
        assert_eq!(KeyEdit::parse("S"), KeyEdit::Set(Key::new('s').unwrap()));
        assert_eq!(KeyEdit::parse("SX"), KeyEdit::Set(Key::new('x').unwrap()));
        assert_eq!(KeyEdit::parse("é"), KeyEdit::Invalid);
    }

    #[test]
    fn problems_name_the_other_party() {
        let mut f = fixture();
        assert_eq!(
            problem(ProblemRequest {
                palette: &f.palette,
                id: f.safari
            }),
            None
        );
        let rival = url(Some('s'), "Spotify");
        let rival_id = rival.id;
        let keyless = url(None, "Keyless");
        let keyless_id = keyless.id;
        for entry in [rival, keyless] {
            f.palette
                .insert(InsertRequest {
                    entry,
                    parent: None,
                    index: None,
                })
                .expect("root insert");
        }
        let safari = problem(ProblemRequest {
            palette: &f.palette,
            id: f.safari,
        })
        .expect("conflict");
        assert!(safari.contains("Spotify") && safari.starts_with('S'));
        let spotify = problem(ProblemRequest {
            palette: &f.palette,
            id: rival_id,
        })
        .expect("conflict");
        assert!(spotify.contains("Safari"));
        assert!(problem(ProblemRequest {
            palette: &f.palette,
            id: keyless_id
        })
        .expect("missing key")
        .contains("Give this shortcut a key"));
        // Slack shares `s` with Safari, but in a different palette.
        assert_eq!(
            problem(ProblemRequest {
                palette: &f.palette,
                id: f.slack
            }),
            None
        );
    }

    #[test]
    fn dropped_files_become_the_right_kind_of_entry() {
        let app = entry_for_path(Path::new("/System/Library/CoreServices/Finder.app"));
        assert_eq!(app.name, "Finder");
        assert!(
            matches!(&app.target, Target::App(t) if t.app.bundle_id.as_deref() == Some("com.apple.finder"))
        );

        let folder = entry_for_path(Path::new("/usr/bin"));
        assert!(matches!(folder.target, Target::File(_)));

        let shell = entry_for_path(Path::new("/tmp/deploy.SH"));
        assert!(matches!(
            &shell.target,
            Target::Shell(t) if matches!(t.source, ScriptSource::File(_))
        ));
        let script = entry_for_path(Path::new("/tmp/tidy.scpt"));
        assert!(matches!(script.target, Target::AppleScript(_)));
        let link = entry_for_path(Path::new("/tmp/Docs.webloc"));
        assert!(matches!(link.target, Target::File(_)));
        assert!(app.key.is_none() && folder.key.is_none());
    }

    #[test]
    fn delay_is_snapped_and_labelled() {
        assert_eq!(snap_delay(0.0), 0);
        assert_eq!(snap_delay(154.9), 150);
        assert_eq!(snap_delay(155.0), 160);
        assert_eq!(snap_delay(5000.0), 1000);
        assert_eq!(snap_delay(-3.0), 0);
        assert_eq!(delay_label(0), "Immediately");
        assert_eq!(delay_label(150), "150 ms");
    }

    #[test]
    fn rows_describe_what_they_open_in_plain_words() {
        let app = entry_for_path(Path::new("/System/Library/CoreServices/Finder.app"));
        assert_eq!(row_detail(&app), "Application");
        assert_eq!(row_detail(&url(Some('g'), "GitHub")), "https://example.com");
        let shell = BlankKind::Shell.entry();
        assert_eq!(
            row_detail(&shell),
            "Shell script · echo \"Hello from RightMand\""
        );
        let mut group = BlankKind::Subpalette.entry();
        assert_eq!(row_detail(&group), "Subpalette · empty");
        if let Target::Subpalette(sub) = &mut group.target {
            sub.entries.push(url(Some('a'), "A"));
        }
        assert_eq!(row_detail(&group), "Subpalette · 1 shortcut");
    }

    #[test]
    fn picker_lists_open_apps_first_and_each_app_once() {
        let running = [
            PathBuf::from("/Applications/Safari.app"),
            PathBuf::from("/Applications/Arc.app"),
        ];
        let installed = [
            PathBuf::from("/Applications/Zed.app"),
            PathBuf::from("/System/Applications/Calculator.app"),
            PathBuf::from("/System/Volumes/Preboot/Cryptexes/App/Safari.app"),
        ];
        let apps = picker_apps(PickerAppsRequest {
            running: &running,
            installed: &installed,
        });
        let names: Vec<(&str, bool)> = apps
            .iter()
            .map(|app| (app.name.as_str(), app.running))
            .collect();
        assert_eq!(
            names,
            [
                ("Arc", true),
                ("Safari", true),
                ("Calculator", false),
                ("Zed", false)
            ]
        );
        assert_eq!(apps[1].path, Path::new("/Applications/Safari.app"));
    }

    #[test]
    fn picker_search_ignores_case_and_prefers_names_that_start_with_it() {
        let installed = [
            PathBuf::from("/Applications/Google Chrome.app"),
            PathBuf::from("/Applications/Chess.app"),
            PathBuf::from("/Applications/Notes.app"),
        ];
        let apps = picker_apps(PickerAppsRequest {
            running: &[],
            installed: &installed,
        });
        let found = |query: &str| -> Vec<&str> {
            filter_apps(FilterAppsRequest { apps: &apps, query })
                .into_iter()
                .map(|index| apps[index].name.as_str())
                .collect()
        };
        assert_eq!(found(""), ["Chess", "Google Chrome", "Notes"]);
        assert_eq!(found(" CH "), ["Chess", "Google Chrome"]);
        assert_eq!(found("chro"), ["Google Chrome"]);
        assert!(found("xyz").is_empty());
    }
}
