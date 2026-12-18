//! The editor window: a "Shortcuts" tab (the list of every shortcut plus an
//! inspector for the selected one) and a "Settings" tab, under a banner that
//! appears whenever RightMand cannot do its job.
//!
//! One Objective-C object, [`EditorController`], is the target, delegate and
//! data source of every control. It holds no state: each callback forwards
//! to the [`Editor`] owned by [`App`], which reads and edits the single
//! `Config`. The outline view therefore never has a model of its own to get
//! out of sync — rows are identified by [`EntryId`] and looked up on demand.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, AnyThread, MainThreadOnly, Message};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSBackingStoreType, NSBorderType, NSBox, NSBoxType,
    NSButton, NSColor, NSControl, NSControlSize, NSControlStateValueOff, NSControlStateValueOn,
    NSControlTextEditingDelegate, NSDragOperation, NSDraggingInfo, NSEvent, NSFont,
    NSFontWeightRegular, NSFontWeightSemibold, NSImageScaling, NSImageSymbolConfiguration,
    NSImageView, NSLayoutAttribute, NSLayoutConstraint, NSLayoutConstraintOrientation,
    NSLayoutPriorityDefaultLow, NSLineBreakMode, NSMenu, NSMenuDelegate, NSMenuItem,
    NSModalResponseOK, NSOpenPanel, NSOutlineView, NSOutlineViewDataSource, NSOutlineViewDelegate,
    NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardWriting, NSPopUpButton, NSResponder,
    NSScrollView, NSStackView, NSStackViewDistribution, NSSwitch, NSTabView, NSTabViewItem,
    NSTableCellView, NSTableColumn, NSTableColumnResizingOptions, NSTableView,
    NSTableViewColumnAutoresizingStyle, NSTableViewStyle, NSTextAlignment, NSTextDelegate,
    NSTextField, NSTextFieldDelegate, NSTextView, NSTextViewDelegate, NSTitlePosition,
    NSUserInterfaceLayoutOrientation, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSIndexSet, NSInteger, NSNotification, NSNumber, NSPoint, NSRange, NSRect, NSSize,
    NSString, NSTimer, NSURL,
};
use rightmand_core::key::Key;
use rightmand_core::palette::{
    AppRef, AppTarget, AppleScriptTarget, Entry, EntryId, FileTarget, InsertRequest,
    MoveEntryRequest, RepressAction, ScriptSource, SetEnabledRequest, ShellMode, ShellTarget,
    Target,
};

use super::editor_model::{
    can_move, entry_for_path, problem, row_detail, slot_for_drop, slot_for_new_entry,
    with_suggested_key, BlankKind, CanMoveRequest, DropSlotRequest, KeyEdit, NewEntrySlotRequest,
    ProblemRequest, SuggestedKeyRequest,
};
use super::general::{self, GeneralPane, TAG_QUICK_KEY, TAG_SHELL};
use super::icons::{self, IconSpec};
use super::{
    button, caption, fix_size, keycap_badge, label, mtm, ns, pin, popup, stack, text_field,
    uniform_insets, ButtonRequest, FixSizeRequest, KeycapBadgeRequest, LabelRequest, PinRequest,
    PopupRequest, StackRequest, TextFieldRequest,
};
use crate::app::{App, Status};
use crate::macos::permissions::{self, SettingsPane};
use crate::macos::{apps, bookmark};

/// Pasteboard type carrying the [`EntryId`] of a row being dragged.
const ENTRY_DRAG_TYPE: &str = "dev.rightmand.entry";
const COLUMN_NAME: &str = "name";
const COLUMN_KEY: &str = "key";
const COLUMN_ACTION: &str = "action";
const COLUMN_ENABLED: &str = "enabled";

const TAG_NAME: isize = 1;
const TAG_KEY: isize = 2;
const TAG_ICON: isize = 3;
const TAG_WORKDIR: isize = 4;
const TAG_URL: isize = 5;
/// Menu-item tags `TAG_BLANK_BASE + n` create `BlankKind::ALL[n]`.
const TAG_BLANK_BASE: isize = 100;

/// Title that marks the list's right-click menu for `menuNeedsUpdate:`.
/// (Menu titles of contextual menus are never shown.)
const ROW_MENU_TITLE: &str = "RightMandRowMenu";
/// Virtual key codes of Delete and Forward Delete.
const KEYCODE_DELETE: u16 = 51;
const KEYCODE_FORWARD_DELETE: u16 = 117;

const INSPECTOR_WIDTH: f64 = 300.0;
const MARGIN: f64 = 14.0;
/// Height of one row of the list.
const ROW_HEIGHT: f64 = 34.0;
/// How often the banner and the Settings tab re-read permissions while the
/// window is open.
const STATUS_REFRESH_SECONDS: f64 = 1.5;

/// The window's tabs, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorTab {
    /// The list of shortcuts.
    Shortcuts,
    /// Preferences and permissions.
    Settings,
}

impl EditorTab {
    fn index(self) -> isize {
        match self {
            EditorTab::Shortcuts => 0,
            EditorTab::Settings => 1,
        }
    }
}

fn editor() -> &'static Editor {
    App::shared().editor()
}

/// The entry a row object stands for.
fn entry_id(item: &AnyObject) -> Option<EntryId> {
    item.downcast_ref::<NSNumber>()
        .map(|number| EntryId::from_u64(number.as_u64()))
}

define_class!(
    // SAFETY:
    // - `NSObject` has no subclassing requirements.
    // - `EditorController` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RightMandEditorController"]
    struct EditorController;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for EditorController {}

    // SAFETY: the method signatures match the protocol's.
    unsafe impl NSOutlineViewDataSource for EditorController {
        #[unsafe(method(outlineView:numberOfChildrenOfItem:))]
        fn number_of_children(&self, _outline: &NSOutlineView, item: Option<&AnyObject>) -> NSInteger {
            let parent = item.and_then(entry_id);
            let count = App::shared()
                .read(|config| config.palette.children(parent).map_or(0, <[Entry]>::len));
            NSInteger::try_from(count).unwrap_or(0)
        }

        #[unsafe(method_id(outlineView:child:ofItem:))]
        fn child(
            &self,
            _outline: &NSOutlineView,
            index: NSInteger,
            item: Option<&AnyObject>,
        ) -> Retained<AnyObject> {
            let parent = item.and_then(entry_id);
            let id = App::shared().read(|config| {
                let children = config.palette.children(parent)?;
                children.get(usize::try_from(index).ok()?).map(|entry| entry.id)
            });
            // AppKit only asks for indexes below the count it was just
            // given; the fallback is an id that matches no entry.
            editor().item(id.unwrap_or_else(EntryId::fresh))
        }

        #[unsafe(method(outlineView:isItemExpandable:))]
        fn is_expandable(&self, _outline: &NSOutlineView, item: &AnyObject) -> bool {
            entry_id(item).is_some_and(|id| {
                App::shared().read(|config| {
                    config
                        .palette
                        .find(id)
                        .is_some_and(|entry| entry.target.is_subpalette())
                })
            })
        }

        #[unsafe(method_id(outlineView:pasteboardWriterForItem:))]
        fn pasteboard_writer(
            &self,
            _outline: &NSOutlineView,
            item: &AnyObject,
        ) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            entry_id(item).map(|id| {
                let writer = NSPasteboardItem::new();
                writer.setString_forType(&ns(&id.as_u64().to_string()), &ns(ENTRY_DRAG_TYPE));
                ProtocolObject::from_retained(writer)
            })
        }

        #[unsafe(method(outlineView:validateDrop:proposedItem:proposedChildIndex:))]
        fn validate_drop(
            &self,
            _outline: &NSOutlineView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            item: Option<&AnyObject>,
            index: NSInteger,
        ) -> NSDragOperation {
            editor().validate_drop(DropProposal {
                payload: DragPayload::read(info),
                item: item.and_then(entry_id),
                child_index: index,
            })
        }

        #[unsafe(method(outlineView:acceptDrop:item:childIndex:))]
        fn accept_drop(
            &self,
            _outline: &NSOutlineView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            item: Option<&AnyObject>,
            index: NSInteger,
        ) -> bool {
            editor().accept_drop(DropProposal {
                payload: DragPayload::read(info),
                item: item.and_then(entry_id),
                child_index: index,
            })
        }
    }

    // SAFETY: the method signatures match the protocol's.
    unsafe impl NSOutlineViewDelegate for EditorController {
        #[unsafe(method_id(outlineView:viewForTableColumn:item:))]
        fn view_for_column(
            &self,
            _outline: &NSOutlineView,
            column: Option<&NSTableColumn>,
            item: &AnyObject,
        ) -> Option<Retained<NSView>> {
            let target: &AnyObject = self;
            match (column, entry_id(item)) {
                (Some(column), Some(id)) => editor().cell(CellRequest {
                    column: column.identifier().to_string(),
                    id,
                    target,
                }),
                _ => None,
            }
        }

        #[unsafe(method(outlineViewSelectionDidChange:))]
        fn selection_did_change(&self, _notification: &NSNotification) {
            editor().sync_form();
        }
    }

    // SAFETY: the method signatures match the protocol's.
    unsafe impl NSControlTextEditingDelegate for EditorController {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, notification: &NSNotification) {
            if let Some(field) = notification_field(notification) {
                editor().text_changed(&field);
            }
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn control_text_did_end_editing(&self, notification: &NSNotification) {
            if let Some(field) = notification_field(notification) {
                editor().text_committed(&field);
            }
        }
    }

    // SAFETY: `NSTextFieldDelegate` adds no required methods.
    unsafe impl NSTextFieldDelegate for EditorController {}

    // SAFETY: the method signature matches the protocol's.
    unsafe impl NSTextDelegate for EditorController {
        #[unsafe(method(textDidEndEditing:))]
        fn text_did_end_editing(&self, _notification: &NSNotification) {
            editor().script_committed();
        }
    }

    // SAFETY: `NSTextViewDelegate` adds no required methods.
    unsafe impl NSTextViewDelegate for EditorController {}

    // SAFETY: the method signature matches the protocol's.
    unsafe impl NSWindowDelegate for EditorController {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            editor().window_will_close();
        }
    }

    // SAFETY: the method signature matches the protocol's.
    unsafe impl NSMenuDelegate for EditorController {
        /// Fills the "Application" submenu just before it opens, so the
        /// running-apps section is always current, and points the list's
        /// right-click menu at the row under the pointer.
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            if menu.title().to_string() == ROW_MENU_TITLE {
                editor().prepare_row_menu();
            } else {
                let target: &AnyObject = self;
                fill_application_menu(ApplicationMenuRequest { menu, target });
            }
        }
    }

    // SAFETY: every method below has the `(id sender)` action signature.
    impl EditorController {
        #[unsafe(method(addBlank:))]
        fn add_blank(&self, sender: Option<&AnyObject>) {
            let tag = sender
                .and_then(|sender| sender.downcast_ref::<NSMenuItem>())
                .map(NSMenuItem::tag);
            let kind = tag
                .and_then(|tag| usize::try_from(tag - TAG_BLANK_BASE).ok())
                .and_then(|index| BlankKind::ALL.get(index));
            if let Some(kind) = kind {
                editor().add(kind.entry());
            }
        }

        #[unsafe(method(addApplication:))]
        fn add_application(&self, sender: Option<&AnyObject>) {
            let path = sender
                .and_then(|sender| sender.downcast_ref::<NSMenuItem>())
                .and_then(NSMenuItem::representedObject)
                .and_then(|object| object.downcast::<NSString>().ok())
                .map(|path| PathBuf::from(path.to_string()));
            if let Some(path) = path {
                editor().add(entry_for_path(&path));
            }
        }

        #[unsafe(method(chooseApplication:))]
        fn choose_application(&self, _sender: Option<&AnyObject>) {
            if let Some(path) = choose(Choice::Application) {
                editor().add(entry_for_path(&path));
            }
        }

        #[unsafe(method(chooseFile:))]
        fn choose_file(&self, _sender: Option<&AnyObject>) {
            if let Some(path) = choose(Choice::Anything) {
                editor().add(entry_for_path(&path));
            }
        }

        #[unsafe(method(removeEntry:))]
        fn remove_entry(&self, _sender: Option<&AnyObject>) {
            editor().remove_selected();
        }

        #[unsafe(method(duplicateEntry:))]
        fn duplicate_entry(&self, _sender: Option<&AnyObject>) {
            editor().duplicate_selected();
        }

        #[unsafe(method(toggleEnabled:))]
        fn toggle_enabled(&self, sender: Option<&AnyObject>) {
            if let Some(switch) = sender.and_then(|sender| sender.downcast_ref::<NSSwitch>()) {
                editor().toggle_enabled(switch);
            }
        }

        #[unsafe(method(chooseTargetPath:))]
        fn choose_target_path(&self, _sender: Option<&AnyObject>) {
            editor().choose_target_path();
        }

        #[unsafe(method(chooseOpenWith:))]
        fn choose_open_with(&self, _sender: Option<&AnyObject>) {
            editor().choose_open_with();
        }

        #[unsafe(method(clearOpenWith:))]
        fn clear_open_with(&self, _sender: Option<&AnyObject>) {
            editor().set_open_with(None);
        }

        #[unsafe(method(chooseScriptFile:))]
        fn choose_script_file(&self, _sender: Option<&AnyObject>) {
            editor().choose_script_file();
        }

        #[unsafe(method(useInlineScript:))]
        fn use_inline_script(&self, _sender: Option<&AnyObject>) {
            editor().use_inline_script();
        }

        #[unsafe(method(repressChanged:))]
        fn repress_changed(&self, _sender: Option<&AnyObject>) {
            editor().repress_changed();
        }

        #[unsafe(method(shellModeChanged:))]
        fn shell_mode_changed(&self, _sender: Option<&AnyObject>) {
            editor().shell_mode_changed();
        }

        #[unsafe(method(generalRepressChanged:))]
        fn general_repress_changed(&self, _sender: Option<&AnyObject>) {
            editor().with_general(GeneralPane::repress_changed);
        }

        #[unsafe(method(generalDelayChanged:))]
        fn general_delay_changed(&self, _sender: Option<&AnyObject>) {
            editor().with_general(GeneralPane::delay_changed);
        }

        #[unsafe(method(generalPositionChanged:))]
        fn general_position_changed(&self, _sender: Option<&AnyObject>) {
            editor().with_general(GeneralPane::position_changed);
        }

        #[unsafe(method(generalShowIconsToggled:))]
        fn general_show_icons_toggled(&self, _sender: Option<&AnyObject>) {
            editor().with_general(GeneralPane::show_icons_toggled);
        }

        #[unsafe(method(generalCompactToggled:))]
        fn general_compact_toggled(&self, _sender: Option<&AnyObject>) {
            editor().with_general(GeneralPane::compact_toggled);
        }

        #[unsafe(method(generalLoginToggled:))]
        fn general_login_toggled(&self, _sender: Option<&AnyObject>) {
            editor().with_general(GeneralPane::login_toggled);
        }

        #[unsafe(method(openAccessibilitySettings:))]
        fn open_accessibility_settings(&self, _sender: Option<&AnyObject>) {
            permissions::prompt_for_accessibility();
            permissions::open_settings(SettingsPane::Accessibility);
        }

        #[unsafe(method(openInputMonitoringSettings:))]
        fn open_input_monitoring_settings(&self, _sender: Option<&AnyObject>) {
            permissions::open_settings(SettingsPane::InputMonitoring);
        }

        #[unsafe(method(exportConfig:))]
        fn export_config(&self, _sender: Option<&AnyObject>) {
            App::shared().export_config();
        }

        #[unsafe(method(importConfig:))]
        fn import_config(&self, _sender: Option<&AnyObject>) {
            App::shared().import_config();
        }

        #[unsafe(method(revealConfig:))]
        fn reveal_config(&self, _sender: Option<&AnyObject>) {
            editor().with_general(GeneralPane::reveal_config);
        }

        #[unsafe(method(showApplicationMenu:))]
        fn show_application_menu(&self, sender: Option<&AnyObject>) {
            if let Some(anchor) = sender.and_then(|sender| sender.downcast_ref::<NSView>()) {
                editor().show_application_menu(anchor);
            }
        }

        #[unsafe(method(toggleSelectedEnabled:))]
        fn toggle_selected_enabled(&self, _sender: Option<&AnyObject>) {
            editor().toggle_selected_enabled();
        }

        #[unsafe(method(resume:))]
        fn resume(&self, _sender: Option<&AnyObject>) {
            editor().resume();
        }
    }
);

impl EditorController {
    fn new() -> Retained<EditorController> {
        let this = EditorController::alloc(mtm()).set_ivars(());
        // SAFETY: `NSObject`'s `init` takes no arguments and returns `self`.
        unsafe { msg_send![super(this), init] }
    }
}

define_class!(
    // SAFETY:
    // - `NSOutlineView` may be subclassed; `keyDown:` is a documented
    //   override point and every key it does not handle goes to `super`.
    // - `ShortcutList` does not implement `Drop`.
    #[unsafe(super(NSOutlineView, NSTableView, NSControl, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RightMandShortcutList"]
    struct ShortcutList;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for ShortcutList {}

    // SAFETY: the override has the signature `NSResponder` declares.
    impl ShortcutList {
        /// Delete removes the selected shortcut, as it does in Finder lists.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if matches!(event.keyCode(), KEYCODE_DELETE | KEYCODE_FORWARD_DELETE) {
                editor().remove_selected();
            } else {
                // SAFETY: hands the unmodified event to the superclass
                // implementation this method overrides.
                let () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }
    }
);

impl ShortcutList {
    fn new() -> Retained<ShortcutList> {
        let this = ShortcutList::alloc(mtm()).set_ivars(());
        // SAFETY: the designated initialiser of `NSView`, called on a fresh
        // allocation.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}

define_class!(
    // SAFETY:
    // - `NSView` may be subclassed; the dragging-destination methods are
    //   documented override points that need not call `super`.
    // - `DropZone` does not implement `Drop`.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RightMandDropZone"]
    struct DropZone;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for DropZone {}

    // SAFETY: each method has the signature `NSDraggingDestination`
    // declares for it.
    impl DropZone {
        /// The empty-state screen stands in for the (hidden) list, so files
        /// dragged onto it are added exactly as if dropped on the list.
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            editor().validate_drop(DropProposal::at_end(info))
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            editor().accept_drop(DropProposal::at_end(info))
        }
    }
);

impl DropZone {
    fn new() -> Retained<DropZone> {
        let this = DropZone::alloc(mtm()).set_ivars(());
        // SAFETY: the designated initialiser of `NSView`, called on a fresh
        // allocation.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}

/// The text field an editing notification is about.
fn notification_field(notification: &NSNotification) -> Option<Retained<NSTextField>> {
    notification.object()?.downcast::<NSTextField>().ok()
}

/// What is being dragged over the outline view.
enum DragPayload {
    /// A row of the outline itself.
    Entry(EntryId),
    /// Files, folders or applications from Finder.
    Files(Vec<PathBuf>),
    /// Nothing RightMand understands.
    Unsupported,
}

impl DragPayload {
    fn read(info: &ProtocolObject<dyn NSDraggingInfo>) -> DragPayload {
        let pasteboard = info.draggingPasteboard();
        let entry = pasteboard
            .stringForType(&ns(ENTRY_DRAG_TYPE))
            .and_then(|text| text.to_string().parse::<u64>().ok());
        if let Some(raw) = entry {
            return DragPayload::Entry(EntryId::from_u64(raw));
        }
        // SAFETY: reading an immutable AppKit constant.
        let file_url_type = unsafe { NSPasteboardTypeFileURL };
        let files: Vec<PathBuf> = pasteboard
            .pasteboardItems()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.stringForType(file_url_type))
                    .filter_map(|text| NSURL::URLWithString(&text))
                    .filter_map(|url| bookmark::url_path(&url))
                    .collect()
            })
            .unwrap_or_default();
        if files.is_empty() {
            DragPayload::Unsupported
        } else {
            DragPayload::Files(files)
        }
    }
}

/// A drop that has been turned into palette terms.
enum Dropped {
    /// An existing row, to be moved.
    Row(EntryId),
    /// New entries made from dropped files.
    New(Vec<Entry>),
}

/// A drop the outline view is asking about.
struct DropProposal {
    payload: DragPayload,
    item: Option<EntryId>,
    child_index: NSInteger,
}

impl DropProposal {
    /// A drop at the end of the root palette.
    fn at_end(info: &ProtocolObject<dyn NSDraggingInfo>) -> DropProposal {
        DropProposal {
            payload: DragPayload::read(info),
            item: None,
            child_index: -1,
        }
    }
}

/// What an open panel should let the user pick.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Application,
    Anything,
    Script,
}

/// Runs an open panel and returns the chosen path.
fn choose(choice: Choice) -> Option<PathBuf> {
    let panel = NSOpenPanel::openPanel(mtm());
    panel.setAllowsMultipleSelection(false);
    panel.setCanChooseFiles(true);
    match choice {
        Choice::Application => {
            panel.setCanChooseDirectories(false);
            panel.setMessage(Some(&ns("Choose an application.")));
            panel.setDirectoryURL(Some(&bookmark::file_url(&PathBuf::from("/Applications"))));
        }
        Choice::Anything => {
            panel.setCanChooseDirectories(true);
            panel.setMessage(Some(&ns("Choose a file, folder, project or application.")));
        }
        Choice::Script => {
            panel.setCanChooseDirectories(false);
            panel.setMessage(Some(&ns("Choose a script file.")));
        }
    }
    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    let path = panel.URL().and_then(|url| bookmark::url_path(&url))?;
    if choice == Choice::Application && !apps::is_app_bundle(&path) {
        objc2_app_kit::NSBeep();
        return None;
    }
    Some(path)
}

struct ApplicationMenuRequest<'a> {
    menu: &'a NSMenu,
    target: &'a AnyObject,
}

/// Rebuilds the "Application" submenu: running apps, installed apps, and a
/// file chooser for anything else.
fn fill_application_menu(req: ApplicationMenuRequest<'_>) {
    let ApplicationMenuRequest { menu, target } = req;
    let mtm = mtm();
    menu.removeAllItems();
    let header = |title: &str| {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&ns(title));
        item.setEnabled(false);
        menu.addItem(&item);
    };
    let add_apps = |paths: &[PathBuf]| {
        for path in paths {
            let name = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            // SAFETY: `target` implements `addApplication:` with the
            // standard action signature and owns this menu's lifetime.
            let item = unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &ns(&name),
                    Some(sel!(addApplication:)),
                    &ns(""),
                );
                item.setTarget(Some(target));
                item.setRepresentedObject(Some(&ns(&path.to_string_lossy())));
                item
            };
            item.setImage(Some(&menu_icon(path)));
            menu.addItem(&item);
        }
    };

    let running = apps::running();
    if !running.is_empty() {
        header("Running");
        add_apps(&running);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    header("Installed");
    add_apps(&apps::installed());
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    // SAFETY: as above, for `chooseApplication:`.
    let other = unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &ns("Choose Application…"),
            Some(sel!(chooseApplication:)),
            &ns(""),
        );
        item.setTarget(Some(target));
        item
    };
    menu.addItem(&other);
}

/// A 16-point copy of a file's icon (the cached original stays untouched).
fn menu_icon(path: &std::path::Path) -> Retained<objc2_app_kit::NSImage> {
    let icon = icons::file_icon(path);
    let small: Retained<objc2_app_kit::NSImage> = objc2_foundation::NSCopying::copy(&*icon);
    small.setSize(NSSize::new(16.0, 16.0));
    small
}

/// What one outline row shows, copied out of the config so no borrow is
/// held while views are built.
struct RowData {
    name: String,
    key: Option<Key>,
    enabled: bool,
    icon: IconSpec,
    detail: String,
    problem: Option<String>,
}

struct CellRequest<'a> {
    column: String,
    id: EntryId,
    target: &'a AnyObject,
}

/// The inspector's controls.
struct Form {
    placeholder: Retained<NSTextField>,
    body: Retained<NSStackView>,
    kind_icon: Retained<NSImageView>,
    kind: Retained<NSTextField>,
    name: Retained<NSTextField>,
    key: Retained<NSTextField>,
    problem: Retained<NSTextField>,
    icon: Retained<NSTextField>,
    path_row: Retained<NSView>,
    path_title: Retained<NSTextField>,
    path: Retained<NSTextField>,
    open_with_row: Retained<NSView>,
    open_with: Retained<NSTextField>,
    repress_row: Retained<NSView>,
    repress: Retained<NSPopUpButton>,
    script_row: Retained<NSView>,
    script: Retained<NSTextView>,
    script_file_row: Retained<NSView>,
    script_file: Retained<NSTextField>,
    use_inline: Retained<NSButton>,
    mode_row: Retained<NSView>,
    mode: Retained<NSPopUpButton>,
    workdir_row: Retained<NSView>,
    workdir: Retained<NSTextField>,
    url_row: Retained<NSView>,
    url: Retained<NSTextField>,
    note: Retained<NSTextField>,
}

/// The strip above the tabs that says why shortcuts are not working.
struct Banner {
    view: Retained<NSBox>,
    text: Retained<NSTextField>,
    button: Retained<NSButton>,
}

/// The items of the list's right-click menu.
struct RowMenu {
    toggle: Retained<NSMenuItem>,
    duplicate: Retained<NSMenuItem>,
    remove: Retained<NSMenuItem>,
}

/// Everything the window is made of.
struct Ui {
    /// Controls reference their target and delegate weakly; this keeps the
    /// controller alive for as long as the window exists.
    controller: Retained<EditorController>,
    tabs: Retained<NSTabView>,
    window: Retained<NSWindow>,
    banner: Banner,
    outline: Retained<NSOutlineView>,
    scroll: Retained<NSScrollView>,
    /// Shown instead of the list while there are no shortcuts.
    empty: Retained<DropZone>,
    row_menu: RowMenu,
    remove: Retained<NSButton>,
    duplicate: Retained<NSButton>,
    issues: Retained<NSTextField>,
    form: Form,
    general: GeneralPane,
}

/// The editor window and its state.
pub struct Editor {
    ui: OnceCell<Ui>,
    /// One stable row object per entry; `NSOutlineView` identifies rows by
    /// object identity.
    items: RefCell<HashMap<EntryId, Retained<NSNumber>>>,
    /// The entry the inspector is showing (edits go to it, even if the
    /// outline selection is already moving elsewhere).
    form_entry: Cell<Option<EntryId>>,
    status_timer: RefCell<Option<Retained<NSTimer>>>,
}

impl fmt::Debug for Editor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Editor")
            .field("built", &self.ui.get().is_some())
            .finish_non_exhaustive()
    }
}

impl Editor {
    /// An editor whose window is built on first use.
    pub fn new() -> Editor {
        Editor {
            ui: OnceCell::new(),
            items: RefCell::new(HashMap::new()),
            form_entry: Cell::new(None),
            status_timer: RefCell::new(None),
        }
    }

    /// Shows the window, building it the first time.
    pub fn show(&self) {
        let first_time = self.ui.get().is_none();
        let ui = self.ui.get_or_init(build_ui);
        if first_time {
            ui.outline.reloadData();
            // SAFETY: a nil item means "the whole tree".
            unsafe { ui.outline.expandItem_expandChildren(None, true) };
            self.sync_form();
            self.sync_issues();
            self.sync_empty_state();
        }
        ui.general.sync();
        self.sync_banner();
        self.start_status_refresh();
        ui.window.makeKeyAndOrderFront(None);
    }

    /// Re-reads everything from the config after a change made elsewhere
    /// (import, quick-assign, a corrected bookmark).
    pub fn reload(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let selected = self.selected();
        ui.outline.reloadData();
        if let Some(id) = selected {
            self.reveal(id);
        }
        self.sync_form();
        self.sync_issues();
        self.sync_empty_state();
        ui.general.sync();
    }

    /// Commits whatever is being typed. Called before the app quits.
    pub fn flush(&self) {
        if let Some(ui) = self.ui.get() {
            ui.window.makeFirstResponder(None);
        }
    }

    /// The stable row object for an entry.
    fn item(&self, id: EntryId) -> Retained<AnyObject> {
        let mut items = self.items.borrow_mut();
        let number = items
            .entry(id)
            .or_insert_with(|| NSNumber::new_u64(id.as_u64()));
        let object: &AnyObject = number;
        object.retain()
    }

    fn with_general(&self, f: impl FnOnce(&GeneralPane)) {
        if let Some(ui) = self.ui.get() {
            f(&ui.general);
        }
    }

    /// The entry selected in the outline.
    fn selected(&self) -> Option<EntryId> {
        let ui = self.ui.get()?;
        let row = ui.outline.selectedRow();
        if row < 0 {
            return None;
        }
        ui.outline.itemAtRow(row).as_deref().and_then(entry_id)
    }

    /// Expands an entry's ancestors, selects it and scrolls it into view.
    fn reveal(&self, id: EntryId) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let ancestors = App::shared().read(|config| config.palette.ancestors(id));
        let Some(ancestors) = ancestors else {
            return;
        };
        for ancestor in ancestors {
            // SAFETY: the item is a row object this data source vends.
            unsafe { ui.outline.expandItem(Some(&self.item(ancestor))) };
        }
        // SAFETY: as above.
        let row = unsafe { ui.outline.rowForItem(Some(&self.item(id))) };
        if let Ok(index) = usize::try_from(row) {
            ui.outline.selectRowIndexes_byExtendingSelection(
                &NSIndexSet::indexSetWithIndex(index),
                false,
            );
            ui.outline.scrollRowToVisible(row);
        }
    }

    /// Redraws every visible row without touching the tree structure,
    /// selection or expansion state.
    fn refresh_rows(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let rows = usize::try_from(ui.outline.numberOfRows()).unwrap_or(0);
        let columns = usize::try_from(ui.outline.numberOfColumns()).unwrap_or(0);
        ui.outline.reloadDataForRowIndexes_columnIndexes(
            &NSIndexSet::indexSetWithIndexesInRange(NSRange::new(0, rows)),
            &NSIndexSet::indexSetWithIndexesInRange(NSRange::new(0, columns)),
        );
        self.sync_issues();
        self.sync_problem();
    }

    /// Builds the view for one cell of the outline.
    fn cell(&self, req: CellRequest<'_>) -> Option<Retained<NSView>> {
        let CellRequest { column, id, target } = req;
        let row = App::shared().read(|config| {
            let entry = config.palette.find(id)?;
            Some(RowData {
                name: entry.name.clone(),
                key: entry.key,
                enabled: entry.enabled,
                icon: IconSpec::for_entry(entry),
                detail: row_detail(entry),
                problem: problem(ProblemRequest {
                    palette: &config.palette,
                    id,
                }),
            })
        })?;
        let view = match column.as_str() {
            COLUMN_NAME => name_cell(&row),
            COLUMN_KEY => key_cell(&row),
            COLUMN_ACTION => action_cell(&row),
            COLUMN_ENABLED => enabled_cell(EnabledCellRequest { row: &row, target }),
            _ => return None,
        };
        Some(view)
    }

    /// Adds an entry next to the selection and selects it for editing.
    fn add(&self, entry: Entry) {
        let id = entry.id;
        let selection = self.selected();
        App::shared().edit(|config| {
            let slot = slot_for_new_entry(NewEntrySlotRequest {
                palette: &config.palette,
                selection,
            });
            let entry = with_suggested_key(SuggestedKeyRequest {
                palette: &config.palette,
                parent: slot.parent,
                entry,
            });
            if let Err(error) = config.palette.insert(InsertRequest {
                entry,
                parent: slot.parent,
                index: slot.index,
            }) {
                log::warn!("could not add the entry: {error}");
            }
        });
        self.reload();
        self.reveal(id);
        if let Some(ui) = self.ui.get() {
            ui.window.makeFirstResponder(Some(&ui.form.name));
        }
    }

    /// Deletes the selected entry, asking first when that would also delete
    /// the shortcuts inside a subpalette.
    fn remove_selected(&self) {
        let Some(id) = self.selected() else {
            return;
        };
        let summary = App::shared().read(|config| {
            let entry = config.palette.find(id)?;
            let inside = entry.target.children().map_or(0, <[Entry]>::len);
            Some((entry.name.clone(), inside))
        });
        let Some((name, inside)) = summary else {
            return;
        };
        if inside > 0 {
            let alert = NSAlert::new(mtm());
            alert.setMessageText(&ns(&format!("Delete “{name}” and everything in it?")));
            alert.setInformativeText(&ns(&format!(
                "The subpalette contains {inside} shortcut{}.",
                if inside == 1 { "" } else { "s" }
            )));
            alert.addButtonWithTitle(&ns("Delete"));
            alert.addButtonWithTitle(&ns("Cancel"));
            if alert.runModal() != NSAlertFirstButtonReturn {
                return;
            }
        }
        App::shared().edit(|config| {
            config.palette.remove(id);
        });
        self.items.borrow_mut().remove(&id);
        self.reload();
    }

    /// Copies the selected entry (and its children) right below itself.
    fn duplicate_selected(&self) {
        let Some(id) = self.selected() else {
            return;
        };
        let mut copy_id = None;
        App::shared().edit(|config| {
            let Some(original) = config.palette.find(id) else {
                return;
            };
            let mut copy = original.duplicate();
            copy.name.push_str(" Copy");
            copy.key = None;
            let Some(location) = config.palette.locate(id) else {
                return;
            };
            let copy = with_suggested_key(SuggestedKeyRequest {
                palette: &config.palette,
                parent: location.parent,
                entry: copy,
            });
            copy_id = Some(copy.id);
            let _ = config.palette.insert(InsertRequest {
                entry: copy,
                parent: location.parent,
                index: Some(location.index + 1),
            });
        });
        self.reload();
        if let Some(copy_id) = copy_id {
            self.reveal(copy_id);
        }
    }

    /// A row's switch was flipped.
    fn toggle_enabled(&self, switch: &NSSwitch) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let row = ui.outline.rowForView(switch);
        let Some(id) = ui.outline.itemAtRow(row).as_deref().and_then(entry_id) else {
            return;
        };
        let enabled = switch.state() == NSControlStateValueOn;
        App::shared().edit(|config| {
            config
                .palette
                .set_enabled(SetEnabledRequest { id, enabled });
        });
        self.refresh_rows();
    }

    fn validate_drop(&self, proposal: DropProposal) -> NSDragOperation {
        let Some(ui) = self.ui.get() else {
            return NSDragOperation::None;
        };
        let DropProposal {
            payload,
            item,
            child_index,
        } = proposal;
        let verdict = App::shared().read(|config| {
            let slot = slot_for_drop(DropSlotRequest {
                palette: &config.palette,
                item,
                child_index,
            })?;
            let operation = match payload {
                DragPayload::Entry(id) => can_move(CanMoveRequest {
                    palette: &config.palette,
                    id,
                    new_parent: slot.parent,
                })
                .then_some(NSDragOperation::Move)?,
                DragPayload::Files(_) => NSDragOperation::Copy,
                DragPayload::Unsupported => return None,
            };
            Some((slot, operation))
        });
        let Some((slot, operation)) = verdict else {
            return NSDragOperation::None;
        };
        if slot.parent != item {
            // A drop "on" a plain entry means "after it": move the drop
            // indicator to where the entry will actually land.
            let parent = slot.parent.map(|id| self.item(id));
            let index = slot
                .index
                .and_then(|index| NSInteger::try_from(index).ok())
                .unwrap_or(-1);
            // SAFETY: `parent` is a row object this data source vends.
            unsafe {
                ui.outline
                    .setDropItem_dropChildIndex(parent.as_deref(), index)
            };
        }
        operation
    }

    fn accept_drop(&self, proposal: DropProposal) -> bool {
        let DropProposal {
            payload,
            item,
            child_index,
        } = proposal;
        // Dropped files are described (bundle id, bookmark) before the
        // config is borrowed for editing.
        let dropped = match payload {
            DragPayload::Entry(id) => Dropped::Row(id),
            DragPayload::Files(paths) => {
                Dropped::New(paths.iter().map(|path| entry_for_path(path)).collect())
            }
            DragPayload::Unsupported => return false,
        };
        let mut landed: Option<EntryId> = None;
        App::shared().edit(|config| {
            let Some(slot) = slot_for_drop(DropSlotRequest {
                palette: &config.palette,
                item,
                child_index,
            }) else {
                return;
            };
            match dropped {
                Dropped::Row(id) => {
                    let moved = config.palette.move_entry(MoveEntryRequest {
                        id,
                        new_parent: slot.parent,
                        index: slot.index,
                    });
                    match moved {
                        Ok(()) => landed = Some(id),
                        Err(error) => log::warn!("drop refused: {error}"),
                    }
                }
                Dropped::New(entries) => {
                    for (offset, entry) in entries.into_iter().enumerate() {
                        let entry = with_suggested_key(SuggestedKeyRequest {
                            palette: &config.palette,
                            parent: slot.parent,
                            entry,
                        });
                        let id = entry.id;
                        let inserted = config.palette.insert(InsertRequest {
                            entry,
                            parent: slot.parent,
                            index: slot.index.map(|index| index + offset),
                        });
                        if inserted.is_ok() {
                            landed = Some(id);
                        }
                    }
                }
            }
        });
        self.reload();
        if let Some(id) = landed {
            self.reveal(id);
        }
        landed.is_some()
    }

    /// Applies a change to the entry shown in the inspector.
    fn update_entry(&self, change: impl FnOnce(&mut Entry)) {
        let Some(id) = self.form_entry.get() else {
            return;
        };
        App::shared().edit(|config| {
            if let Some(entry) = config.palette.find_mut(id) {
                change(entry);
            }
        });
        self.refresh_rows();
    }

    /// A text field changed while being edited. Only the one-character key
    /// fields react immediately; the others wait for editing to end.
    fn text_changed(&self, field: &NSTextField) {
        match field.tag() {
            TAG_KEY => self.key_edited(field),
            TAG_QUICK_KEY => self.with_general(GeneralPane::quick_key_edited),
            _ => {}
        }
    }

    fn key_edited(&self, field: &NSTextField) {
        let current = self.form_entry.get().and_then(|id| {
            App::shared().read(|config| config.palette.find(id).and_then(|entry| entry.key))
        });
        let key = match KeyEdit::parse(&field.stringValue().to_string()) {
            KeyEdit::Clear => None,
            KeyEdit::Set(key) => Some(key),
            KeyEdit::Invalid => {
                objc2_app_kit::NSBeep();
                current
            }
        };
        if key != current {
            self.update_entry(|entry| entry.key = key);
        }
        field.setStringValue(&ns(&keycap(key)));
        // Select the key so the next keystroke replaces it.
        // SAFETY: `selectText:` accepts a nil sender.
        unsafe { field.selectText(None) };
    }

    /// Editing of a text field ended (Return, Tab or focus moved away).
    fn text_committed(&self, field: &NSTextField) {
        let text = field.stringValue().to_string();
        let trimmed = text.trim().to_owned();
        match field.tag() {
            TAG_NAME => {
                if trimmed.is_empty() {
                    self.sync_form();
                } else {
                    self.update_entry(|entry| entry.name = trimmed);
                }
            }
            TAG_ICON => {
                self.update_entry(|entry| {
                    entry.icon = (!trimmed.is_empty()).then_some(trimmed);
                });
                self.sync_kind_icon();
            }
            TAG_WORKDIR => self.update_entry(|entry| {
                if let Target::Shell(shell) = &mut entry.target {
                    shell.working_dir = (!trimmed.is_empty()).then_some(trimmed);
                }
            }),
            TAG_URL => self.update_entry(|entry| {
                if let Target::Url(url) = &mut entry.target {
                    url.url = trimmed;
                }
            }),
            TAG_SHELL => self.with_general(GeneralPane::shell_committed),
            _ => {}
        }
    }

    /// The script text view lost focus: store its text.
    fn script_committed(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let text = ui.form.script.string().to_string();
        let Some(id) = self.form_entry.get() else {
            return;
        };
        let unchanged = App::shared().read(|config| {
            let source = config
                .palette
                .find(id)
                .and_then(|entry| match &entry.target {
                    Target::Shell(shell) => Some(&shell.source),
                    Target::AppleScript(script) => Some(&script.source),
                    _ => None,
                });
            !matches!(source, Some(ScriptSource::Inline(existing)) if *existing != text)
        });
        if !unchanged {
            self.set_script_source(ScriptSource::Inline(text));
        }
    }

    fn set_script_source(&self, source: ScriptSource) {
        self.update_entry(|entry| match &mut entry.target {
            Target::Shell(shell) => shell.source = source,
            Target::AppleScript(script) => script.source = source,
            _ => {}
        });
    }

    fn choose_script_file(&self) {
        if let Some(path) = choose(Choice::Script) {
            self.set_script_source(ScriptSource::File(bookmark::capture(&path)));
            self.sync_form();
        }
    }

    /// Switches a file-based script back to inline text, starting from the
    /// file's contents when they can be read.
    fn use_inline_script(&self) {
        let Some(id) = self.form_entry.get() else {
            return;
        };
        let file =
            App::shared().read(
                |config| match config.palette.find(id).map(|entry| &entry.target) {
                    Some(Target::Shell(ShellTarget {
                        source: ScriptSource::File(file),
                        ..
                    }))
                    | Some(Target::AppleScript(AppleScriptTarget {
                        source: ScriptSource::File(file),
                    })) => Some(file.clone()),
                    _ => None,
                },
            );
        let Some(file) = file else {
            return;
        };
        let text = std::fs::read_to_string(bookmark::locate(&file).path).unwrap_or_default();
        self.set_script_source(ScriptSource::Inline(text));
        self.sync_form();
    }

    /// "Choose…" next to the application or file path.
    fn choose_target_path(&self) {
        let Some(id) = self.form_entry.get() else {
            return;
        };
        let is_app = App::shared().read(|config| {
            matches!(
                config.palette.find(id).map(|entry| &entry.target),
                Some(Target::App(_))
            )
        });
        let choice = if is_app {
            Choice::Application
        } else {
            Choice::Anything
        };
        let Some(path) = choose(choice) else {
            return;
        };
        self.update_entry(|entry| match &mut entry.target {
            Target::App(AppTarget { app, .. }) => *app = apps::describe(&path),
            Target::File(FileTarget { location, .. }) => *location = bookmark::capture(&path),
            _ => {}
        });
        self.sync_form();
    }

    fn choose_open_with(&self) {
        if let Some(path) = choose(Choice::Application) {
            self.set_open_with(Some(apps::describe(&path)));
        }
    }

    fn set_open_with(&self, app: Option<AppRef>) {
        self.update_entry(|entry| {
            if let Target::File(file) = &mut entry.target {
                file.open_with = app;
            }
        });
        self.sync_form();
    }

    /// The inspector's re-press pop-up changed. Index 0 is "use the global
    /// setting"; the rest follow `RepressAction::ALL`.
    fn repress_changed(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let repress = usize::try_from(ui.form.repress.indexOfSelectedItem() - 1)
            .ok()
            .and_then(|index| RepressAction::ALL.get(index).copied());
        self.update_entry(|entry| {
            if let Target::App(app) = &mut entry.target {
                app.repress = repress;
            }
        });
    }

    fn shell_mode_changed(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let mode = usize::try_from(ui.form.mode.indexOfSelectedItem())
            .ok()
            .and_then(|index| ShellMode::ALL.get(index).copied());
        if let Some(mode) = mode {
            self.update_entry(|entry| {
                if let Target::Shell(shell) = &mut entry.target {
                    shell.mode = mode;
                }
            });
        }
    }

    /// Points the inspector at the selected entry and fills every control.
    fn sync_form(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let form = &ui.form;
        let id = self.selected();
        self.form_entry.set(id);
        let state = id.and_then(|id| {
            App::shared().read(|config| {
                let entry = config.palette.find(id)?.clone();
                Some((entry, config.settings.repress))
            })
        });
        ui.remove.setEnabled(state.is_some());
        ui.duplicate.setEnabled(state.is_some());
        form.placeholder.setHidden(state.is_some());
        form.body.setHidden(state.is_none());
        let Some((entry, default_repress)) = state else {
            return;
        };

        form.kind.setStringValue(&ns(entry.target.kind_label()));
        form.name.setStringValue(&ns(&entry.name));
        form.key.setStringValue(&ns(&keycap(entry.key)));
        form.icon
            .setStringValue(&ns(entry.icon.as_deref().unwrap_or_default()));

        let mut path: Option<(&str, String)> = None;
        let mut open_with: Option<String> = None;
        let mut repress: Option<Option<RepressAction>> = None;
        let mut script: Option<&ScriptSource> = None;
        let mut mode: Option<ShellMode> = None;
        let mut workdir: Option<&str> = None;
        let mut url: Option<&str> = None;
        let mut note: Option<&str> = None;
        match &entry.target {
            Target::App(app) => {
                path = Some(("Application", app.app.location.path.clone()));
                repress = Some(app.repress);
            }
            Target::File(file) => {
                path = Some(("File or folder", file.location.path.clone()));
                open_with = Some(match &file.open_with {
                    Some(app) => app.location.display_name(),
                    None => "Default application".to_owned(),
                });
            }
            Target::Shell(shell) => {
                script = Some(&shell.source);
                mode = Some(shell.mode);
                workdir = Some(shell.working_dir.as_deref().unwrap_or_default());
            }
            Target::AppleScript(apple) => script = Some(&apple.source),
            Target::Url(target) => url = Some(&target.url),
            Target::Subpalette(_) => {
                note = Some(
                    "Hold Right ⌘ and press this key to open the subpalette, then press a key \
                     inside it. Drag shortcuts onto it to move them in.",
                );
            }
        }

        form.path_row.setHidden(path.is_none());
        if let Some((title, value)) = path {
            form.path_title.setStringValue(&ns(title));
            form.path.setStringValue(&ns(&value));
            form.path.setToolTip(Some(&ns(&value)));
        }
        form.open_with_row.setHidden(open_with.is_none());
        if let Some(value) = open_with {
            form.open_with.setStringValue(&ns(&value));
        }
        form.repress_row.setHidden(repress.is_none());
        if let Some(repress) = repress {
            if let Some(first) = form.repress.itemAtIndex(0) {
                first.setTitle(&ns(&format!("Default ({})", default_repress.label())));
            }
            let index = repress
                .and_then(|action| RepressAction::ALL.iter().position(|a| *a == action))
                .map_or(0, |position| position + 1);
            form.repress
                .selectItemAtIndex(NSInteger::try_from(index).unwrap_or(0));
        }
        let inline = match script {
            Some(ScriptSource::Inline(text)) => Some(text.as_str()),
            _ => None,
        };
        let script_file = match script {
            Some(ScriptSource::File(file)) => Some(file.path.as_str()),
            _ => None,
        };
        form.script_row.setHidden(inline.is_none());
        if let Some(text) = inline {
            form.script.setString(&ns(text));
        }
        form.script_file_row.setHidden(script.is_none());
        form.script_file
            .setStringValue(&ns(script_file.unwrap_or("Inline script")));
        form.use_inline.setHidden(script_file.is_none());
        form.mode_row.setHidden(mode.is_none());
        if let Some(mode) = mode {
            let index = ShellMode::ALL.iter().position(|m| *m == mode).unwrap_or(0);
            form.mode
                .selectItemAtIndex(NSInteger::try_from(index).unwrap_or(0));
        }
        form.workdir_row.setHidden(workdir.is_none());
        form.workdir
            .setStringValue(&ns(workdir.unwrap_or_default()));
        form.url_row.setHidden(url.is_none());
        form.url.setStringValue(&ns(url.unwrap_or_default()));
        form.note.setHidden(note.is_none());
        form.note.setStringValue(&ns(note.unwrap_or_default()));

        self.sync_kind_icon();
        self.sync_problem();
    }

    /// Updates the icon at the top of the inspector.
    fn sync_kind_icon(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let icon = self.form_entry.get().and_then(|id| {
            App::shared().read(|config| config.palette.find(id).map(IconSpec::for_entry))
        });
        let image = icon
            .as_ref()
            .and_then(IconSpec::image)
            .or_else(|| icons::symbol("questionmark.square.dashed"));
        ui.form.kind_icon.setImage(image.as_deref());
    }

    /// Updates the warning under the inspector's key field.
    fn sync_problem(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let text = self.form_entry.get().and_then(|id| {
            App::shared().read(|config| {
                problem(ProblemRequest {
                    palette: &config.palette,
                    id,
                })
            })
        });
        ui.form.problem.setHidden(text.is_none());
        ui.form
            .problem
            .setStringValue(&ns(text.as_deref().unwrap_or_default()));
    }

    /// Updates the summary line under the outline.
    fn sync_issues(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let conflicts = App::shared().read(|config| config.palette.conflicted_entries().len());
        let (text, color) = if conflicts == 0 {
            (
                "Tip: drag apps, files or folders here from Finder.".to_owned(),
                NSColor::secondaryLabelColor(),
            )
        } else {
            (
                format!("⚠ {conflicts} shortcuts use a key that is already taken."),
                NSColor::systemOrangeColor(),
            )
        };
        ui.issues.setStringValue(&ns(&text));
        ui.issues.setTextColor(Some(&color));
    }

    /// Keeps the banner and the Settings tab's permission lines current
    /// while the window is open. The timer is torn down when the window
    /// closes.
    fn start_status_refresh(&self) {
        if self.status_timer.borrow().is_some() {
            return;
        }
        let tick = RcBlock::new(|_timer: NonNull<NSTimer>| {
            editor().sync_status();
        });
        // SAFETY: the block only touches main-thread state, and the timer
        // fires on the thread that scheduled it — the main thread.
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                STATUS_REFRESH_SECONDS,
                true,
                &tick,
            )
        };
        timer.setTolerance(STATUS_REFRESH_SECONDS / 3.0);
        *self.status_timer.borrow_mut() = Some(timer);
    }

    fn window_will_close(&self) {
        self.flush();
        if let Some(timer) = self.status_timer.borrow_mut().take() {
            timer.invalidate();
        }
    }

    /// Shows the window on a particular tab.
    pub fn show_tab(&self, tab: EditorTab) {
        self.show();
        if let Some(ui) = self.ui.get() {
            ui.tabs.selectTabViewItemAtIndex(tab.index());
        }
    }

    /// Re-reads everything that reflects live system state.
    fn sync_status(&self) {
        self.sync_banner();
        self.with_general(GeneralPane::sync_status);
    }

    fn sync_banner(&self) {
        self.show_banner(App::shared().status());
    }

    /// Shows, rewords or hides the banner for a status. Shortcuts that are
    /// working need no banner; Secure Input comes and goes with password
    /// fields and is reported in the menu instead.
    fn show_banner(&self, status: Status) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let banner = &ui.banner;
        let (text, button, action) = match status {
            Status::NeedsAccessibility => (
                "RightMand needs your permission before it can notice the Right ⌘ key. In \
                 System Settings → Privacy & Security → Accessibility, turn on RightMand. If \
                 it is already on, turn it off and on again.",
                "Open System Settings…",
                sel!(openAccessibilitySettings:),
            ),
            Status::Paused => (
                "RightMand is paused, so your shortcuts are switched off.",
                "Resume",
                sel!(resume:),
            ),
            Status::Active | Status::SecureInput => {
                banner.view.setHidden(true);
                return;
            }
        };
        banner.text.setStringValue(&ns(text));
        banner.button.setTitle(&ns(button));
        // SAFETY: the controller implements both selectors with the
        // standard action signature.
        unsafe { banner.button.setAction(Some(action)) };
        banner.view.setHidden(false);
    }

    /// Swaps the list for the welcome screen while there is nothing in it.
    fn sync_empty_state(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let empty = App::shared().read(|config| config.palette.entries.is_empty());
        ui.empty.setHidden(!empty);
        ui.scroll.setHidden(empty);
    }

    /// Pops up the list of running and installed applications under a
    /// button; choosing one adds it.
    fn show_application_menu(&self, anchor: &NSView) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let menu = NSMenu::new(mtm());
        let target: &AnyObject = &ui.controller;
        fill_application_menu(ApplicationMenuRequest {
            menu: &menu,
            target,
        });
        // Buttons are flipped: this is just below the bottom-left corner.
        let below = NSPoint::new(0.0, anchor.bounds().size.height + 4.0);
        menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(anchor));
    }

    /// The right-click menu is about to open: select the row under the
    /// pointer, so the menu and the inspector agree on what is being edited.
    fn prepare_row_menu(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let clicked = usize::try_from(ui.outline.clickedRow()).ok();
        if let Some(row) = clicked {
            ui.outline
                .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
        }
        let enabled = clicked.and(self.selected()).and_then(|id| {
            App::shared().read(|config| config.palette.find(id).map(|entry| entry.enabled))
        });
        let menu = &ui.row_menu;
        menu.toggle.setTitle(&ns(if enabled == Some(false) {
            "Turn On"
        } else {
            "Turn Off"
        }));
        for item in [&menu.toggle, &menu.duplicate, &menu.remove] {
            item.setEnabled(enabled.is_some());
        }
    }

    /// Turns the selected shortcut off, or back on.
    fn toggle_selected_enabled(&self) {
        let Some(id) = self.selected() else {
            return;
        };
        App::shared().edit(|config| {
            let enabled = config.palette.find(id).is_some_and(|entry| entry.enabled);
            config.palette.set_enabled(SetEnabledRequest {
                id,
                enabled: !enabled,
            });
        });
        self.refresh_rows();
    }

    /// The banner's "Resume" button.
    fn resume(&self) {
        let app = App::shared();
        if app.status() == Status::Paused {
            app.toggle_pause();
        }
        self.sync_status();
    }
}

impl Default for Editor {
    fn default() -> Editor {
        Editor::new()
    }
}

#[cfg(debug_assertions)]
impl Editor {
    /// Renders both tabs and the banner to PNG files in `dir` (see
    /// `ui::snapshot`), with each kind of entry selected in turn on the
    /// Shortcuts tab.
    pub fn snapshot(&self, dir: &std::path::Path) {
        use super::snapshot::{write_png, WritePngRequest};

        self.show();
        let Some(ui) = self.ui.get() else {
            return;
        };
        let Some(content) = ui.window.contentView() else {
            return;
        };
        let ids = App::shared().read(|config| {
            let entries = config.palette.all_entries();
            entries
                .iter()
                .map(|entry| (entry.id, entry.target.kind_label().to_lowercase()))
                .collect::<Vec<_>>()
        });
        write_png(WritePngRequest {
            view: &content,
            path: dir.join("editor-empty-selection.png"),
        });
        let mut seen = std::collections::BTreeSet::new();
        for (id, kind) in ids {
            if !seen.insert(kind.clone()) {
                continue;
            }
            self.reveal(id);
            self.sync_form();
            let file = format!("editor-{}.png", kind.replace([' ', '/'], "-"));
            write_png(WritePngRequest {
                view: &content,
                path: dir.join(file),
            });
        }
        ui.tabs
            .selectTabViewItemAtIndex(EditorTab::Settings.index());
        write_png(WritePngRequest {
            view: &content,
            path: dir.join("editor-settings.png"),
        });
        ui.tabs
            .selectTabViewItemAtIndex(EditorTab::Shortcuts.index());
        for (status, name) in [
            (Status::NeedsAccessibility, "permission"),
            (Status::Paused, "paused"),
        ] {
            self.show_banner(status);
            write_png(WritePngRequest {
                view: &content,
                path: dir.join(format!("editor-banner-{name}.png")),
            });
        }
        self.sync_banner();
    }
}

fn keycap(key: Option<Key>) -> String {
    key.map(|key| key.keycap().to_string()).unwrap_or_default()
}

fn regular_font() -> Retained<NSFont> {
    NSFont::systemFontOfSize(NSFont::systemFontSize())
}

/// `[icon] Name [⚠]`
fn name_cell(row: &RowData) -> Retained<NSView> {
    let mtm = mtm();
    let cell = NSTableCellView::initWithFrame(NSTableCellView::alloc(mtm), NSRect::ZERO);
    let color = if row.enabled {
        NSColor::labelColor()
    } else {
        NSColor::tertiaryLabelColor()
    };
    let name = label(LabelRequest {
        text: &row.name,
        font: regular_font(),
        color,
    });
    name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    name.setContentCompressionResistancePriority_forOrientation(
        NSLayoutPriorityDefaultLow,
        NSLayoutConstraintOrientation::Horizontal,
    );

    let icon: Retained<NSView> = match (&row.icon, row.icon.image()) {
        (_, Some(image)) => {
            let view = NSImageView::imageViewWithImage(&image, mtm);
            view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            if !row.enabled {
                view.setAlphaValue(0.45);
            }
            Retained::into_super(Retained::into_super(view))
        }
        (IconSpec::Emoji(emoji), None) => {
            let view = label(LabelRequest {
                text: emoji,
                font: NSFont::systemFontOfSize(13.0),
                color: NSColor::labelColor(),
            });
            view.setAlignment(NSTextAlignment::Center);
            Retained::into_super(Retained::into_super(view))
        }
        (_, None) => NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO),
    };
    fix_size(FixSizeRequest {
        view: &icon,
        side: 22.0,
    });

    let mut views: Vec<&NSView> = vec![&icon, &name];
    let warning = row.problem.as_deref().and_then(|problem| {
        let image = icons::symbol("exclamationmark.triangle.fill")?;
        let view = NSImageView::imageViewWithImage(&image, mtm);
        view.setContentTintColor(Some(&NSColor::systemOrangeColor()));
        view.setToolTip(Some(&ns(problem)));
        Some(view)
    });
    if let Some(warning) = &warning {
        views.push(warning);
    }
    let content = stack(StackRequest {
        views: &views,
        orientation: NSUserInterfaceLayoutOrientation::Horizontal,
        spacing: 8.0,
    });
    cell.addSubview(&content);
    content.setTranslatesAutoresizingMaskIntoConstraints(false);
    activate(&[
        content
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 2.0),
        cell.trailingAnchor()
            .constraintGreaterThanOrEqualToAnchor(&content.trailingAnchor()),
        content
            .centerYAnchor()
            .constraintEqualToAnchor(&cell.centerYAnchor()),
    ]);
    // SAFETY: `name` is a subview of the cell, which is what `textField`
    // is documented to reference.
    unsafe { cell.setTextField(Some(&name)) };
    if let Some(problem) = &row.problem {
        cell.setToolTip(Some(&ns(problem)));
    }
    Retained::into_super(cell)
}

/// The key, drawn as a key cap; a dash when the entry has none.
fn key_cell(row: &RowData) -> Retained<NSView> {
    let (text, color) = match (row.key, row.enabled) {
        (Some(key), true) if row.problem.is_some() => {
            (key.keycap().to_string(), NSColor::systemOrangeColor())
        }
        (Some(key), true) => (key.keycap().to_string(), NSColor::labelColor()),
        (Some(key), false) => (key.keycap().to_string(), NSColor::tertiaryLabelColor()),
        (None, _) => ("–".to_owned(), NSColor::systemOrangeColor()),
    };
    let badge = keycap_badge(KeycapBadgeRequest {
        text: &text,
        side: 24.0,
        font_size: 13.0,
        color,
    });
    if !row.enabled {
        badge.setAlphaValue(0.6);
    }
    middle_cell(&badge)
}

/// What the shortcut opens or runs, in grey.
fn action_cell(row: &RowData) -> Retained<NSView> {
    let color = if row.enabled {
        NSColor::secondaryLabelColor()
    } else {
        NSColor::tertiaryLabelColor()
    };
    let view = label(LabelRequest {
        text: &row.detail,
        font: NSFont::systemFontOfSize(NSFont::smallSystemFontSize()),
        color,
    });
    view.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    view.setToolTip(Some(&ns(&row.detail)));
    centered_cell(&view)
}

struct EnabledCellRequest<'a> {
    row: &'a RowData,
    target: &'a AnyObject,
}

/// The inline on/off switch.
fn enabled_cell(req: EnabledCellRequest<'_>) -> Retained<NSView> {
    let EnabledCellRequest { row, target } = req;
    let switch = NSSwitch::initWithFrame(NSSwitch::alloc(mtm()), NSRect::ZERO);
    switch.setControlSize(NSControlSize::Small);
    switch.setState(if row.enabled {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    // SAFETY: `target` is the controller, which implements `toggleEnabled:`
    // with the standard action signature and outlives the list's cells.
    unsafe {
        switch.setTarget(Some(target));
        switch.setAction(Some(sel!(toggleEnabled:)));
    }
    switch.setToolTip(Some(&ns(
        "Turn a shortcut off to keep it in the list without using its key.",
    )));
    middle_cell(&switch)
}

/// Wraps a label so it is vertically centred and fills the cell's width.
fn centered_cell(view: &NSTextField) -> Retained<NSView> {
    let cell = NSView::initWithFrame(NSView::alloc(mtm()), NSRect::ZERO);
    cell.addSubview(view);
    view.setTranslatesAutoresizingMaskIntoConstraints(false);
    view.setContentCompressionResistancePriority_forOrientation(
        NSLayoutPriorityDefaultLow,
        NSLayoutConstraintOrientation::Horizontal,
    );
    activate(&[
        view.leadingAnchor()
            .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 2.0),
        cell.trailingAnchor()
            .constraintEqualToAnchor_constant(&view.trailingAnchor(), 2.0),
        view.centerYAnchor()
            .constraintEqualToAnchor(&cell.centerYAnchor()),
    ]);
    cell
}

fn activate(constraints: &[Retained<NSLayoutConstraint>]) {
    NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(constraints));
}

struct ColumnRequest<'a> {
    identifier: &'a str,
    title: &'a str,
    width: f64,
    flexible: bool,
}

fn column(req: ColumnRequest<'_>) -> Retained<NSTableColumn> {
    let column =
        NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm()), &ns(req.identifier));
    column.setTitle(&ns(req.title));
    column.setWidth(req.width);
    if req.flexible {
        column.setMinWidth(120.0);
        column.setResizingMask(
            NSTableColumnResizingOptions::AutoresizingMask
                | NSTableColumnResizingOptions::UserResizingMask,
        );
    } else {
        column.setMinWidth(req.width);
        column.setMaxWidth(req.width);
        column.setResizingMask(NSTableColumnResizingOptions::NoResizing);
    }
    column
}

struct FormRowRequest<'a> {
    title: &'a str,
    control: &'a NSView,
}

/// A caption above a control, as one inspector row. Returns the row and the
/// caption (some captions change with the entry type).
fn form_row(req: FormRowRequest<'_>) -> (Retained<NSView>, Retained<NSTextField>) {
    let title = caption(req.title);
    let row = stack(StackRequest {
        views: &[&title, req.control],
        orientation: NSUserInterfaceLayoutOrientation::Vertical,
        spacing: 3.0,
    });
    req.control
        .widthAnchor()
        .constraintEqualToAnchor(&row.widthAnchor())
        .setActive(true);
    (Retained::into_super(row), title)
}

/// A read-only value that truncates in the middle (for paths).
fn value_label() -> Retained<NSTextField> {
    let value = label(LabelRequest {
        text: "",
        font: regular_font(),
        color: NSColor::labelColor(),
    });
    value.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    value.setContentCompressionResistancePriority_forOrientation(
        NSLayoutPriorityDefaultLow - 10.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    value.setContentHuggingPriority_forOrientation(
        NSLayoutPriorityDefaultLow - 10.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    value
}

struct FormRequest<'a> {
    controller: &'a EditorController,
}

fn build_form(req: FormRequest<'_>) -> (Form, Retained<NSView>) {
    let controller = req.controller;
    let target: &AnyObject = controller;
    let text_delegate: &ProtocolObject<dyn NSTextFieldDelegate> =
        ProtocolObject::from_ref(controller);
    let mtm = mtm();
    let field = |placeholder: &str, tag: isize| {
        text_field(TextFieldRequest {
            placeholder,
            tag,
            delegate: text_delegate,
        })
    };
    let act = |title: &str, action| {
        button(ButtonRequest {
            title,
            target,
            action,
        })
    };
    let hstack = |views: &[&NSView]| {
        stack(StackRequest {
            views,
            orientation: NSUserInterfaceLayoutOrientation::Horizontal,
            spacing: 6.0,
        })
    };
    // SAFETY: reading immutable AppKit constants.
    let (semibold, regular) = unsafe { (NSFontWeightSemibold, NSFontWeightRegular) };

    // Header: icon and entry type.
    let kind_icon = NSImageView::initWithFrame(NSImageView::alloc(mtm), NSRect::ZERO);
    kind_icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    fix_size(FixSizeRequest {
        view: &kind_icon,
        side: 32.0,
    });
    let kind = label(LabelRequest {
        text: "",
        font: NSFont::systemFontOfSize_weight(15.0, semibold),
        color: NSColor::labelColor(),
    });
    let header = hstack(&[&kind_icon, &kind]);

    let name = field("Name", TAG_NAME);
    let (name_row, _) = form_row(FormRowRequest {
        title: "Name",
        control: &name,
    });

    let key = field("–", TAG_KEY);
    key.setAlignment(NSTextAlignment::Center);
    key.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
        14.0, semibold,
    )));
    key.widthAnchor()
        .constraintEqualToConstant(44.0)
        .setActive(true);
    let key_prefix = label(LabelRequest {
        text: "Right ⌘  +",
        font: regular_font(),
        color: NSColor::labelColor(),
    });
    let key_line = hstack(&[&key_prefix, &key]);
    let key_title = caption("Shortcut key");
    let key_hint = caption("Click the box and type a letter, number or symbol.");
    let problem = NSTextField::wrappingLabelWithString(&ns(""), mtm);
    problem.setFont(Some(&NSFont::systemFontOfSize(
        NSFont::smallSystemFontSize(),
    )));
    problem.setTextColor(Some(&NSColor::systemOrangeColor()));
    problem.setSelectable(false);
    let key_row = stack(StackRequest {
        views: &[&key_title, &key_line, &key_hint, &problem],
        orientation: NSUserInterfaceLayoutOrientation::Vertical,
        spacing: 3.0,
    });

    let icon = field("An emoji, or an SF Symbol name", TAG_ICON);
    let (icon_row, _) = form_row(FormRowRequest {
        title: "Custom icon (optional)",
        control: &icon,
    });

    let path = value_label();
    let path_line = hstack(&[&path, &act("Choose…", sel!(chooseTargetPath:))]);
    let (path_row, path_title) = form_row(FormRowRequest {
        title: "Application",
        control: &path_line,
    });

    let open_with = value_label();
    let open_with_line = hstack(&[
        &open_with,
        &act("Choose…", sel!(chooseOpenWith:)),
        &act("Default", sel!(clearOpenWith:)),
    ]);
    let (open_with_row, _) = form_row(FormRowRequest {
        title: "Open with",
        control: &open_with_line,
    });

    let mut repress_titles = vec!["Default"];
    repress_titles.extend(RepressAction::ALL.iter().map(|action| action.label()));
    let repress = popup(PopupRequest {
        titles: &repress_titles,
        target,
        action: sel!(repressChanged:),
    });
    let (repress_row, _) = form_row(FormRowRequest {
        title: "If the app is already in front",
        control: &repress,
    });

    let script_scroll = NSTextView::scrollableTextView(mtm);
    script_scroll.setBorderType(NSBorderType::BezelBorder);
    script_scroll
        .heightAnchor()
        .constraintEqualToConstant(130.0)
        .setActive(true);
    let script = script_scroll
        .documentView()
        .and_then(|view| view.downcast::<NSTextView>().ok())
        .expect("scrollableTextView has an NSTextView as its document view");
    script.setRichText(false);
    script.setAllowsUndo(true);
    script.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(
        12.0, regular,
    )));
    script.setAutomaticQuoteSubstitutionEnabled(false);
    script.setAutomaticDashSubstitutionEnabled(false);
    script.setAutomaticTextReplacementEnabled(false);
    script.setAutomaticSpellingCorrectionEnabled(false);
    script.setDelegate(Some(ProtocolObject::from_ref(controller)));
    let (script_row, _) = form_row(FormRowRequest {
        title: "Script",
        control: &script_scroll,
    });

    let script_file = value_label();
    let use_inline = act("Edit Inline", sel!(useInlineScript:));
    let script_file_line = hstack(&[
        &script_file,
        &act("Use File…", sel!(chooseScriptFile:)),
        &use_inline,
    ]);
    let (script_file_row, _) = form_row(FormRowRequest {
        title: "Source",
        control: &script_file_line,
    });

    let mode_titles: Vec<&str> = ShellMode::ALL.iter().map(|mode| mode.label()).collect();
    let mode = popup(PopupRequest {
        titles: &mode_titles,
        target,
        action: sel!(shellModeChanged:),
    });
    let (mode_row, _) = form_row(FormRowRequest {
        title: "When the script fails",
        control: &mode,
    });

    let workdir = field("~ (home folder)", TAG_WORKDIR);
    let (workdir_row, _) = form_row(FormRowRequest {
        title: "Run in folder",
        control: &workdir,
    });

    let url = field("https://example.com", TAG_URL);
    let (url_row, _) = form_row(FormRowRequest {
        title: "Address",
        control: &url,
    });

    let note = NSTextField::wrappingLabelWithString(&ns(""), mtm);
    note.setFont(Some(&NSFont::systemFontOfSize(
        NSFont::smallSystemFontSize(),
    )));
    note.setTextColor(Some(&NSColor::secondaryLabelColor()));
    note.setSelectable(false);

    let rows: [&NSView; 13] = [
        &header,
        &name_row,
        &key_row,
        &icon_row,
        &path_row,
        &open_with_row,
        &repress_row,
        &script_file_row,
        &script_row,
        &mode_row,
        &workdir_row,
        &url_row,
        &note,
    ];
    let body = stack(StackRequest {
        views: &rows,
        orientation: NSUserInterfaceLayoutOrientation::Vertical,
        spacing: 12.0,
    });
    for row in rows {
        row.widthAnchor()
            .constraintEqualToAnchor(&body.widthAnchor())
            .setActive(true);
    }

    let placeholder = NSTextField::wrappingLabelWithString(
        &ns("Select a shortcut on the left to change it."),
        mtm,
    );
    placeholder.setTextColor(Some(&NSColor::secondaryLabelColor()));
    placeholder.setAlignment(NSTextAlignment::Center);
    placeholder.setSelectable(false);

    let inspector = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
    inspector.addSubview(&body);
    inspector.addSubview(&placeholder);
    body.setTranslatesAutoresizingMaskIntoConstraints(false);
    placeholder.setTranslatesAutoresizingMaskIntoConstraints(false);
    activate(&[
        body.topAnchor()
            .constraintEqualToAnchor(&inspector.topAnchor()),
        body.leadingAnchor()
            .constraintEqualToAnchor(&inspector.leadingAnchor()),
        body.trailingAnchor()
            .constraintEqualToAnchor(&inspector.trailingAnchor()),
        placeholder
            .centerYAnchor()
            .constraintEqualToAnchor(&inspector.centerYAnchor()),
        placeholder
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&inspector.leadingAnchor(), 20.0),
        inspector
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&placeholder.trailingAnchor(), 20.0),
    ]);

    let form = Form {
        placeholder,
        body,
        kind_icon,
        kind,
        name,
        key,
        problem,
        icon,
        path_row,
        path_title,
        path,
        open_with_row,
        open_with,
        repress_row,
        repress,
        script_row,
        script,
        script_file_row,
        script_file,
        use_inline,
        mode_row,
        mode,
        workdir_row,
        workdir,
        url_row,
        url,
        note,
    };
    (form, inspector)
}

struct AddMenuRequest<'a> {
    controller: &'a EditorController,
}

/// The pull-down "Add" button under the outline.
fn build_add_button(req: AddMenuRequest<'_>) -> Retained<NSPopUpButton> {
    let controller = req.controller;
    let target: &AnyObject = controller;
    let mtm = mtm();
    let item = |title: &str, action| {
        action_item(ActionItemRequest {
            title,
            action,
            target,
        })
    };

    let menu = NSMenu::new(mtm);
    // A pull-down button shows its first item as its title.
    menu.addItem(&item("Add Shortcut", None));

    let applications = NSMenu::new(mtm);
    applications.setDelegate(Some(ProtocolObject::from_ref(controller)));
    // A placeholder keeps the submenu arrow enabled before the first fill.
    applications.addItem(&item("Loading…", None));
    let application = item("Application", None);
    application.setSubmenu(Some(&applications));
    menu.addItem(&application);
    menu.addItem(&item("File or Folder…", Some(sel!(chooseFile:))));
    for (index, kind) in BlankKind::ALL.iter().enumerate() {
        if *kind == BlankKind::Subpalette {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        let entry = item(kind.menu_title(), Some(sel!(addBlank:)));
        entry.setTag(TAG_BLANK_BASE + isize::try_from(index).unwrap_or(0));
        menu.addItem(&entry);
    }

    let add = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), NSRect::ZERO, true);
    add.setMenu(Some(&menu));
    add
}

fn build_ui() -> Ui {
    let mtm = mtm();
    let controller = EditorController::new();
    let target: &AnyObject = &controller;

    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(940.0, 620.0));
    // SAFETY: `setReleasedWhenClosed(false)` right below keeps the window
    // alive for as long as `Ui` retains it.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: see above.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&ns("RightMand"));
    window.setContentMinSize(NSSize::new(860.0, 560.0));
    window.center();
    window.setFrameAutosaveName(&ns("RightMandEditor"));
    window.setDelegate(Some(ProtocolObject::from_ref(&*controller)));

    // The list.
    let outline: Retained<NSOutlineView> = Retained::into_super(ShortcutList::new());
    outline.addTableColumn(&column(ColumnRequest {
        identifier: COLUMN_KEY,
        title: "Key",
        width: 46.0,
        flexible: false,
    }));
    let name_column = column(ColumnRequest {
        identifier: COLUMN_NAME,
        title: "Shortcut",
        width: 210.0,
        flexible: true,
    });
    outline.addTableColumn(&name_column);
    outline.addTableColumn(&column(ColumnRequest {
        identifier: COLUMN_ACTION,
        title: "Opens",
        width: 220.0,
        flexible: true,
    }));
    outline.addTableColumn(&column(ColumnRequest {
        identifier: COLUMN_ENABLED,
        title: "On",
        width: 50.0,
        flexible: false,
    }));
    outline.setRowHeight(ROW_HEIGHT);
    outline.setStyle(NSTableViewStyle::Inset);
    outline.setAllowsMultipleSelection(false);
    outline.setColumnAutoresizingStyle(
        NSTableViewColumnAutoresizingStyle::UniformColumnAutoresizingStyle,
    );
    outline.setDraggingSourceOperationMask_forLocal(NSDragOperation::Move, true);
    // SAFETY: reading an immutable AppKit constant.
    let file_url_type = unsafe { NSPasteboardTypeFileURL };
    outline.registerForDraggedTypes(&NSArray::from_retained_slice(&[
        ns(ENTRY_DRAG_TYPE),
        file_url_type.retain(),
    ]));
    // SAFETY: the controller implements both protocols and is retained by
    // `Ui` for as long as the outline view exists; the column belongs to
    // this outline view.
    unsafe {
        outline.setOutlineTableColumn(Some(&name_column));
        outline.setDataSource(Some(ProtocolObject::from_ref(&*controller)));
        outline.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    }
    let row_menu = build_row_menu(RowMenuRequest {
        controller: &controller,
        outline: &outline,
    });
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), NSRect::ZERO);
    scroll.setDocumentView(Some(&outline));
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setBorderType(NSBorderType::BezelBorder);

    // Bar under the outline.
    let add = build_add_button(AddMenuRequest {
        controller: &controller,
    });
    let remove = button(ButtonRequest {
        title: "Remove",
        target,
        action: sel!(removeEntry:),
    });
    let duplicate = button(ButtonRequest {
        title: "Duplicate",
        target,
        action: sel!(duplicateEntry:),
    });
    let issues = caption("");
    issues.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    issues.setContentCompressionResistancePriority_forOrientation(
        NSLayoutPriorityDefaultLow,
        NSLayoutConstraintOrientation::Horizontal,
    );
    let bar = stack(StackRequest {
        views: &[&add, &remove, &duplicate, &issues],
        orientation: NSUserInterfaceLayoutOrientation::Horizontal,
        spacing: 8.0,
    });
    bar.setAlignment(NSLayoutAttribute::CenterY);

    // Inspector.
    let (form, inspector) = build_form(FormRequest {
        controller: &controller,
    });

    // Shown in place of the list until the first shortcut exists.
    let empty = build_empty_state(EmptyStateRequest { target });
    empty.registerForDraggedTypes(&NSArray::from_retained_slice(&[file_url_type.retain()]));

    let intro = label(LabelRequest {
        text: "Hold the Right ⌘ key and press a shortcut's key to use it.",
        font: regular_font(),
        color: NSColor::secondaryLabelColor(),
    });

    // Shortcuts tab layout.
    let shortcuts = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
    for view in [&*intro as &NSView, &scroll, &empty, &bar, &inspector] {
        shortcuts.addSubview(view);
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
    }
    activate(&[
        intro
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&shortcuts.leadingAnchor(), MARGIN + 2.0),
        intro
            .topAnchor()
            .constraintEqualToAnchor_constant(&shortcuts.topAnchor(), MARGIN),
        scroll
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&shortcuts.leadingAnchor(), MARGIN),
        scroll
            .topAnchor()
            .constraintEqualToAnchor_constant(&intro.bottomAnchor(), 10.0),
        empty
            .leadingAnchor()
            .constraintEqualToAnchor(&scroll.leadingAnchor()),
        empty
            .trailingAnchor()
            .constraintEqualToAnchor(&scroll.trailingAnchor()),
        empty
            .topAnchor()
            .constraintEqualToAnchor(&scroll.topAnchor()),
        empty
            .bottomAnchor()
            .constraintEqualToAnchor(&scroll.bottomAnchor()),
        bar.topAnchor()
            .constraintEqualToAnchor_constant(&scroll.bottomAnchor(), 10.0),
        bar.leadingAnchor()
            .constraintEqualToAnchor(&scroll.leadingAnchor()),
        scroll
            .trailingAnchor()
            .constraintGreaterThanOrEqualToAnchor(&bar.trailingAnchor()),
        shortcuts
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&bar.bottomAnchor(), MARGIN),
        inspector
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&scroll.trailingAnchor(), MARGIN + 4.0),
        inspector
            .topAnchor()
            .constraintEqualToAnchor(&scroll.topAnchor()),
        shortcuts
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&inspector.trailingAnchor(), MARGIN + 4.0),
        shortcuts
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&inspector.bottomAnchor(), MARGIN),
        inspector
            .widthAnchor()
            .constraintEqualToConstant(INSPECTOR_WIDTH),
    ]);

    // Settings tab.
    let general = GeneralPane::build(general::BuildRequest {
        target,
        text_delegate: ProtocolObject::from_ref(&*controller),
    });

    // Tabs, in `EditorTab` order.
    let tabs = NSTabView::initWithFrame(NSTabView::alloc(mtm), frame);
    for (title, view) in [("Shortcuts", &*shortcuts), ("Settings", general.view())] {
        // SAFETY: a nil identifier is allowed.
        let item = unsafe { NSTabViewItem::initWithIdentifier(NSTabViewItem::alloc(), None) };
        item.setLabel(&ns(title));
        item.setView(Some(view));
        tabs.addTabViewItem(&item);
    }

    // The banner sits above the tabs and takes no room while hidden.
    let banner = build_banner(BannerRequest { target });
    let column = stack(StackRequest {
        views: &[&banner.view, &tabs],
        orientation: NSUserInterfaceLayoutOrientation::Vertical,
        spacing: 8.0,
    });
    column.setDistribution(NSStackViewDistribution::Fill);
    for view in [&*banner.view as &NSView, &tabs] {
        view.widthAnchor()
            .constraintEqualToAnchor(&column.widthAnchor())
            .setActive(true);
    }
    let content = NSView::initWithFrame(NSView::alloc(mtm), frame);
    content.addSubview(&column);
    pin(PinRequest {
        view: &column,
        to: &content,
        insets: uniform_insets(10.0),
    });
    window.setContentView(Some(&content));

    Ui {
        controller,
        tabs,
        window,
        banner,
        outline,
        scroll,
        empty,
        row_menu,
        remove,
        duplicate,
        issues,
        form,
        general,
    }
}

/// Centres a view in a list cell, at its own size.
fn middle_cell(view: &NSView) -> Retained<NSView> {
    let cell = NSView::initWithFrame(NSView::alloc(mtm()), NSRect::ZERO);
    cell.addSubview(view);
    view.setTranslatesAutoresizingMaskIntoConstraints(false);
    activate(&[
        view.centerXAnchor()
            .constraintEqualToAnchor(&cell.centerXAnchor()),
        view.centerYAnchor()
            .constraintEqualToAnchor(&cell.centerYAnchor()),
    ]);
    cell
}

struct ActionItemRequest<'a> {
    title: &'a str,
    action: Option<objc2::runtime::Sel>,
    target: &'a AnyObject,
}

/// A menu item that sends `action` to `target`.
fn action_item(req: ActionItemRequest<'_>) -> Retained<NSMenuItem> {
    // SAFETY: callers pass a selector that `target` implements with the
    // standard action signature; the target (the window's controller)
    // outlives every menu in the window.
    unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm()),
            &ns(req.title),
            req.action,
            &ns(""),
        );
        item.setTarget(Some(req.target));
        item
    }
}

struct RowMenuRequest<'a> {
    controller: &'a EditorController,
    outline: &'a NSOutlineView,
}

/// The list's right-click menu.
fn build_row_menu(req: RowMenuRequest<'_>) -> RowMenu {
    let RowMenuRequest {
        controller,
        outline,
    } = req;
    let target: &AnyObject = controller;
    let item = |title: &str, action| {
        action_item(ActionItemRequest {
            title,
            action: Some(action),
            target,
        })
    };
    let row_menu = RowMenu {
        toggle: item("Turn Off", sel!(toggleSelectedEnabled:)),
        duplicate: item("Duplicate", sel!(duplicateEntry:)),
        remove: item("Remove", sel!(removeEntry:)),
    };
    let mtm = mtm();
    let menu = NSMenu::new(mtm);
    menu.setTitle(&ns(ROW_MENU_TITLE));
    menu.setAutoenablesItems(false);
    menu.addItem(&row_menu.toggle);
    menu.addItem(&row_menu.duplicate);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&row_menu.remove);
    menu.setDelegate(Some(ProtocolObject::from_ref(controller)));
    // SAFETY: the view retains the menu, whose items target the controller
    // that outlives the view.
    unsafe { outline.setMenu(Some(&menu)) };
    row_menu
}

struct EmptyStateRequest<'a> {
    target: &'a AnyObject,
}

/// The welcome screen shown while there are no shortcuts: what RightMand
/// does, and one obvious button to get started.
fn build_empty_state(req: EmptyStateRequest<'_>) -> Retained<DropZone> {
    let mtm = mtm();
    // SAFETY: reading an immutable AppKit constant.
    let (semibold, regular) = unsafe { (NSFontWeightSemibold, NSFontWeightRegular) };

    let glyph = NSImageView::initWithFrame(NSImageView::alloc(mtm), NSRect::ZERO);
    let symbol = icons::symbol("command.square").and_then(|image| {
        let large = NSImageSymbolConfiguration::configurationWithPointSize_weight(44.0, regular);
        image.imageWithSymbolConfiguration(&large)
    });
    glyph.setImage(symbol.as_deref());
    glyph.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));

    let title = label(LabelRequest {
        text: "No shortcuts yet",
        font: NSFont::systemFontOfSize_weight(18.0, semibold),
        color: NSColor::labelColor(),
    });
    let body = NSTextField::wrappingLabelWithString(
        &ns(
            "Add an app and give it a key. After that, hold the Right ⌘ key and press \
             that key to jump straight to the app.",
        ),
        mtm,
    );
    body.setTextColor(Some(&NSColor::secondaryLabelColor()));
    body.setAlignment(NSTextAlignment::Center);
    body.setSelectable(false);
    body.widthAnchor()
        .constraintLessThanOrEqualToConstant(340.0)
        .setActive(true);

    let add = button(ButtonRequest {
        title: "Add an Application…",
        target: req.target,
        action: sel!(showApplicationMenu:),
    });
    add.setControlSize(NSControlSize::Large);
    add.setBezelColor(Some(&NSColor::controlAccentColor()));
    let hint = caption("You can also drag apps, files or folders here from Finder.");

    let content = stack(StackRequest {
        views: &[&glyph, &title, &body, &add, &hint],
        orientation: NSUserInterfaceLayoutOrientation::Vertical,
        spacing: 10.0,
    });
    content.setAlignment(NSLayoutAttribute::CenterX);
    content.setCustomSpacing_afterView(16.0, &body);

    // A rounded panel, so the screen reads as the place where the list
    // will be.
    let panel = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
    panel.setBoxType(NSBoxType::Custom);
    panel.setTitlePosition(NSTitlePosition::NoTitle);
    panel.setFillColor(&NSColor::controlBackgroundColor());
    panel.setBorderColor(&NSColor::separatorColor());
    panel.setBorderWidth(1.0);
    panel.setCornerRadius(10.0);

    let zone = DropZone::new();
    zone.addSubview(&panel);
    pin(PinRequest {
        view: &panel,
        to: &zone,
        insets: uniform_insets(0.0),
    });
    zone.addSubview(&content);
    content.setTranslatesAutoresizingMaskIntoConstraints(false);
    activate(&[
        content
            .centerXAnchor()
            .constraintEqualToAnchor(&zone.centerXAnchor()),
        content
            .centerYAnchor()
            .constraintEqualToAnchor(&zone.centerYAnchor()),
    ]);
    zone
}

struct BannerRequest<'a> {
    target: &'a AnyObject,
}

/// The warning strip above the tabs. Its text and button are filled in by
/// `Editor::show_banner`.
fn build_banner(req: BannerRequest<'_>) -> Banner {
    let mtm = mtm();
    let icon = NSImageView::initWithFrame(NSImageView::alloc(mtm), NSRect::ZERO);
    icon.setImage(icons::symbol("exclamationmark.triangle.fill").as_deref());
    icon.setContentTintColor(Some(&NSColor::systemOrangeColor()));
    fix_size(FixSizeRequest {
        view: &icon,
        side: 20.0,
    });

    let text = NSTextField::wrappingLabelWithString(&ns(""), mtm);
    text.setTextColor(Some(&NSColor::labelColor()));
    text.setSelectable(false);
    text.setContentCompressionResistancePriority_forOrientation(
        NSLayoutPriorityDefaultLow,
        NSLayoutConstraintOrientation::Horizontal,
    );

    // The action is set together with the title; see `show_banner`.
    let action = button(ButtonRequest {
        title: "",
        target: req.target,
        action: sel!(openAccessibilitySettings:),
    });

    let row = stack(StackRequest {
        views: &[&icon, &text, &action],
        orientation: NSUserInterfaceLayoutOrientation::Horizontal,
        spacing: 10.0,
    });

    let view = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::ZERO);
    view.setBoxType(NSBoxType::Custom);
    view.setTitlePosition(NSTitlePosition::NoTitle);
    view.setFillColor(&NSColor::systemOrangeColor().colorWithAlphaComponent(0.16));
    view.setBorderColor(&NSColor::systemOrangeColor().colorWithAlphaComponent(0.45));
    view.setBorderWidth(1.0);
    view.setCornerRadius(8.0);
    view.addSubview(&row);
    pin(PinRequest {
        view: &row,
        to: &view,
        insets: uniform_insets(10.0),
    });
    view.setHidden(true);

    Banner {
        view,
        text,
        button: action,
    }
}
