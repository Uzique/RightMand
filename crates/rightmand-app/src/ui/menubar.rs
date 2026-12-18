//! The menu bar item and the (invisible) main menu.
//!
//! RightMand is an `LSUIElement` app: no Dock icon, no menu bar of its own.
//! Its whole always-on surface is one template icon in the system menu bar.
//! A hidden main menu still exists so that ⌘C, ⌘V, ⌘W and friends work in
//! the editor window.

use std::fmt;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSMenu,
    NSMenuDelegate, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};

use super::{icons, mtm, ns};
use crate::app::{App, Status};
use crate::macos::login_item::{self, LoginItemState};
use crate::macos::permissions::{self, PermissionStatus, SettingsPane};

define_class!(
    // SAFETY:
    // - `NSObject` has no subclassing requirements.
    // - `MenuTarget` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RightMandMenuTarget"]
    struct MenuTarget;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for MenuTarget {}

    // SAFETY: `NSMenuDelegate` has no safety requirements; the method
    // signature matches the protocol's.
    unsafe impl NSMenuDelegate for MenuTarget {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, _menu: &NSMenu) {
            let app = App::shared();
            app.check_tap();
            app.menubar().refresh();
        }
    }

    // SAFETY: every method below has the `(id sender)` action signature.
    impl MenuTarget {
        #[unsafe(method(openEditor:))]
        fn open_editor(&self, _sender: Option<&AnyObject>) {
            App::shared().open_editor();
        }

        #[unsafe(method(quickAssign:))]
        fn quick_assign(&self, _sender: Option<&AnyObject>) {
            App::shared().quick_assign();
        }

        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, _sender: Option<&AnyObject>) {
            App::shared().toggle_pause();
        }

        #[unsafe(method(exportConfig:))]
        fn export_config(&self, _sender: Option<&AnyObject>) {
            App::shared().export_config();
        }

        #[unsafe(method(importConfig:))]
        fn import_config(&self, _sender: Option<&AnyObject>) {
            App::shared().import_config();
        }

        #[unsafe(method(toggleLoginItem:))]
        fn toggle_login_item(&self, _sender: Option<&AnyObject>) {
            App::shared().toggle_login_item();
        }

        #[unsafe(method(openAccessibilitySettings:))]
        fn open_accessibility_settings(&self, _sender: Option<&AnyObject>) {
            permissions::prompt_for_accessibility();
            permissions::open_settings(SettingsPane::Accessibility);
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            App::shared().open_settings();
        }
    }
);

impl MenuTarget {
    fn new() -> Retained<MenuTarget> {
        let this = MenuTarget::alloc(mtm()).set_ivars(());
        // SAFETY: `NSObject`'s `init` takes no arguments and returns `self`.
        unsafe { msg_send![super(this), init] }
    }
}

/// One line of a menu.
struct ItemRequest<'a> {
    title: &'a str,
    action: Option<Sel>,
    key: &'a str,
    target: Option<&'a AnyObject>,
}

fn menu_item(req: ItemRequest<'_>) -> Retained<NSMenuItem> {
    let ItemRequest {
        title,
        action,
        key,
        target,
    } = req;
    // SAFETY: `action` is either `None` or a selector implemented by
    // `target` (or, with no target, by the responder chain) with the
    // standard action signature.
    unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm()),
            &ns(title),
            action,
            &ns(key),
        );
        item.setTarget(target);
        item
    }
}

/// The status item and the menu items whose text changes.
pub struct MenuBar {
    item: Retained<NSStatusItem>,
    status_line: Retained<NSMenuItem>,
    secure_input_line: Retained<NSMenuItem>,
    /// Shown only while the Accessibility permission is missing.
    accessibility_line: Retained<NSMenuItem>,
    pause: Retained<NSMenuItem>,
    quick_assign: Retained<NSMenuItem>,
    login: Retained<NSMenuItem>,
    /// Menu items reference their target weakly; this keeps it alive.
    _target: Retained<MenuTarget>,
}

impl fmt::Debug for MenuBar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MenuBar").finish_non_exhaustive()
    }
}

impl MenuBar {
    /// Adds RightMand's icon to the menu bar.
    pub fn new() -> MenuBar {
        let mtm = mtm();
        let target = MenuTarget::new();
        let target_object: &AnyObject = &target;
        let action = |title: &str, action: Sel| {
            menu_item(ItemRequest {
                title,
                action: Some(action),
                key: "",
                target: Some(target_object),
            })
        };
        let info = |title: &str| {
            let item = menu_item(ItemRequest {
                title,
                action: None,
                key: "",
                target: None,
            });
            item.setEnabled(false);
            item
        };

        let status_line = info("RightMand");
        let secure_input_line = info("A password field is open, so macOS hides the keyboard");
        let accessibility_line = action(
            "Allow RightMand in System Settings…",
            sel!(openAccessibilitySettings:),
        );
        let editor = action("Edit Shortcuts…", sel!(openEditor:));
        let quick_assign = action("Add Shortcut for Current App…", sel!(quickAssign:));
        let settings = menu_item(ItemRequest {
            title: "Settings…",
            action: Some(sel!(openSettings:)),
            key: ",",
            target: Some(target_object),
        });
        let pause = action("Pause RightMand", sel!(togglePause:));
        let export = action("Export Shortcuts…", sel!(exportConfig:));
        let import = action("Import Shortcuts…", sel!(importConfig:));
        let login = action("Launch at Login", sel!(toggleLoginItem:));
        let quit = menu_item(ItemRequest {
            title: "Quit RightMand",
            action: Some(sel!(terminate:)),
            key: "q",
            target: None,
        });

        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let sections: [&[&NSMenuItem]; 5] = [
            &[&status_line, &secure_input_line, &accessibility_line],
            &[&editor, &quick_assign],
            &[&pause, &login, &settings],
            &[&export, &import],
            &[&quit],
        ];
        for (index, section) in sections.iter().enumerate() {
            if index > 0 {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            for item in *section {
                menu.addItem(item);
            }
        }
        menu.setDelegate(Some(ProtocolObject::from_ref(&*target)));

        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        item.setMenu(Some(&menu));

        MenuBar {
            item,
            status_line,
            secure_input_line,
            accessibility_line,
            pause,
            quick_assign,
            login,
            _target: target,
        }
    }

    /// Brings the icon and the menu's status lines up to date.
    pub fn refresh(&self) {
        let status = App::shared().status();

        self.status_line.setTitle(&ns(match status {
            Status::Active => "RightMand is on — hold Right ⌘",
            Status::Paused => "RightMand is paused",
            Status::NeedsAccessibility => "RightMand needs your permission to work",
            Status::SecureInput => "RightMand is on, but blocked right now",
        }));
        self.secure_input_line
            .setHidden(status != Status::SecureInput);
        self.accessibility_line
            .setHidden(PermissionStatus::current().accessibility);

        self.pause.setTitle(&ns(if status == Status::Paused {
            "Resume RightMand"
        } else {
            "Pause RightMand"
        }));
        self.pause.setEnabled(status != Status::NeedsAccessibility);
        self.quick_assign.setEnabled(true);

        let login = login_item::state();
        self.login.setState(if login.is_on() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        self.login.setEnabled(login != LoginItemState::Unavailable);
        self.login.setTitle(&ns(match login {
            LoginItemState::RequiresApproval => "Launch at Login (approve in System Settings)",
            LoginItemState::Unavailable => "Launch at Login (needs RightMand.app)",
            LoginItemState::Enabled | LoginItemState::Disabled => "Launch at Login",
        }));

        self.set_icon(status);
    }

    fn set_icon(&self, status: Status) {
        let Some(button) = self.item.button(mtm()) else {
            return;
        };
        let symbol = match status {
            Status::NeedsAccessibility => "exclamationmark.triangle",
            Status::Active | Status::Paused | Status::SecureInput => "command",
        };
        match icons::symbol(symbol) {
            Some(image) => {
                // Template images are tinted by the menu bar for light,
                // dark and tinted wallpapers.
                image.setTemplate(true);
                button.setImage(Some(&image));
                button.setTitle(&ns(""));
            }
            None => button.setTitle(&ns("⌘")),
        }
        button.setAppearsDisabled(status == Status::Paused);
        button.setToolTip(Some(&ns("RightMand")));
    }
}

impl Default for MenuBar {
    fn default() -> MenuBar {
        MenuBar::new()
    }
}

/// Installs the hidden main menu that makes standard key equivalents work
/// while the editor window is key.
pub fn install_main_menu() {
    let mtm = mtm();
    let standard = |title: &str, action: Sel, key: &str| {
        menu_item(ItemRequest {
            title,
            action: Some(action),
            key,
            target: None,
        })
    };

    let app_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns("RightMand"));
    app_menu.addItem(&standard("Hide RightMand", sel!(hide:), "h"));
    app_menu.addItem(&standard("Quit RightMand", sel!(terminate:), "q"));

    let file_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns("File"));
    file_menu.addItem(&standard("Close Window", sel!(performClose:), "w"));

    let edit_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &ns("Edit"));
    edit_menu.addItem(&standard("Undo", sel!(undo:), "z"));
    let redo = standard("Redo", sel!(redo:), "z");
    redo.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Shift);
    edit_menu.addItem(&redo);
    edit_menu.addItem(&NSMenuItem::separatorItem(mtm));
    edit_menu.addItem(&standard("Cut", sel!(cut:), "x"));
    edit_menu.addItem(&standard("Copy", sel!(copy:), "c"));
    edit_menu.addItem(&standard("Paste", sel!(paste:), "v"));
    edit_menu.addItem(&standard("Select All", sel!(selectAll:), "a"));

    let main = NSMenu::new(mtm);
    for submenu in [&app_menu, &file_menu, &edit_menu] {
        let holder = NSMenuItem::new(mtm);
        holder.setSubmenu(Some(submenu));
        main.addItem(&holder);
    }
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&main));
}
