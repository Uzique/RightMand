//! The palette tree: entries, targets, validation, and structural edits.
//!
//! A [`Palette`] is an ordered tree. Leaves launch something; inner nodes are
//! subpalettes. The editor mutates the tree through the methods here, and the
//! event tap never touches it directly — it works from a flattened, immutable
//! [`PaletteIndex`] compiled from the tree.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::key::Key;

/// Maximum nesting depth that is indexed. Deeper entries are reported by
/// [`Palette::issues`] and are simply unreachable; the limit only exists so a
/// hostile or corrupt config cannot blow the stack.
pub const MAX_DEPTH: usize = 64;

/// Process-unique identity of an [`Entry`].
///
/// Ids are assigned when an entry is created or loaded and are never written
/// to disk: the config file stays free of bookkeeping, and the UI still gets
/// a stable handle that survives reordering and moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(u64);

impl EntryId {
    /// Allocates an id that has not been handed out before in this process.
    pub fn fresh() -> EntryId {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        EntryId(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// The raw value, for round-tripping through UI toolkits.
    pub fn as_u64(self) -> u64 {
        self.0
    }

    /// Rebuilds an id from [`EntryId::as_u64`].
    pub fn from_u64(raw: u64) -> EntryId {
        EntryId(raw)
    }
}

/// What happens when a shortcut is pressed for an app that is already
/// frontmost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepressAction {
    /// Hide the app, revealing whatever was behind it.
    #[default]
    HideApp,
    /// Walk through the app's windows in most-recently-used order.
    CycleWindows,
    /// Leave everything as it is.
    DoNothing,
}

impl RepressAction {
    /// Every variant, in the order the UI lists them.
    pub const ALL: [RepressAction; 3] = [
        RepressAction::HideApp,
        RepressAction::CycleWindows,
        RepressAction::DoNothing,
    ];

    /// Human-readable label.
    pub fn label(self) -> &'static str {
        match self {
            RepressAction::HideApp => "Hide App",
            RepressAction::CycleWindows => "Cycle Windows",
            RepressAction::DoNothing => "Do Nothing",
        }
    }
}

/// A filesystem location that survives moves and renames.
///
/// `path` is what the user sees and the fallback when no bookmark exists;
/// `bookmark` is base64-encoded macOS `NSURL` minimal bookmark data. The
/// launcher resolves the bookmark first and rewrites both fields when the
/// item has moved.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BookmarkedPath {
    /// Last known absolute path.
    pub path: String,
    /// Base64 `NSURL` bookmark data, if one could be created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bookmark: Option<String>,
}

impl BookmarkedPath {
    /// A location known only by path (no bookmark yet).
    pub fn from_path(path: impl Into<String>) -> BookmarkedPath {
        BookmarkedPath {
            path: path.into(),
            bookmark: None,
        }
    }

    /// The final path component without a trailing `.app`, for display.
    pub fn display_name(&self) -> String {
        let trimmed = self.path.trim_end_matches('/');
        let last = trimmed.rsplit('/').next().unwrap_or(trimmed);
        let last = last.strip_suffix(".app").unwrap_or(last);
        if last.is_empty() {
            self.path.clone()
        } else {
            last.to_owned()
        }
    }
}

/// A reference to an application: bundle identifier first, location second.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AppRef {
    /// `CFBundleIdentifier`, the primary way to find the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// Bookmark and fallback path of the `.app` bundle.
    #[serde(flatten)]
    pub location: BookmarkedPath,
}

/// Launch, focus, or re-press an application.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppTarget {
    /// Which application.
    #[serde(flatten)]
    pub app: AppRef,
    /// Per-shortcut override of the global re-press action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repress: Option<RepressAction>,
}

/// Open a file, folder or project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTarget {
    /// What to open.
    #[serde(flatten)]
    pub location: BookmarkedPath,
    /// Open with this app instead of the system default handler.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_with: Option<AppRef>,
}

/// Where a script's source comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptSource {
    /// Source text stored directly in the config.
    #[serde(rename = "script")]
    Inline(String),
    /// A script file on disk.
    #[serde(rename = "script_file")]
    File(BookmarkedPath),
}

impl Default for ScriptSource {
    fn default() -> Self {
        ScriptSource::Inline(String::new())
    }
}

/// How a shell script is run and what is reported back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellMode {
    /// Fire and forget; output and exit status are discarded.
    Silent,
    /// Capture the exit status and post a notification when it is non-zero.
    #[default]
    NotifyOnFailure,
}

impl ShellMode {
    /// Every variant, in the order the UI lists them.
    pub const ALL: [ShellMode; 2] = [ShellMode::NotifyOnFailure, ShellMode::Silent];

    /// Human-readable label.
    pub fn label(self) -> &'static str {
        match self {
            ShellMode::Silent => "Silent",
            ShellMode::NotifyOnFailure => "Notify on Failure",
        }
    }
}

/// Run a shell script through the user's login shell.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellTarget {
    /// Inline text or a script file.
    #[serde(flatten)]
    pub source: ScriptSource,
    /// Reporting mode.
    #[serde(default)]
    pub mode: ShellMode,
    /// Working directory; the user's home directory when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
}

/// Run an AppleScript.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppleScriptTarget {
    /// Inline text or a `.scpt` / `.applescript` file.
    #[serde(flatten)]
    pub source: ScriptSource,
}

/// Open a URL with its default handler.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlTarget {
    /// `https://…` or any custom scheme.
    pub url: String,
}

/// A nested palette.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SubpaletteTarget {
    /// Child entries, in display order.
    #[serde(default)]
    pub entries: Vec<Entry>,
}

/// What an entry does when triggered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Target {
    /// An application bundle.
    App(AppTarget),
    /// A file, folder or project.
    File(FileTarget),
    /// A shell script.
    Shell(ShellTarget),
    /// An AppleScript.
    #[serde(rename = "applescript")]
    AppleScript(AppleScriptTarget),
    /// A URL.
    Url(UrlTarget),
    /// A nested palette.
    Subpalette(SubpaletteTarget),
}

impl Target {
    /// Short label for the target's type.
    pub fn kind_label(&self) -> &'static str {
        match self {
            Target::App(_) => "Application",
            Target::File(_) => "File or Folder",
            Target::Shell(_) => "Shell Script",
            Target::AppleScript(_) => "AppleScript",
            Target::Url(_) => "URL",
            Target::Subpalette(_) => "Subpalette",
        }
    }

    /// One-line description of what the target points at.
    pub fn summary(&self) -> String {
        match self {
            Target::App(app) => match &app.app.bundle_id {
                Some(bundle_id) if app.app.location.path.is_empty() => bundle_id.clone(),
                _ => app.app.location.path.clone(),
            },
            Target::File(file) => file.location.path.clone(),
            Target::Shell(shell) => shell.source.summary(),
            Target::AppleScript(script) => script.source.summary(),
            Target::Url(url) => url.url.clone(),
            Target::Subpalette(sub) => match sub.entries.len() {
                1 => "1 item".to_owned(),
                count => format!("{count} items"),
            },
        }
    }

    /// The child entries when this is a subpalette.
    pub fn children(&self) -> Option<&[Entry]> {
        match self {
            Target::Subpalette(sub) => Some(&sub.entries),
            _ => None,
        }
    }

    /// Whether this is a subpalette.
    pub fn is_subpalette(&self) -> bool {
        matches!(self, Target::Subpalette(_))
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Entry>> {
        match self {
            Target::Subpalette(sub) => Some(&mut sub.entries),
            _ => None,
        }
    }
}

impl ScriptSource {
    /// One-line description: the file path, or the first line of the script.
    pub fn summary(&self) -> String {
        match self {
            ScriptSource::Inline(text) => {
                let first = text.lines().find(|line| !line.trim().is_empty());
                first.unwrap_or("").trim().to_owned()
            }
            ScriptSource::File(location) => location.path.clone(),
        }
    }
}

/// One row of a palette.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Runtime identity; never serialised.
    #[serde(skip, default = "EntryId::fresh")]
    pub id: EntryId,
    /// The key that triggers the entry, pressed while Right ⌘ is held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Key>,
    /// Display name.
    pub name: String,
    /// Disabled entries stay in the config but are never triggered.
    #[serde(default = "enabled_by_default", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Optional icon override: an SF Symbol name (`folder.fill`) or an emoji.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// What the entry does.
    #[serde(flatten)]
    pub target: Target,
}

fn enabled_by_default() -> bool {
    true
}

#[allow(clippy::trivially_copy_pass_by_ref)] // signature dictated by serde
fn is_true(value: &bool) -> bool {
    *value
}

impl Entry {
    /// Creates an enabled entry with a fresh id.
    pub fn new(req: NewEntryRequest) -> Entry {
        Entry {
            id: EntryId::fresh(),
            key: req.key,
            name: req.name,
            enabled: true,
            icon: None,
            target: req.target,
        }
    }

    /// Deep-copies the entry, giving the copy and every descendant new ids.
    pub fn duplicate(&self) -> Entry {
        let mut copy = self.clone();
        copy.reassign_ids();
        copy
    }

    /// Whether the icon override names an SF Symbol rather than an emoji.
    pub fn icon_is_symbol(&self) -> bool {
        match &self.icon {
            Some(icon) => {
                !icon.is_empty()
                    && icon
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
            }
            None => false,
        }
    }

    fn reassign_ids(&mut self) {
        self.id = EntryId::fresh();
        if let Some(children) = self.target.children_mut() {
            for child in children {
                child.reassign_ids();
            }
        }
    }
}

/// Parameters of [`Entry::new`].
#[derive(Clone, Debug)]
pub struct NewEntryRequest {
    /// Trigger key, if already chosen.
    pub key: Option<Key>,
    /// Display name.
    pub name: String,
    /// What the entry does.
    pub target: Target,
}

/// Where an entry sits in the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryLocation {
    /// The containing subpalette; `None` for the root palette.
    pub parent: Option<EntryId>,
    /// Position among its siblings.
    pub index: usize,
}

/// Parameters of [`Palette::insert`].
#[derive(Clone, Debug)]
pub struct InsertRequest {
    /// The entry to add.
    pub entry: Entry,
    /// Destination subpalette; `None` for the root palette.
    pub parent: Option<EntryId>,
    /// Position among the new siblings; `None` appends.
    pub index: Option<usize>,
}

/// Parameters of [`Palette::move_entry`].
#[derive(Clone, Copy, Debug)]
pub struct MoveEntryRequest {
    /// The entry to move.
    pub id: EntryId,
    /// Destination subpalette; `None` for the root palette.
    pub new_parent: Option<EntryId>,
    /// Drop position among the destination's children *as they are before the
    /// move* (the convention drag-and-drop APIs use); `None` appends.
    pub index: Option<usize>,
}

/// Parameters of [`Palette::set_enabled`].
#[derive(Clone, Copy, Debug)]
pub struct SetEnabledRequest {
    /// The entry to change.
    pub id: EntryId,
    /// New enabled state.
    pub enabled: bool,
}

/// A key within one palette level. Used to ask who owns a key and to suggest
/// a free one.
#[derive(Clone, Copy, Debug)]
pub struct KeySlot {
    /// The palette level; `None` for the root palette.
    pub parent: Option<EntryId>,
    /// The key in question.
    pub key: Key,
}

/// Parameters of [`Palette::suggest_key`].
#[derive(Clone, Copy, Debug)]
pub struct SuggestKeyRequest<'a> {
    /// The palette level the new entry will live in.
    pub parent: Option<EntryId>,
    /// The new entry's display name; its letters are tried first.
    pub name: &'a str,
}

/// Why a structural edit was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteError {
    /// No entry has the given id.
    NotFound(EntryId),
    /// The destination is not a subpalette.
    NotASubpalette(EntryId),
    /// A subpalette cannot be moved into itself or one of its descendants.
    WouldCycle(EntryId),
}

impl fmt::Display for PaletteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PaletteError::NotFound(_) => write!(f, "the item no longer exists"),
            PaletteError::NotASubpalette(_) => write!(f, "the destination is not a subpalette"),
            PaletteError::WouldCycle(_) => {
                write!(f, "a subpalette cannot be moved inside itself")
            }
        }
    }
}

impl std::error::Error for PaletteError {}

/// A problem found by [`Palette::issues`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Issue {
    /// Two or more enabled entries in one palette share a key. Only the first
    /// one is reachable.
    KeyConflict {
        /// The palette level; `None` for the root palette.
        parent: Option<EntryId>,
        /// The contested key.
        key: Key,
        /// Every enabled entry bound to it, in display order.
        entries: Vec<EntryId>,
    },
    /// An enabled entry has no key and can never be triggered.
    MissingKey {
        /// The unreachable entry.
        entry: EntryId,
    },
    /// An entry is nested deeper than [`MAX_DEPTH`].
    TooDeep {
        /// The unreachable entry.
        entry: EntryId,
    },
}

/// The root palette.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Palette {
    /// Top-level entries, in display order.
    #[serde(default)]
    pub entries: Vec<Entry>,
}

impl Palette {
    /// The children of `parent` (`None` = the root palette).
    ///
    /// Returns `None` when `parent` does not exist or is not a subpalette.
    pub fn children(&self, parent: Option<EntryId>) -> Option<&[Entry]> {
        match parent {
            None => Some(&self.entries),
            Some(id) => self.find(id)?.target.children(),
        }
    }

    /// Finds an entry anywhere in the tree.
    pub fn find(&self, id: EntryId) -> Option<&Entry> {
        find_in(&self.entries, id)
    }

    /// Finds an entry anywhere in the tree, mutably.
    pub fn find_mut(&mut self, id: EntryId) -> Option<&mut Entry> {
        find_in_mut(&mut self.entries, id)
    }

    /// Where an entry sits.
    pub fn locate(&self, id: EntryId) -> Option<EntryLocation> {
        locate_in(LocateScope {
            entries: &self.entries,
            parent: None,
            id,
        })
    }

    /// The chain of subpalettes containing `id`, outermost first, excluding
    /// `id` itself. Empty for a root-level entry.
    pub fn ancestors(&self, id: EntryId) -> Option<Vec<EntryId>> {
        let mut chain = Vec::new();
        let mut cursor = self.locate(id)?.parent;
        while let Some(parent) = cursor {
            chain.push(parent);
            cursor = self.locate(parent)?.parent;
        }
        chain.reverse();
        Some(chain)
    }

    /// Every entry in the tree, depth-first in display order.
    pub fn all_entries(&self) -> Vec<&Entry> {
        let mut out = Vec::new();
        collect_all(&self.entries, &mut out);
        out
    }

    /// Adds an entry.
    pub fn insert(&mut self, req: InsertRequest) -> Result<(), PaletteError> {
        let siblings = self.children_mut_checked(req.parent)?;
        let index = req.index.unwrap_or(siblings.len()).min(siblings.len());
        siblings.insert(index, req.entry);
        Ok(())
    }

    /// Removes an entry (and, for a subpalette, everything inside it).
    pub fn remove(&mut self, id: EntryId) -> Option<Entry> {
        let location = self.locate(id)?;
        let siblings = self.children_mut_checked(location.parent).ok()?;
        Some(siblings.remove(location.index))
    }

    /// Reorders an entry within its palette or moves it to another one.
    ///
    /// The tree is left untouched when the move is refused.
    pub fn move_entry(&mut self, req: MoveEntryRequest) -> Result<(), PaletteError> {
        let source = self.locate(req.id).ok_or(PaletteError::NotFound(req.id))?;
        if let Some(destination) = req.new_parent {
            let target = self
                .find(destination)
                .ok_or(PaletteError::NotFound(destination))?;
            if !target.target.is_subpalette() {
                return Err(PaletteError::NotASubpalette(destination));
            }
            let inside_itself = destination == req.id
                || self
                    .ancestors(destination)
                    .is_some_and(|chain| chain.contains(&req.id));
            if inside_itself {
                return Err(PaletteError::WouldCycle(req.id));
            }
        }

        let entry = self.remove(req.id).ok_or(PaletteError::NotFound(req.id))?;
        let siblings = self.children_mut_checked(req.new_parent)?;
        let mut index = req.index.unwrap_or(siblings.len());
        if source.parent == req.new_parent && req.index.is_some() && index > source.index {
            index -= 1;
        }
        let index = index.min(siblings.len());
        siblings.insert(index, entry);
        Ok(())
    }

    /// Enables or disables an entry. Returns whether the entry exists.
    pub fn set_enabled(&mut self, req: SetEnabledRequest) -> bool {
        match self.find_mut(req.id) {
            Some(entry) => {
                entry.enabled = req.enabled;
                true
            }
            None => false,
        }
    }

    /// The first enabled entry bound to a key at one palette level — the one
    /// the key actually triggers.
    pub fn key_owner(&self, slot: KeySlot) -> Option<&Entry> {
        self.children(slot.parent)?
            .iter()
            .find(|entry| entry.enabled && entry.key == Some(slot.key))
    }

    /// Picks a free key for a new entry: the first unused letter or digit of
    /// its name, then any unused letter, then any unused digit.
    pub fn suggest_key(&self, req: SuggestKeyRequest<'_>) -> Option<Key> {
        let siblings = self.children(req.parent)?;
        let taken: BTreeSet<Key> = siblings.iter().filter_map(|entry| entry.key).collect();
        let from_name = req.name.chars().filter(char::is_ascii_alphanumeric);
        let fallback = ('a'..='z').chain('0'..='9');
        from_name
            .chain(fallback)
            .filter_map(Key::new)
            .find(|key| !taken.contains(key))
    }

    /// Validates the whole tree.
    pub fn issues(&self) -> Vec<Issue> {
        let mut issues = Vec::new();
        collect_issues(
            IssueScope {
                entries: &self.entries,
                parent: None,
                depth: 0,
            },
            &mut issues,
        );
        issues
    }

    /// Ids of every entry involved in a key conflict.
    pub fn conflicted_entries(&self) -> BTreeSet<EntryId> {
        self.issues()
            .into_iter()
            .filter_map(|issue| match issue {
                Issue::KeyConflict { entries, .. } => Some(entries),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn children_mut_checked(
        &mut self,
        parent: Option<EntryId>,
    ) -> Result<&mut Vec<Entry>, PaletteError> {
        match parent {
            None => Ok(&mut self.entries),
            Some(id) => self
                .find_mut(id)
                .ok_or(PaletteError::NotFound(id))?
                .target
                .children_mut()
                .ok_or(PaletteError::NotASubpalette(id)),
        }
    }
}

fn find_in(entries: &[Entry], id: EntryId) -> Option<&Entry> {
    for entry in entries {
        if entry.id == id {
            return Some(entry);
        }
        if let Some(found) = entry.target.children().and_then(|kids| find_in(kids, id)) {
            return Some(found);
        }
    }
    None
}

fn find_in_mut(entries: &mut [Entry], id: EntryId) -> Option<&mut Entry> {
    for entry in entries {
        if entry.id == id {
            return Some(entry);
        }
        if let Some(children) = entry.target.children_mut() {
            if let Some(found) = find_in_mut(children, id) {
                return Some(found);
            }
        }
    }
    None
}

struct LocateScope<'a> {
    entries: &'a [Entry],
    parent: Option<EntryId>,
    id: EntryId,
}

fn locate_in(scope: LocateScope<'_>) -> Option<EntryLocation> {
    for (index, entry) in scope.entries.iter().enumerate() {
        if entry.id == scope.id {
            return Some(EntryLocation {
                parent: scope.parent,
                index,
            });
        }
        if let Some(children) = entry.target.children() {
            let found = locate_in(LocateScope {
                entries: children,
                parent: Some(entry.id),
                id: scope.id,
            });
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

fn collect_all<'a>(entries: &'a [Entry], out: &mut Vec<&'a Entry>) {
    for entry in entries {
        out.push(entry);
        if let Some(children) = entry.target.children() {
            collect_all(children, out);
        }
    }
}

struct IssueScope<'a> {
    entries: &'a [Entry],
    parent: Option<EntryId>,
    depth: usize,
}

fn collect_issues(scope: IssueScope<'_>, issues: &mut Vec<Issue>) {
    let mut by_key: BTreeMap<Key, Vec<EntryId>> = BTreeMap::new();
    for entry in scope.entries {
        if scope.depth >= MAX_DEPTH {
            issues.push(Issue::TooDeep { entry: entry.id });
            continue;
        }
        if entry.enabled {
            match entry.key {
                Some(key) => by_key.entry(key).or_default().push(entry.id),
                None => issues.push(Issue::MissingKey { entry: entry.id }),
            }
        }
    }
    for (key, entries) in by_key {
        if entries.len() > 1 {
            issues.push(Issue::KeyConflict {
                parent: scope.parent,
                key,
                entries,
            });
        }
    }
    if scope.depth >= MAX_DEPTH {
        return;
    }
    for entry in scope.entries {
        if let Some(children) = entry.target.children() {
            collect_issues(
                IssueScope {
                    entries: children,
                    parent: Some(entry.id),
                    depth: scope.depth + 1,
                },
                issues,
            );
        }
    }
}

/// A palette level inside a [`PaletteIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(u32);

/// What a key does at one palette level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// Run the entry's action.
    Trigger(EntryId),
    /// Descend into a subpalette.
    Enter(NodeId),
    /// Open the quick-assign recorder for the frontmost app.
    QuickAssign,
}

/// A key looked up at one palette level.
#[derive(Clone, Copy, Debug)]
pub struct Lookup {
    /// The palette level.
    pub node: NodeId,
    /// The key pressed.
    pub key: Key,
}

/// Parameters of [`PaletteIndex::build`].
#[derive(Clone, Copy, Debug)]
pub struct BuildIndexRequest<'a> {
    /// The tree to compile.
    pub palette: &'a Palette,
    /// Root-level key reserved for the quick-assign recorder, if configured.
    /// A regular entry bound to the same key takes precedence.
    pub quick_assign_key: Option<Key>,
}

#[derive(Clone, Debug)]
struct IndexNode {
    entry: Option<EntryId>,
    parent: Option<NodeId>,
    bindings: Vec<(Key, Binding)>,
}

/// An immutable, flattened view of the enabled part of a [`Palette`].
///
/// This is the only palette representation the event tap ever sees. Lookups
/// are a short linear scan over one level's bindings and never allocate.
#[derive(Clone, Debug)]
pub struct PaletteIndex {
    nodes: Vec<IndexNode>,
}

impl Default for PaletteIndex {
    fn default() -> Self {
        PaletteIndex::build(BuildIndexRequest {
            palette: &Palette::default(),
            quick_assign_key: None,
        })
    }
}

impl PaletteIndex {
    /// The root palette level.
    pub const ROOT: NodeId = NodeId(0);

    /// Compiles a palette. Disabled entries (and everything beneath a
    /// disabled subpalette) are left out; when enabled siblings share a key,
    /// the first one wins.
    pub fn build(req: BuildIndexRequest<'_>) -> PaletteIndex {
        let mut index = PaletteIndex {
            nodes: vec![IndexNode {
                entry: None,
                parent: None,
                bindings: Vec::new(),
            }],
        };
        index.fill(FillScope {
            node: Self::ROOT,
            entries: &req.palette.entries,
            depth: 0,
        });
        if let Some(key) = req.quick_assign_key {
            let root = &mut index.nodes[0];
            if !root.bindings.iter().any(|(bound, _)| *bound == key) {
                root.bindings.push((key, Binding::QuickAssign));
            }
        }
        index
    }

    /// What a key does at a palette level.
    pub fn lookup(&self, lookup: Lookup) -> Option<Binding> {
        self.node(lookup.node)?
            .bindings
            .iter()
            .find(|(key, _)| *key == lookup.key)
            .map(|(_, binding)| *binding)
    }

    /// The enclosing palette level; `None` at the root.
    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.node(node)?.parent
    }

    /// The subpalette entry a level belongs to; `None` at the root.
    pub fn entry(&self, node: NodeId) -> Option<EntryId> {
        self.node(node)?.entry
    }

    /// Number of palette levels, including the root.
    pub fn level_count(&self) -> usize {
        self.nodes.len()
    }

    fn node(&self, node: NodeId) -> Option<&IndexNode> {
        self.nodes.get(node.0 as usize)
    }

    fn fill(&mut self, scope: FillScope<'_>) {
        for entry in scope.entries {
            let Some(key) = entry.key.filter(|_| entry.enabled) else {
                continue;
            };
            let slot = scope.node.0 as usize;
            if self.nodes[slot]
                .bindings
                .iter()
                .any(|(bound, _)| *bound == key)
            {
                continue;
            }
            let binding = match entry.target.children() {
                Some(children) if scope.depth + 1 < MAX_DEPTH => {
                    let child = NodeId(self.nodes.len() as u32);
                    self.nodes.push(IndexNode {
                        entry: Some(entry.id),
                        parent: Some(scope.node),
                        bindings: Vec::new(),
                    });
                    self.fill(FillScope {
                        node: child,
                        entries: children,
                        depth: scope.depth + 1,
                    });
                    Binding::Enter(child)
                }
                Some(_) => continue,
                None => Binding::Trigger(entry.id),
            };
            self.nodes[slot].bindings.push((key, binding));
        }
    }
}

struct FillScope<'a> {
    node: NodeId,
    entries: &'a [Entry],
    depth: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: char) -> Key {
        Key::new(c).unwrap()
    }

    fn app(req: (char, &str)) -> Entry {
        Entry::new(NewEntryRequest {
            key: Some(key(req.0)),
            name: req.1.to_owned(),
            target: Target::App(AppTarget {
                app: AppRef {
                    bundle_id: Some(format!("com.example.{}", req.1)),
                    location: BookmarkedPath::from_path(format!("/Applications/{}.app", req.1)),
                },
                repress: None,
            }),
        })
    }

    fn sub(req: (char, &str, Vec<Entry>)) -> Entry {
        Entry::new(NewEntryRequest {
            key: Some(key(req.0)),
            name: req.1.to_owned(),
            target: Target::Subpalette(SubpaletteTarget { entries: req.2 }),
        })
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.name.as_str()).collect()
    }

    /// root: Safari(s), Messaging(m){ Slack(s), Messages(m), Deep(d){ Zed(z) } }, Finder(f)
    fn sample() -> Palette {
        Palette {
            entries: vec![
                app(('s', "Safari")),
                sub((
                    'm',
                    "Messaging",
                    vec![
                        app(('s', "Slack")),
                        app(('m', "Messages")),
                        sub(('d', "Deep", vec![app(('z', "Zed"))])),
                    ],
                )),
                app(('f', "Finder")),
            ],
        }
    }

    fn id_of(req: (&Palette, &str)) -> EntryId {
        req.0
            .all_entries()
            .into_iter()
            .find(|entry| entry.name == req.1)
            .unwrap_or_else(|| panic!("no entry named {}", req.1))
            .id
    }

    #[test]
    fn fresh_ids_are_unique() {
        let a = EntryId::fresh();
        let b = EntryId::fresh();
        assert_ne!(a, b);
        assert_eq!(EntryId::from_u64(a.as_u64()), a);
    }

    #[test]
    fn find_and_locate_reach_every_depth() {
        let palette = sample();
        let zed = id_of((&palette, "Zed"));
        let deep = id_of((&palette, "Deep"));
        let messaging = id_of((&palette, "Messaging"));
        assert_eq!(palette.find(zed).unwrap().name, "Zed");
        assert_eq!(
            palette.locate(zed),
            Some(EntryLocation {
                parent: Some(deep),
                index: 0
            })
        );
        assert_eq!(palette.ancestors(zed), Some(vec![messaging, deep]));
        assert_eq!(palette.ancestors(messaging), Some(vec![]));
        assert_eq!(palette.locate(EntryId::fresh()), None);
        assert_eq!(palette.ancestors(EntryId::fresh()), None);
        assert_eq!(palette.all_entries().len(), 7);
    }

    #[test]
    fn children_of_a_leaf_is_none() {
        let palette = sample();
        let safari = id_of((&palette, "Safari"));
        assert!(palette.children(Some(safari)).is_none());
        assert_eq!(palette.children(None).unwrap().len(), 3);
    }

    #[test]
    fn insert_appends_or_places_at_index() {
        let mut palette = sample();
        let messaging = id_of((&palette, "Messaging"));
        palette
            .insert(InsertRequest {
                entry: app(('w', "WhatsApp")),
                parent: Some(messaging),
                index: Some(0),
            })
            .unwrap();
        palette
            .insert(InsertRequest {
                entry: app(('t', "Terminal")),
                parent: None,
                index: None,
            })
            .unwrap();
        palette
            .insert(InsertRequest {
                entry: app(('x', "Xcode")),
                parent: None,
                index: Some(999),
            })
            .unwrap();
        assert_eq!(
            names(palette.children(Some(messaging)).unwrap()),
            ["WhatsApp", "Slack", "Messages", "Deep"]
        );
        assert_eq!(
            names(&palette.entries),
            ["Safari", "Messaging", "Finder", "Terminal", "Xcode"]
        );
    }

    #[test]
    fn insert_into_leaf_or_missing_parent_fails() {
        let mut palette = sample();
        let safari = id_of((&palette, "Safari"));
        let missing = EntryId::fresh();
        let before = palette.clone();
        assert_eq!(
            palette.insert(InsertRequest {
                entry: app(('q', "Q")),
                parent: Some(safari),
                index: None,
            }),
            Err(PaletteError::NotASubpalette(safari))
        );
        assert_eq!(
            palette.insert(InsertRequest {
                entry: app(('q', "Q")),
                parent: Some(missing),
                index: None,
            }),
            Err(PaletteError::NotFound(missing))
        );
        assert_eq!(palette, before);
    }

    #[test]
    fn remove_takes_the_subtree() {
        let mut palette = sample();
        let messaging = id_of((&palette, "Messaging"));
        let removed = palette.remove(messaging).unwrap();
        assert_eq!(removed.target.children().unwrap().len(), 3);
        assert_eq!(names(&palette.entries), ["Safari", "Finder"]);
        assert!(palette.remove(messaging).is_none());
    }

    #[test]
    fn reorder_within_palette_uses_drop_index_semantics() {
        let mut palette = sample();
        let safari = id_of((&palette, "Safari"));
        // Dropping the first row "below the last row" means index 3 pre-move.
        palette
            .move_entry(MoveEntryRequest {
                id: safari,
                new_parent: None,
                index: Some(3),
            })
            .unwrap();
        assert_eq!(names(&palette.entries), ["Messaging", "Finder", "Safari"]);
        // Moving upwards needs no adjustment.
        palette
            .move_entry(MoveEntryRequest {
                id: safari,
                new_parent: None,
                index: Some(0),
            })
            .unwrap();
        assert_eq!(names(&palette.entries), ["Safari", "Messaging", "Finder"]);
        // Dropping an item onto its own position is a no-op.
        palette
            .move_entry(MoveEntryRequest {
                id: safari,
                new_parent: None,
                index: Some(1),
            })
            .unwrap();
        assert_eq!(names(&palette.entries), ["Safari", "Messaging", "Finder"]);
    }

    #[test]
    fn move_into_and_out_of_subpalettes() {
        let mut palette = sample();
        let finder = id_of((&palette, "Finder"));
        let messaging = id_of((&palette, "Messaging"));
        let zed = id_of((&palette, "Zed"));
        palette
            .move_entry(MoveEntryRequest {
                id: finder,
                new_parent: Some(messaging),
                index: Some(1),
            })
            .unwrap();
        assert_eq!(
            names(palette.children(Some(messaging)).unwrap()),
            ["Slack", "Finder", "Messages", "Deep"]
        );
        palette
            .move_entry(MoveEntryRequest {
                id: zed,
                new_parent: None,
                index: None,
            })
            .unwrap();
        assert_eq!(names(&palette.entries), ["Safari", "Messaging", "Zed"]);
        assert_eq!(palette.ancestors(zed), Some(vec![]));
    }

    #[test]
    fn move_whole_subpalette() {
        let mut palette = sample();
        let deep = id_of((&palette, "Deep"));
        palette
            .move_entry(MoveEntryRequest {
                id: deep,
                new_parent: None,
                index: Some(0),
            })
            .unwrap();
        assert_eq!(
            names(&palette.entries),
            ["Deep", "Safari", "Messaging", "Finder"]
        );
        assert_eq!(names(palette.children(Some(deep)).unwrap()), ["Zed"]);
    }

    #[test]
    fn move_refuses_cycles_and_bad_destinations() {
        let mut palette = sample();
        let messaging = id_of((&palette, "Messaging"));
        let deep = id_of((&palette, "Deep"));
        let safari = id_of((&palette, "Safari"));
        let missing = EntryId::fresh();
        let before = palette.clone();

        let into_self = MoveEntryRequest {
            id: messaging,
            new_parent: Some(messaging),
            index: None,
        };
        assert_eq!(
            palette.move_entry(into_self),
            Err(PaletteError::WouldCycle(messaging))
        );
        let into_descendant = MoveEntryRequest {
            id: messaging,
            new_parent: Some(deep),
            index: None,
        };
        assert_eq!(
            palette.move_entry(into_descendant),
            Err(PaletteError::WouldCycle(messaging))
        );
        let into_leaf = MoveEntryRequest {
            id: deep,
            new_parent: Some(safari),
            index: None,
        };
        assert_eq!(
            palette.move_entry(into_leaf),
            Err(PaletteError::NotASubpalette(safari))
        );
        let from_nowhere = MoveEntryRequest {
            id: missing,
            new_parent: None,
            index: None,
        };
        assert_eq!(
            palette.move_entry(from_nowhere),
            Err(PaletteError::NotFound(missing))
        );
        let to_nowhere = MoveEntryRequest {
            id: safari,
            new_parent: Some(missing),
            index: None,
        };
        assert_eq!(
            palette.move_entry(to_nowhere),
            Err(PaletteError::NotFound(missing))
        );
        assert_eq!(palette, before, "refused moves must not alter the tree");
    }

    #[test]
    fn set_enabled_toggles() {
        let mut palette = sample();
        let slack = id_of((&palette, "Slack"));
        assert!(palette.set_enabled(SetEnabledRequest {
            id: slack,
            enabled: false
        }));
        assert!(!palette.find(slack).unwrap().enabled);
        assert!(!palette.set_enabled(SetEnabledRequest {
            id: EntryId::fresh(),
            enabled: false
        }));
    }

    #[test]
    fn conflicts_are_per_palette_and_ignore_disabled() {
        let mut palette = sample();
        // "s" exists at the root and inside Messaging: different palettes, no conflict.
        assert!(palette.issues().is_empty());

        let messaging = id_of((&palette, "Messaging"));
        let slack = id_of((&palette, "Slack"));
        let signal = app(('s', "Signal"));
        let signal_id = signal.id;
        palette
            .insert(InsertRequest {
                entry: signal,
                parent: Some(messaging),
                index: None,
            })
            .unwrap();
        assert_eq!(
            palette.issues(),
            vec![Issue::KeyConflict {
                parent: Some(messaging),
                key: key('s'),
                entries: vec![slack, signal_id],
            }]
        );
        assert_eq!(
            palette.conflicted_entries(),
            BTreeSet::from([slack, signal_id])
        );
        // The first enabled entry owns the key…
        let slot = KeySlot {
            parent: Some(messaging),
            key: key('s'),
        };
        assert_eq!(palette.key_owner(slot).unwrap().id, slack);

        // …and disabling it resolves the conflict in favour of the other.
        palette.set_enabled(SetEnabledRequest {
            id: slack,
            enabled: false,
        });
        assert!(palette.issues().is_empty());
        assert_eq!(palette.key_owner(slot).unwrap().id, signal_id);
    }

    #[test]
    fn missing_key_is_reported_only_when_enabled() {
        let mut palette = sample();
        let finder = id_of((&palette, "Finder"));
        palette.find_mut(finder).unwrap().key = None;
        assert_eq!(palette.issues(), vec![Issue::MissingKey { entry: finder }]);
        palette.set_enabled(SetEnabledRequest {
            id: finder,
            enabled: false,
        });
        assert!(palette.issues().is_empty());
    }

    #[test]
    fn suggest_key_prefers_name_letters() {
        let palette = sample();
        let messaging = id_of((&palette, "Messaging"));
        // Root has s, m, f taken.
        let suggest = |name| palette.suggest_key(SuggestKeyRequest { parent: None, name });
        assert_eq!(suggest("Terminal"), Some(key('t')));
        assert_eq!(suggest("Mail"), Some(key('a')));
        assert_eq!(suggest("FMS"), Some(key('a')));
        assert_eq!(suggest("日本語"), Some(key('a')));
        assert_eq!(suggest("1Password"), Some(key('1')));
        let inside = palette.suggest_key(SuggestKeyRequest {
            parent: Some(messaging),
            name: "Signal",
        });
        assert_eq!(inside, Some(key('i')));
        let nowhere = palette.suggest_key(SuggestKeyRequest {
            parent: Some(EntryId::fresh()),
            name: "X",
        });
        assert_eq!(nowhere, None);
    }

    #[test]
    fn suggest_key_gives_up_when_everything_is_taken() {
        let entries = ('a'..='z')
            .chain('0'..='9')
            .map(|c| app((c, "App")))
            .collect();
        let palette = Palette { entries };
        let suggestion = palette.suggest_key(SuggestKeyRequest {
            parent: None,
            name: "Anything",
        });
        assert_eq!(suggestion, None);
    }

    #[test]
    fn duplicate_assigns_new_ids_recursively() {
        let palette = sample();
        let messaging = palette.find(id_of((&palette, "Messaging"))).unwrap();
        let copy = messaging.duplicate();
        assert_ne!(copy.id, messaging.id);
        let original_ids: BTreeSet<_> = messaging
            .target
            .children()
            .unwrap()
            .iter()
            .map(|entry| entry.id)
            .collect();
        for child in copy.target.children().unwrap() {
            assert!(!original_ids.contains(&child.id));
        }
        assert_eq!(
            names(copy.target.children().unwrap()),
            ["Slack", "Messages", "Deep"]
        );
    }

    #[test]
    fn icon_classification() {
        let mut entry = app(('a', "A"));
        assert!(!entry.icon_is_symbol());
        entry.icon = Some("folder.fill".to_owned());
        assert!(entry.icon_is_symbol());
        entry.icon = Some("💬".to_owned());
        assert!(!entry.icon_is_symbol());
        entry.icon = Some(String::new());
        assert!(!entry.icon_is_symbol());
    }

    #[test]
    fn display_name_strips_app_suffix() {
        assert_eq!(
            BookmarkedPath::from_path("/Applications/Safari.app").display_name(),
            "Safari"
        );
        assert_eq!(
            BookmarkedPath::from_path("/Applications/Safari.app/").display_name(),
            "Safari"
        );
        assert_eq!(
            BookmarkedPath::from_path("/Users/me/Projects/api").display_name(),
            "api"
        );
        assert_eq!(BookmarkedPath::from_path("/").display_name(), "/");
    }

    #[test]
    fn target_summaries() {
        let palette = sample();
        let messaging = palette.find(id_of((&palette, "Messaging"))).unwrap();
        assert_eq!(messaging.target.summary(), "3 items");
        assert_eq!(messaging.target.kind_label(), "Subpalette");
        let shell = Target::Shell(ShellTarget {
            source: ScriptSource::Inline("\n  echo hi\nexit 1".to_owned()),
            ..ShellTarget::default()
        });
        assert_eq!(shell.summary(), "echo hi");
        let url = Target::Url(UrlTarget {
            url: "https://example.com".to_owned(),
        });
        assert_eq!(url.summary(), "https://example.com");
        let bundle_only = Target::App(AppTarget {
            app: AppRef {
                bundle_id: Some("com.apple.Safari".to_owned()),
                location: BookmarkedPath::default(),
            },
            repress: None,
        });
        assert_eq!(bundle_only.summary(), "com.apple.Safari");
    }

    #[test]
    fn index_mirrors_enabled_tree() {
        let palette = sample();
        let index = PaletteIndex::build(BuildIndexRequest {
            palette: &palette,
            quick_assign_key: None,
        });
        assert_eq!(index.level_count(), 3);
        let at = |node, c| index.lookup(Lookup { node, key: key(c) });

        assert_eq!(
            at(PaletteIndex::ROOT, 's'),
            Some(Binding::Trigger(id_of((&palette, "Safari"))))
        );
        let Some(Binding::Enter(messaging)) = at(PaletteIndex::ROOT, 'm') else {
            panic!("m must enter Messaging");
        };
        assert_eq!(index.entry(messaging), Some(id_of((&palette, "Messaging"))));
        assert_eq!(index.parent(messaging), Some(PaletteIndex::ROOT));
        assert_eq!(index.parent(PaletteIndex::ROOT), None);
        assert_eq!(index.entry(PaletteIndex::ROOT), None);
        assert_eq!(
            at(messaging, 's'),
            Some(Binding::Trigger(id_of((&palette, "Slack"))))
        );
        let Some(Binding::Enter(deep)) = at(messaging, 'd') else {
            panic!("d must enter Deep");
        };
        assert_eq!(index.parent(deep), Some(messaging));
        assert_eq!(
            at(deep, 'z'),
            Some(Binding::Trigger(id_of((&palette, "Zed"))))
        );
        assert_eq!(at(PaletteIndex::ROOT, 'x'), None);
        assert_eq!(at(deep, 's'), None);
    }

    #[test]
    fn index_skips_disabled_and_keyless_entries() {
        let mut palette = sample();
        let messaging = id_of((&palette, "Messaging"));
        let safari = id_of((&palette, "Safari"));
        let finder = id_of((&palette, "Finder"));
        palette.set_enabled(SetEnabledRequest {
            id: messaging,
            enabled: false,
        });
        palette.set_enabled(SetEnabledRequest {
            id: safari,
            enabled: false,
        });
        palette.find_mut(finder).unwrap().key = None;
        let index = PaletteIndex::build(BuildIndexRequest {
            palette: &palette,
            quick_assign_key: None,
        });
        assert_eq!(
            index.level_count(),
            1,
            "a disabled subpalette hides its subtree"
        );
        for c in ['s', 'm', 'f'] {
            let lookup = Lookup {
                node: PaletteIndex::ROOT,
                key: key(c),
            };
            assert_eq!(index.lookup(lookup), None);
        }
    }

    #[test]
    fn index_first_enabled_entry_wins_a_conflict() {
        let mut palette = sample();
        let duplicate = app(('s', "Spotify"));
        let duplicate_id = duplicate.id;
        palette.entries.push(duplicate);
        let safari = id_of((&palette, "Safari"));
        let root_s = Lookup {
            node: PaletteIndex::ROOT,
            key: key('s'),
        };
        let build = |palette: &Palette| {
            PaletteIndex::build(BuildIndexRequest {
                palette,
                quick_assign_key: None,
            })
        };
        assert_eq!(
            build(&palette).lookup(root_s),
            Some(Binding::Trigger(safari))
        );
        palette.set_enabled(SetEnabledRequest {
            id: safari,
            enabled: false,
        });
        assert_eq!(
            build(&palette).lookup(root_s),
            Some(Binding::Trigger(duplicate_id))
        );
    }

    #[test]
    fn index_quick_assign_key_yields_to_entries() {
        let palette = sample();
        let build = |c| {
            PaletteIndex::build(BuildIndexRequest {
                palette: &palette,
                quick_assign_key: Some(key(c)),
            })
        };
        let root = |c| Lookup {
            node: PaletteIndex::ROOT,
            key: key(c),
        };
        assert_eq!(build('=').lookup(root('=')), Some(Binding::QuickAssign));
        assert_eq!(
            build('s').lookup(root('s')),
            Some(Binding::Trigger(id_of((&palette, "Safari"))))
        );
    }

    #[test]
    fn index_stops_at_max_depth() {
        let mut nested = app(('a', "Leaf"));
        for _ in 0..(MAX_DEPTH + 4) {
            nested = sub(('a', "Level", vec![nested]));
        }
        let palette = Palette {
            entries: vec![nested],
        };
        let index = PaletteIndex::build(BuildIndexRequest {
            palette: &palette,
            quick_assign_key: None,
        });
        assert_eq!(index.level_count(), MAX_DEPTH);
        assert!(palette
            .issues()
            .iter()
            .any(|issue| matches!(issue, Issue::TooDeep { .. })));
    }

    #[test]
    fn empty_index_has_only_a_root() {
        let index = PaletteIndex::default();
        assert_eq!(index.level_count(), 1);
        let lookup = Lookup {
            node: PaletteIndex::ROOT,
            key: key('a'),
        };
        assert_eq!(index.lookup(lookup), None);
    }
}
