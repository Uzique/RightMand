//! The application picker: a sheet with a search field over a list of the
//! running and installed applications.
//!
//! Typing narrows the list, the arrow keys move through it without leaving
//! the search field, Return adds the highlighted application and Esc
//! cancels. What the list contains and how it is searched is decided by
//! pure functions in [`super::editor_model`]; this file only shows it.

use std::cell::{OnceCell, RefCell};
use std::fmt;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, MainThreadOnly, Message};
use objc2_app_kit::{
    NSBackingStoreType, NSBeep, NSBorderType, NSButton, NSColor, NSControl,
    NSControlTextEditingDelegate, NSFont, NSFontWeightSemibold, NSImageScaling, NSImageView,
    NSLayoutConstraint, NSLayoutConstraintOrientation, NSLayoutPriorityDefaultLow, NSLineBreakMode,
    NSResponder, NSScrollView, NSSearchField, NSTableCellView, NSTableColumn,
    NSTableColumnResizingOptions, NSTableRowView, NSTableView, NSTableViewColumnAutoresizingStyle,
    NSTableViewDataSource, NSTableViewDelegate, NSTableViewStyle, NSTextField, NSTextFieldDelegate,
    NSTextView, NSUserInterfaceLayoutOrientation, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSArray, NSIndexSet, NSInteger, NSNotification, NSPoint, NSRect, NSSize};

use super::editor_model::{
    filter_apps, picker_apps, FilterAppsRequest, PickerApp, PickerAppsRequest,
};
use super::{
    button, caption, fix_size, icons, label, mtm, ns, stack, ButtonRequest, FixSizeRequest,
    LabelRequest, StackRequest,
};
use crate::app::App;
use crate::macos::apps;

const SHEET_SIZE: NSSize = NSSize::new(440.0, 500.0);
const MARGIN: f64 = 20.0;
const ROW_HEIGHT: f64 = 32.0;

fn picker() -> &'static AppPicker {
    App::shared().editor().picker()
}

/// How the sheet was dismissed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picked {
    /// An application from the list.
    Application(PathBuf),
    /// "Browse…": the user wants to find the application in a file dialog.
    Browse,
}

/// What a button or key asks the sheet to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finish {
    Add,
    Browse,
    Cancel,
}

define_class!(
    // SAFETY:
    // - `NSObject` has no subclassing requirements.
    // - `PickerController` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RightMandPickerController"]
    struct PickerController;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for PickerController {}

    // SAFETY: the method signature matches the protocol's.
    unsafe impl NSTableViewDataSource for PickerController {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _table: &NSTableView) -> NSInteger {
            picker().row_count()
        }
    }

    // SAFETY: the method signatures match the protocol's.
    unsafe impl NSTableViewDelegate for PickerController {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for_row(
            &self,
            _table: &NSTableView,
            _column: Option<&NSTableColumn>,
            row: NSInteger,
        ) -> Option<Retained<NSView>> {
            picker().row_view(row)
        }

        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view_for_row(
            &self,
            _table: &NSTableView,
            _row: NSInteger,
        ) -> Option<Retained<NSTableRowView>> {
            Some(Retained::into_super(PickerRow::new()))
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_did_change(&self, _notification: &NSNotification) {
            picker().sync_add_button();
        }
    }

    // SAFETY: the method signatures match the protocol's.
    unsafe impl NSControlTextEditingDelegate for PickerController {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, _notification: &NSNotification) {
            picker().filter();
        }

        /// Lets the arrow keys, Return and Esc drive the list while the
        /// insertion point stays in the search field.
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _control: &NSControl, _text_view: &NSTextView, command: Sel) -> bool {
            picker().search_command(command)
        }
    }

    // SAFETY: `NSTextFieldDelegate` adds no required methods.
    unsafe impl NSTextFieldDelegate for PickerController {}

    // SAFETY: every method below has the `(id sender)` action signature.
    impl PickerController {
        #[unsafe(method(pickerAdd:))]
        fn add(&self, _sender: Option<&AnyObject>) {
            picker().finish(Finish::Add);
        }

        #[unsafe(method(pickerBrowse:))]
        fn browse(&self, _sender: Option<&AnyObject>) {
            picker().finish(Finish::Browse);
        }

        #[unsafe(method(pickerCancel:))]
        fn cancel(&self, _sender: Option<&AnyObject>) {
            picker().finish(Finish::Cancel);
        }
    }
);

impl PickerController {
    fn new() -> Retained<PickerController> {
        let this = PickerController::alloc(mtm()).set_ivars(());
        // SAFETY: `NSObject`'s `init` takes no arguments and returns `self`.
        unsafe { msg_send![super(this), init] }
    }
}

define_class!(
    // SAFETY:
    // - `NSTableRowView` may be subclassed; `isEmphasized` is a documented
    //   override point that need not call `super`.
    // - `PickerRow` does not implement `Drop`.
    #[unsafe(super(NSTableRowView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RightMandPickerRow"]
    struct PickerRow;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for PickerRow {}

    // SAFETY: the override has the signature `NSTableRowView` declares.
    impl PickerRow {
        /// The keyboard focus stays in the search field, which would leave
        /// the highlighted row in the faint "inactive" grey. The highlight
        /// is where Return lands, so it is always drawn in full colour.
        #[unsafe(method(isEmphasized))]
        fn is_emphasized(&self) -> bool {
            true
        }
    }
);

impl PickerRow {
    fn new() -> Retained<PickerRow> {
        let this = PickerRow::alloc(mtm()).set_ivars(());
        // SAFETY: the designated initialiser of `NSView`, called on a fresh
        // allocation.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}

/// The sheet's views.
struct Ui {
    /// Controls reference their target and delegate weakly; this keeps the
    /// controller alive for as long as the sheet exists.
    _controller: Retained<PickerController>,
    sheet: Retained<NSWindow>,
    search: Retained<NSSearchField>,
    table: Retained<NSTableView>,
    no_matches: Retained<NSTextField>,
    add: Retained<NSButton>,
}

/// The picker sheet and what it is listing.
pub struct AppPicker {
    ui: OnceCell<Ui>,
    /// Every application on offer, in list order.
    apps: RefCell<Vec<PickerApp>>,
    /// Indexes into `apps` of the rows that match the search.
    shown: RefCell<Vec<usize>>,
    /// The window the sheet is attached to while it is up.
    parent: RefCell<Option<Retained<NSWindow>>>,
}

impl fmt::Debug for AppPicker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppPicker")
            .field("open", &self.parent.borrow().is_some())
            .finish_non_exhaustive()
    }
}

impl AppPicker {
    /// A picker whose sheet is built on first use.
    pub fn new() -> AppPicker {
        AppPicker {
            ui: OnceCell::new(),
            apps: RefCell::new(Vec::new()),
            shown: RefCell::new(Vec::new()),
            parent: RefCell::new(None),
        }
    }

    /// Shows the sheet on `parent` with a fresh list of applications. The
    /// choice is reported to `Editor::picker_finished`.
    pub fn begin(&self, parent: &NSWindow) {
        if self.parent.borrow().is_some() {
            return;
        }
        let ui = self.ui.get_or_init(build_ui);
        self.load();
        parent.beginSheet_completionHandler(&ui.sheet, None);
        ui.sheet.makeFirstResponder(Some(&ui.search));
        *self.parent.borrow_mut() = Some(parent.retain());
    }

    /// Re-reads the applications and clears the search.
    fn load(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        *self.apps.borrow_mut() = picker_apps(PickerAppsRequest {
            running: &apps::running(),
            installed: &apps::installed(),
        });
        ui.search.setStringValue(&ns(""));
        self.filter();
    }

    fn row_count(&self) -> NSInteger {
        NSInteger::try_from(self.shown.borrow().len()).unwrap_or(0)
    }

    /// The application shown in a table row.
    fn app_at(&self, row: NSInteger) -> Option<PickerApp> {
        let index = *self.shown.borrow().get(usize::try_from(row).ok()?)?;
        self.apps.borrow().get(index).cloned()
    }

    /// `[icon] Name ……… Open`
    fn row_view(&self, row: NSInteger) -> Option<Retained<NSView>> {
        let app = self.app_at(row)?;
        let mtm = mtm();

        let icon = NSImageView::imageViewWithImage(&icons::file_icon(&app.path), mtm);
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        fix_size(FixSizeRequest {
            view: &icon,
            side: 24.0,
        });
        let name = label(LabelRequest {
            text: &app.name,
            font: NSFont::systemFontOfSize(NSFont::systemFontSize()),
            color: NSColor::labelColor(),
        });
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name.setContentCompressionResistancePriority_forOrientation(
            NSLayoutPriorityDefaultLow,
            NSLayoutConstraintOrientation::Horizontal,
        );
        // The name takes the spare width, pushing the note to the right.
        name.setContentHuggingPriority_forOrientation(
            NSLayoutPriorityDefaultLow - 1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let note = caption(if app.running { "Open" } else { "" });

        // The labels are direct subviews of a table cell view, which
        // passes the row's highlight state on to them so their text turns
        // light on a highlighted row.
        let cell = NSTableCellView::initWithFrame(NSTableCellView::alloc(mtm), NSRect::ZERO);
        cell.setToolTip(Some(&ns(&app.path.to_string_lossy())));
        for view in [&*icon as &NSView, &name, &note] {
            cell.addSubview(view);
            view.setTranslatesAutoresizingMaskIntoConstraints(false);
        }
        activate(&[
            icon.leadingAnchor()
                .constraintEqualToAnchor_constant(&cell.leadingAnchor(), 4.0),
            icon.centerYAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
            name.leadingAnchor()
                .constraintEqualToAnchor_constant(&icon.trailingAnchor(), 10.0),
            name.centerYAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
            note.leadingAnchor()
                .constraintEqualToAnchor_constant(&name.trailingAnchor(), 10.0),
            note.centerYAnchor()
                .constraintEqualToAnchor(&cell.centerYAnchor()),
            cell.trailingAnchor()
                .constraintEqualToAnchor_constant(&note.trailingAnchor(), 6.0),
        ]);
        // SAFETY: `name` and `icon` are subviews of the cell, which is what
        // these outlets are documented to reference.
        unsafe {
            cell.setTextField(Some(&name));
            cell.setImageView(Some(&icon));
        }
        Some(Retained::into_super(cell))
    }

    /// The search text changed: show the matching rows and highlight the
    /// best one, so Return adds it straight away.
    fn filter(&self) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let query = ui.search.stringValue().to_string();
        let shown = filter_apps(FilterAppsRequest {
            apps: &self.apps.borrow(),
            query: &query,
        });
        let any = !shown.is_empty();
        *self.shown.borrow_mut() = shown;
        ui.table.reloadData();
        ui.no_matches.setHidden(any);
        if any {
            self.select_row(0);
        }
        self.sync_add_button();
    }

    fn select_row(&self, row: usize) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        ui.table
            .selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(row), false);
        ui.table
            .scrollRowToVisible(NSInteger::try_from(row).unwrap_or(0));
    }

    /// Moves the highlight up (`-1`) or down (`1`), stopping at the ends.
    fn move_selection(&self, delta: isize) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let last = self.shown.borrow().len().checked_sub(1);
        let Some(last) = last else {
            return;
        };
        let target = ui.table.selectedRow().saturating_add(delta);
        self.select_row(usize::try_from(target).unwrap_or(0).min(last));
    }

    /// A key the search field does not type: arrows move the highlight,
    /// Return adds, Esc cancels. Anything else is left to the field.
    fn search_command(&self, command: Sel) -> bool {
        if command == sel!(moveDown:) {
            self.move_selection(1);
        } else if command == sel!(moveUp:) {
            self.move_selection(-1);
        } else if command == sel!(insertNewline:) {
            self.finish(Finish::Add);
        } else if command == sel!(cancelOperation:) {
            self.finish(Finish::Cancel);
        } else {
            return false;
        }
        true
    }

    fn sync_add_button(&self) {
        if let Some(ui) = self.ui.get() {
            ui.add.setEnabled(ui.table.selectedRow() >= 0);
        }
    }

    /// Closes the sheet and reports what was chosen.
    fn finish(&self, how: Finish) {
        let Some(ui) = self.ui.get() else {
            return;
        };
        let picked = match how {
            Finish::Add => match self.app_at(ui.table.selectedRow()) {
                Some(app) => Some(Picked::Application(app.path)),
                // Nothing matches the search: keep the sheet open.
                None => return NSBeep(),
            },
            Finish::Browse => Some(Picked::Browse),
            Finish::Cancel => None,
        };
        if let Some(parent) = self.parent.borrow_mut().take() {
            parent.endSheet(&ui.sheet);
        }
        if let Some(picked) = picked {
            App::shared().editor().picker_finished(picked);
        }
    }
}

impl Default for AppPicker {
    fn default() -> AppPicker {
        AppPicker::new()
    }
}

#[cfg(debug_assertions)]
impl AppPicker {
    /// Renders the open sheet, unfiltered and with a search typed in, to
    /// PNG files in `dir` (see `ui::snapshot`), then dismisses it.
    pub fn snapshot(&self, dir: &std::path::Path) {
        use super::snapshot::{write_png, WritePngRequest};

        let Some(ui) = self.ui.get() else {
            return;
        };
        let Some(content) = ui.sheet.contentView() else {
            return;
        };
        // Let the sheet finish sliding in, so it is drawn as the user sees
        // it (key window, highlighted row).
        objc2_foundation::NSRunLoop::currentRunLoop()
            .runUntilDate(&objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.8));
        for (query, name) in [("", "all"), ("s", "search"), ("zzzz", "no-match")] {
            ui.search.setStringValue(&ns(query));
            self.filter();
            write_png(WritePngRequest {
                view: &content,
                path: dir.join(format!("picker-{name}.png")),
            });
        }
        self.finish(Finish::Cancel);
    }
}

fn activate(constraints: &[Retained<NSLayoutConstraint>]) {
    NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(constraints));
}

fn build_ui() -> Ui {
    let mtm = mtm();
    let controller = PickerController::new();
    let target: &AnyObject = &controller;
    let act = |title: &str, action| {
        button(ButtonRequest {
            title,
            target,
            action,
        })
    };

    let frame = NSRect::new(NSPoint::new(0.0, 0.0), SHEET_SIZE);
    // SAFETY: `setReleasedWhenClosed(false)` right below keeps the window
    // alive for as long as `Ui` retains it.
    let sheet = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            true,
        )
    };
    // SAFETY: see above.
    unsafe { sheet.setReleasedWhenClosed(false) };

    // SAFETY: reading an immutable AppKit constant.
    let semibold = unsafe { NSFontWeightSemibold };
    let title = label(LabelRequest {
        text: "Choose an application",
        font: NSFont::systemFontOfSize_weight(15.0, semibold),
        color: NSColor::labelColor(),
    });

    let search = NSSearchField::initWithFrame(NSSearchField::alloc(mtm), NSRect::ZERO);
    search.setPlaceholderString(Some(&ns("Search")));
    let search_field: &NSTextField = &search;
    // SAFETY: the delegate is the controller, which `Ui` keeps alive for as
    // long as the field exists; the reference is weak on AppKit's side.
    unsafe { search_field.setDelegate(Some(ProtocolObject::from_ref(&*controller))) };

    let table = NSTableView::initWithFrame(NSTableView::alloc(mtm), NSRect::ZERO);
    let column = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &ns("app"));
    column.setResizingMask(NSTableColumnResizingOptions::AutoresizingMask);
    table.addTableColumn(&column);
    table.setHeaderView(None);
    table.setRowHeight(ROW_HEIGHT);
    table.setStyle(NSTableViewStyle::Inset);
    table.setAllowsMultipleSelection(false);
    table.setColumnAutoresizingStyle(
        NSTableViewColumnAutoresizingStyle::LastColumnOnlyAutoresizingStyle,
    );
    // SAFETY: the controller implements both protocols and `pickerAdd:`
    // with the standard action signature, and outlives the table.
    unsafe {
        table.setDataSource(Some(ProtocolObject::from_ref(&*controller)));
        table.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
        table.setTarget(Some(target));
        table.setDoubleAction(Some(sel!(pickerAdd:)));
    }
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), NSRect::ZERO);
    scroll.setDocumentView(Some(&table));
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setBorderType(NSBorderType::BezelBorder);

    let no_matches = label(LabelRequest {
        text: "No application matches. Try Browse… to find it yourself.",
        font: NSFont::systemFontOfSize(NSFont::systemFontSize()),
        color: NSColor::secondaryLabelColor(),
    });
    no_matches.setHidden(true);

    let browse = act("Browse…", sel!(pickerBrowse:));
    let cancel = act("Cancel", sel!(pickerCancel:));
    cancel.setKeyEquivalent(&ns("\u{1b}"));
    let add = act("Add", sel!(pickerAdd:));
    add.setKeyEquivalent(&ns("\r"));
    let confirm = stack(StackRequest {
        views: &[&cancel, &add],
        orientation: NSUserInterfaceLayoutOrientation::Horizontal,
        spacing: 8.0,
    });

    let content = NSView::initWithFrame(NSView::alloc(mtm), frame);
    for view in [
        &*title as &NSView,
        &search,
        &scroll,
        &no_matches,
        &browse,
        &confirm,
    ] {
        content.addSubview(view);
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
    }
    activate(&[
        title
            .topAnchor()
            .constraintEqualToAnchor_constant(&content.topAnchor(), MARGIN),
        title
            .leadingAnchor()
            .constraintEqualToAnchor_constant(&content.leadingAnchor(), MARGIN),
        search
            .topAnchor()
            .constraintEqualToAnchor_constant(&title.bottomAnchor(), 12.0),
        search
            .leadingAnchor()
            .constraintEqualToAnchor(&title.leadingAnchor()),
        content
            .trailingAnchor()
            .constraintEqualToAnchor_constant(&search.trailingAnchor(), MARGIN),
        scroll
            .topAnchor()
            .constraintEqualToAnchor_constant(&search.bottomAnchor(), 10.0),
        scroll
            .leadingAnchor()
            .constraintEqualToAnchor(&search.leadingAnchor()),
        scroll
            .trailingAnchor()
            .constraintEqualToAnchor(&search.trailingAnchor()),
        no_matches
            .centerXAnchor()
            .constraintEqualToAnchor(&scroll.centerXAnchor()),
        no_matches
            .centerYAnchor()
            .constraintEqualToAnchor(&scroll.centerYAnchor()),
        browse
            .topAnchor()
            .constraintEqualToAnchor_constant(&scroll.bottomAnchor(), 14.0),
        browse
            .leadingAnchor()
            .constraintEqualToAnchor(&scroll.leadingAnchor()),
        content
            .bottomAnchor()
            .constraintEqualToAnchor_constant(&browse.bottomAnchor(), MARGIN),
        confirm
            .trailingAnchor()
            .constraintEqualToAnchor(&scroll.trailingAnchor()),
        confirm
            .centerYAnchor()
            .constraintEqualToAnchor(&browse.centerYAnchor()),
    ]);
    sheet.setContentView(Some(&content));

    Ui {
        _controller: controller,
        sheet,
        search,
        table,
        no_matches,
        add,
    }
}
