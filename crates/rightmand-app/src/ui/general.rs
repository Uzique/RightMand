//! The "Settings" tab of the editor window: status and permissions,
//! re-press behaviour, the pop-up list's options, the quick-add key, the
//! shell and launch at login.

use std::fmt;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{sel, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSEventType,
    NSFont, NSLayoutAttribute, NSPopUpButton, NSSlider, NSStackView, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSUserInterfaceLayoutOrientation, NSView, NSWorkspace,
};
use objc2_foundation::{NSArray, NSRect};
use rightmand_core::config::HudPosition;
use rightmand_core::config::{DEFAULT_SHELL, HUD_DELAY_MAX_MS};
use rightmand_core::palette::RepressAction;

use super::editor_model::{delay_label, snap_delay, KeyEdit};
use super::{
    button, caption, checkbox, label, mtm, ns, popup, stack, text_field, ButtonRequest,
    LabelRequest, PopupRequest, StackRequest, TextFieldRequest,
};
use crate::app::{App, Status};
use crate::macos::bookmark;
use crate::macos::login_item::{self, LoginItemState};
use crate::macos::permissions::PermissionStatus;

/// Tag of the quick-assign key field.
pub const TAG_QUICK_KEY: isize = 20;
/// Tag of the shell path field.
pub const TAG_SHELL: isize = 21;

/// Width of the right-aligned label column.
const LABEL_WIDTH: f64 = 210.0;

/// Parameters of [`GeneralPane::build`].
#[derive(Debug)]
pub struct BuildRequest<'a> {
    /// The controller object that receives every action.
    pub target: &'a AnyObject,
    /// The same object, as the text fields' delegate.
    pub text_delegate: &'a ProtocolObject<dyn NSTextFieldDelegate>,
}

/// The controls of the Settings tab.
pub struct GeneralPane {
    view: Retained<NSView>,
    tap: Retained<NSTextField>,
    accessibility: Retained<NSTextField>,
    accessibility_button: Retained<NSButton>,
    input_monitoring: Retained<NSTextField>,
    input_monitoring_button: Retained<NSButton>,
    repress: Retained<NSPopUpButton>,
    delay: Retained<NSSlider>,
    delay_value: Retained<NSTextField>,
    position: Retained<NSPopUpButton>,
    show_icons: Retained<NSButton>,
    compact: Retained<NSButton>,
    quick_key: Retained<NSTextField>,
    shell: Retained<NSTextField>,
    login: Retained<NSButton>,
}

impl fmt::Debug for GeneralPane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeneralPane").finish_non_exhaustive()
    }
}

struct RowRequest<'a> {
    title: &'a str,
    control: &'a NSView,
}

/// `Title:  [control]` with the title right-aligned in a fixed column.
fn row(req: RowRequest<'_>) -> Retained<NSStackView> {
    let title = label(LabelRequest {
        text: req.title,
        font: NSFont::systemFontOfSize(NSFont::systemFontSize()),
        color: NSColor::labelColor(),
    });
    title.setAlignment(NSTextAlignment::Right);
    title
        .widthAnchor()
        .constraintEqualToConstant(LABEL_WIDTH)
        .setActive(true);
    let row = stack(StackRequest {
        views: &[&title, req.control],
        orientation: NSUserInterfaceLayoutOrientation::Horizontal,
        spacing: 10.0,
    });
    row.setAlignment(NSLayoutAttribute::FirstBaseline);
    row
}

fn heading(text: &str) -> Retained<NSTextField> {
    label(LabelRequest {
        text,
        font: NSFont::boldSystemFontOfSize(NSFont::systemFontSize()),
        color: NSColor::labelColor(),
    })
}

fn status_label() -> Retained<NSTextField> {
    label(LabelRequest {
        text: "",
        font: NSFont::systemFontOfSize(NSFont::systemFontSize()),
        color: NSColor::labelColor(),
    })
}

impl GeneralPane {
    /// Builds the tab's view hierarchy.
    pub fn build(req: BuildRequest<'_>) -> GeneralPane {
        let BuildRequest {
            target,
            text_delegate,
        } = req;
        let mtm = mtm();
        let act = |title: &str, action| {
            button(ButtonRequest {
                title,
                target,
                action,
            })
        };

        // Permissions.
        let tap = status_label();
        let accessibility = status_label();
        let accessibility_button = act("Open System Settings…", sel!(openAccessibilitySettings:));
        let accessibility_row = stack(StackRequest {
            views: &[&accessibility, &accessibility_button],
            orientation: NSUserInterfaceLayoutOrientation::Horizontal,
            spacing: 10.0,
        });
        let input_monitoring = status_label();
        let input_button = act("Open System Settings…", sel!(openInputMonitoringSettings:));
        let input_row = stack(StackRequest {
            views: &[&input_monitoring, &input_button],
            orientation: NSUserInterfaceLayoutOrientation::Horizontal,
            spacing: 10.0,
        });

        // Behaviour.
        let repress_titles: Vec<&str> = RepressAction::ALL.iter().map(|a| a.label()).collect();
        let repress = popup(PopupRequest {
            titles: &repress_titles,
            target,
            action: sel!(generalRepressChanged:),
        });
        let quick_key = text_field(TextFieldRequest {
            placeholder: "none",
            tag: TAG_QUICK_KEY,
            delegate: text_delegate,
        });
        quick_key.setAlignment(NSTextAlignment::Center);
        quick_key
            .widthAnchor()
            .constraintEqualToConstant(44.0)
            .setActive(true);
        let quick_hint = caption("Hold Right ⌘ and press this key to add the app you are using.");
        let quick_row = stack(StackRequest {
            views: &[&quick_key, &quick_hint],
            orientation: NSUserInterfaceLayoutOrientation::Horizontal,
            spacing: 8.0,
        });
        let shell = text_field(TextFieldRequest {
            placeholder: DEFAULT_SHELL,
            tag: TAG_SHELL,
            delegate: text_delegate,
        });
        shell
            .widthAnchor()
            .constraintEqualToConstant(220.0)
            .setActive(true);

        // HUD.
        // SAFETY: `target` implements `generalDelayChanged:` with the
        // standard action signature and outlives the slider.
        let delay = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                0.0,
                0.0,
                f64::from(HUD_DELAY_MAX_MS),
                Some(target),
                Some(sel!(generalDelayChanged:)),
                mtm,
            )
        };
        delay
            .widthAnchor()
            .constraintEqualToConstant(220.0)
            .setActive(true);
        let delay_value = status_label();
        delay_value
            .widthAnchor()
            .constraintEqualToConstant(90.0)
            .setActive(true);
        let delay_row = stack(StackRequest {
            views: &[&delay, &delay_value],
            orientation: NSUserInterfaceLayoutOrientation::Horizontal,
            spacing: 8.0,
        });
        let position_titles: Vec<&str> = HudPosition::ALL.iter().map(|p| p.label()).collect();
        let position = popup(PopupRequest {
            titles: &position_titles,
            target,
            action: sel!(generalPositionChanged:),
        });
        let show_icons = checkbox(ButtonRequest {
            title: "Show icons",
            target,
            action: sel!(generalShowIconsToggled:),
        });
        let compact = checkbox(ButtonRequest {
            title: "Compact layout",
            target,
            action: sel!(generalCompactToggled:),
        });

        // Start-up and configuration file.
        let login = checkbox(ButtonRequest {
            title: "Launch RightMand at login",
            target,
            action: sel!(generalLoginToggled:),
        });
        let export = act("Export…", sel!(exportConfig:));
        let import = act("Import…", sel!(importConfig:));
        let reveal = act("Show File in Finder", sel!(revealConfig:));
        let config_row = stack(StackRequest {
            views: &[&export, &import, &reveal],
            orientation: NSUserInterfaceLayoutOrientation::Horizontal,
            spacing: 8.0,
        });

        let rows: [Retained<NSView>; 16] = [
            Retained::into_super(Retained::into_super(heading("Status"))),
            Retained::into_super(row(RowRequest {
                title: "RightMand:",
                control: &tap,
            })),
            Retained::into_super(row(RowRequest {
                title: "Accessibility:",
                control: &accessibility_row,
            })),
            Retained::into_super(row(RowRequest {
                title: "Input Monitoring:",
                control: &input_row,
            })),
            Retained::into_super(Retained::into_super(heading("Shortcuts"))),
            Retained::into_super(row(RowRequest {
                title: "If the app is already in front:",
                control: &repress,
            })),
            Retained::into_super(row(RowRequest {
                title: "Quick-add key:",
                control: &quick_row,
            })),
            Retained::into_super(row(RowRequest {
                title: "Shell for scripts:",
                control: &shell,
            })),
            Retained::into_super(Retained::into_super(heading("Pop-up List"))),
            Retained::into_super(row(RowRequest {
                title: "Show after holding Right ⌘ for:",
                control: &delay_row,
            })),
            Retained::into_super(row(RowRequest {
                title: "Where on screen:",
                control: &position,
            })),
            Retained::into_super(row(RowRequest {
                title: "Look:",
                control: &show_icons,
            })),
            Retained::into_super(row(RowRequest {
                title: "",
                control: &compact,
            })),
            Retained::into_super(Retained::into_super(heading("General"))),
            Retained::into_super(row(RowRequest {
                title: "Start-up:",
                control: &login,
            })),
            Retained::into_super(row(RowRequest {
                title: "Your shortcuts:",
                control: &config_row,
            })),
        ];
        let row_refs: Vec<&NSView> = rows.iter().map(|row| &**row).collect();
        let form = NSStackView::stackViewWithViews(&NSArray::from_slice(&row_refs), mtm);
        form.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        form.setAlignment(NSLayoutAttribute::Leading);
        form.setSpacing(10.0);
        // Extra air above each section heading except the first.
        for index in [3, 7, 12] {
            form.setCustomSpacing_afterView(22.0, &rows[index]);
        }

        let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        view.addSubview(&form);
        form.setTranslatesAutoresizingMaskIntoConstraints(false);
        form.topAnchor()
            .constraintEqualToAnchor_constant(&view.topAnchor(), 22.0)
            .setActive(true);
        form.leadingAnchor()
            .constraintEqualToAnchor_constant(&view.leadingAnchor(), 24.0)
            .setActive(true);
        // Keeps the pane from collapsing narrower than its content without
        // stretching the form when the window grows.
        view.trailingAnchor()
            .constraintGreaterThanOrEqualToAnchor(&form.trailingAnchor())
            .setActive(true);
        view.bottomAnchor()
            .constraintGreaterThanOrEqualToAnchor(&form.bottomAnchor())
            .setActive(true);

        GeneralPane {
            view,
            tap,
            accessibility,
            accessibility_button,
            input_monitoring,
            input_monitoring_button: input_button,
            repress,
            delay,
            delay_value,
            position,
            show_icons,
            compact,
            quick_key,
            shell,
            login,
        }
    }

    /// The tab's root view.
    pub fn view(&self) -> &NSView {
        &self.view
    }

    /// Copies the settings into the controls.
    pub fn sync(&self) {
        let settings = App::shared().read(|config| config.settings.clone());
        select_index(SelectIndexRequest {
            popup: &self.repress,
            index: RepressAction::ALL
                .iter()
                .position(|action| *action == settings.repress),
        });
        select_index(SelectIndexRequest {
            popup: &self.position,
            index: HudPosition::ALL
                .iter()
                .position(|position| *position == settings.hud.position),
        });
        self.delay.setDoubleValue(f64::from(settings.hud.delay_ms));
        self.delay_value
            .setStringValue(&ns(&delay_label(settings.hud.delay_ms)));
        self.show_icons.setState(state(settings.hud.show_icons));
        self.compact.setState(state(settings.hud.compact));
        self.quick_key.setStringValue(&ns(&settings
            .quick_assign_key
            .map(|key| key.keycap().to_string())
            .unwrap_or_default()));
        self.shell.setStringValue(&ns(&settings.shell));
        self.sync_status();
    }

    /// Refreshes the lines that reflect live system state.
    pub fn sync_status(&self) {
        let app = App::shared();
        self.tap.setStringValue(&ns(match app.status() {
            Status::Active => "On — hold Right ⌘ and press a shortcut's key",
            Status::Paused => "Paused — your shortcuts are switched off",
            Status::NeedsAccessibility => "Off — waiting for your permission",
            Status::SecureInput => "Blocked for a moment — a password field is open",
        }));

        let permissions = PermissionStatus::current();
        self.accessibility
            .setStringValue(&ns(if permissions.accessibility {
                "✓ Allowed"
            } else {
                "✗ Not allowed yet — RightMand cannot work without it"
            }));
        let accessibility_color = if permissions.accessibility {
            NSColor::labelColor()
        } else {
            NSColor::systemRedColor()
        };
        self.accessibility.setTextColor(Some(&accessibility_color));
        self.accessibility_button
            .setHidden(permissions.accessibility);
        self.input_monitoring
            .setStringValue(&ns(if permissions.input_monitoring {
                "✓ Allowed"
            } else {
                "Off — RightMand works without it"
            }));
        self.input_monitoring_button
            .setHidden(permissions.input_monitoring);

        let login = login_item::state();
        self.login.setState(state(login.is_on()));
        self.login.setEnabled(login != LoginItemState::Unavailable);
        self.login.setTitle(&ns(match login {
            LoginItemState::RequiresApproval => {
                "Launch RightMand at login (approve it in System Settings → Login Items)"
            }
            LoginItemState::Unavailable => {
                "Launch RightMand at login (available when running RightMand.app)"
            }
            LoginItemState::Enabled | LoginItemState::Disabled => "Launch RightMand at login",
        }));
    }

    /// The re-press pop-up changed.
    pub fn repress_changed(&self) {
        let index = usize::try_from(self.repress.indexOfSelectedItem()).ok();
        if let Some(action) = index.and_then(|index| RepressAction::ALL.get(index)) {
            App::shared().edit(|config| config.settings.repress = *action);
        }
    }

    /// The delay slider moved. The label follows the knob; the setting is
    /// stored once, when the mouse button comes up.
    pub fn delay_changed(&self) {
        let delay_ms = snap_delay(self.delay.doubleValue());
        self.delay_value.setStringValue(&ns(&delay_label(delay_ms)));
        let dragging = NSApplication::sharedApplication(mtm())
            .currentEvent()
            .is_some_and(|event| event.r#type() == NSEventType::LeftMouseDragged);
        if !dragging {
            self.delay.setDoubleValue(f64::from(delay_ms));
            App::shared().edit(|config| config.settings.hud.delay_ms = delay_ms);
        }
    }

    /// The position pop-up changed.
    pub fn position_changed(&self) {
        let index = usize::try_from(self.position.indexOfSelectedItem()).ok();
        if let Some(position) = index.and_then(|index| HudPosition::ALL.get(index)) {
            App::shared().edit(|config| config.settings.hud.position = *position);
        }
    }

    /// The "Show icons" checkbox was clicked.
    pub fn show_icons_toggled(&self) {
        let on = self.show_icons.state() == NSControlStateValueOn;
        App::shared().edit(|config| config.settings.hud.show_icons = on);
    }

    /// The "Compact layout" checkbox was clicked.
    pub fn compact_toggled(&self) {
        let on = self.compact.state() == NSControlStateValueOn;
        App::shared().edit(|config| config.settings.hud.compact = on);
    }

    /// The quick-assign key field changed: one character sets the key, an
    /// empty field removes it.
    pub fn quick_key_edited(&self) {
        let current = App::shared().read(|config| config.settings.quick_assign_key);
        let key = match KeyEdit::parse(&self.quick_key.stringValue().to_string()) {
            KeyEdit::Clear => None,
            KeyEdit::Set(key) => Some(key),
            KeyEdit::Invalid => {
                objc2_app_kit::NSBeep();
                current
            }
        };
        if key != current {
            App::shared().edit(|config| config.settings.quick_assign_key = key);
        }
        self.quick_key.setStringValue(&ns(&key
            .map(|key| key.keycap().to_string())
            .unwrap_or_default()));
        // SAFETY: `selectText:` accepts a nil sender.
        unsafe { self.quick_key.selectText(None) };
    }

    /// Editing of the shell field ended. An empty or missing shell falls
    /// back to the default rather than leaving scripts unrunnable.
    pub fn shell_committed(&self) {
        let typed = self.shell.stringValue().to_string();
        let typed = typed.trim();
        let shell = if !typed.is_empty() && bookmark::expand_tilde(typed).is_file() {
            typed.to_owned()
        } else {
            if !typed.is_empty() {
                objc2_app_kit::NSBeep();
            }
            DEFAULT_SHELL.to_owned()
        };
        self.shell.setStringValue(&ns(&shell));
        let changed = App::shared().read(|config| config.settings.shell != shell);
        if changed {
            App::shared().edit(|config| config.settings.shell = shell);
        }
    }

    /// The launch-at-login checkbox was clicked.
    pub fn login_toggled(&self) {
        App::shared().toggle_login_item();
        self.sync_status();
    }

    /// Reveals the configuration file in Finder.
    pub fn reveal_config(&self) {
        let path = App::shared().config_path().to_string_lossy().into_owned();
        NSWorkspace::sharedWorkspace()
            .selectFile_inFileViewerRootedAtPath(Some(&ns(&path)), &ns(""));
    }
}

struct SelectIndexRequest<'a> {
    popup: &'a NSPopUpButton,
    index: Option<usize>,
}

fn select_index(req: SelectIndexRequest<'_>) {
    if let Some(index) = req.index.and_then(|index| isize::try_from(index).ok()) {
        req.popup.selectItemAtIndex(index);
    }
}

fn state(on: bool) -> isize {
    if on {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    }
}
