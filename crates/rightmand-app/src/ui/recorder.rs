//! Quick-assign: bind the frontmost application to a key in two keystrokes.
//!
//! Triggered from the menu bar or by the quick-assign key inside the Right ⌘
//! layer, the recorder shows a small panel naming the frontmost app and
//! waits for one key press. The panel is a *non-activating* panel that can
//! become key: it receives the key press without activating RightMand, so
//! the app being assigned stays frontmost throughout.

use std::cell::{OnceCell, RefCell};
use std::fmt;

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSFloatingWindowLevel, NSFont, NSFontWeightRegular,
    NSFontWeightSemibold, NSImageScaling, NSImageView, NSLayoutAttribute, NSPanel, NSResponder,
    NSScreen, NSStackView, NSTextAlignment, NSTextField, NSUserInterfaceLayoutOrientation,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{NSNotification, NSObject, NSPoint, NSRect, NSSize};
use rightmand_core::key::{Key, KeyCode};
use rightmand_core::palette::AppRef;

use super::{fix_size, icons, label, mtm, ns, pin, uniform_insets};
use super::{FixSizeRequest, LabelRequest, PinRequest};
use crate::app::{App, AssignRequest};
use crate::macos::bookmark;

const PANEL_WIDTH: f64 = 340.0;
const PANEL_HEIGHT: f64 = 172.0;
const CORNER_RADIUS: f64 = 15.0;

define_class!(
    // SAFETY:
    // - `NSPanel` may be subclassed; only documented override points are
    //   overridden, and none of them needs to call `super`.
    // - `RecorderPanel` does not implement `Drop`.
    #[unsafe(super(NSPanel, NSWindow, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RightMandRecorderPanel"]
    struct RecorderPanel;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for RecorderPanel {}

    // SAFETY: the method signature matches the protocol's.
    unsafe impl NSWindowDelegate for RecorderPanel {
        /// Clicking elsewhere abandons the assignment.
        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _notification: &NSNotification) {
            App::shared().recorder().cancel();
        }
    }

    // SAFETY: each override has the signature AppKit declares for it.
    impl RecorderPanel {
        /// Borderless windows refuse key status unless told otherwise.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            App::shared().recorder().key_pressed(event);
        }

        /// ⌘-modified presses arrive here instead of `keyDown:`. The user
        /// may still be holding Right ⌘ from the trigger chord, so they
        /// count as well — and must not leak to the main menu.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            App::shared().recorder().key_pressed(event);
            true
        }
    }
);

impl RecorderPanel {
    fn new() -> Retained<RecorderPanel> {
        let this = RecorderPanel::alloc(mtm()).set_ivars(());
        let frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(PANEL_WIDTH, PANEL_HEIGHT),
        );
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        // SAFETY: the designated initialiser of `NSPanel`, called on a fresh
        // allocation with valid arguments.
        unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: true,
            ]
        }
    }
}

/// The views whose content changes per assignment.
struct Widgets {
    panel: Retained<RecorderPanel>,
    icon: Retained<NSImageView>,
    title: Retained<NSTextField>,
    hint: Retained<NSTextField>,
}

/// The quick-assign panel and the assignment in progress.
pub struct Recorder {
    widgets: OnceCell<Widgets>,
    pending: RefCell<Option<AppRef>>,
}

impl fmt::Debug for Recorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Recorder")
            .field("recording", &self.pending.borrow().is_some())
            .finish_non_exhaustive()
    }
}

impl Recorder {
    /// A recorder with no panel yet; the window is built on first use.
    pub fn new() -> Recorder {
        Recorder {
            widgets: OnceCell::new(),
            pending: RefCell::new(None),
        }
    }

    /// Shows the panel and waits for a key to bind `app` to.
    pub fn begin(&self, app: AppRef) {
        let widgets = self.widgets.get_or_init(build_widgets);
        let name = app.location.display_name();
        widgets
            .icon
            .setImage(Some(&icons::file_icon(&bookmark::expand_tilde(
                &app.location.path,
            ))));
        widgets.title.setStringValue(&ns(&format!("Add {name}")));
        self.set_hint(Hint::Prompt);
        *self.pending.borrow_mut() = Some(app);

        position(&widgets.panel);
        widgets.panel.makeKeyAndOrderFront(None);
    }

    /// Closes the panel without assigning anything.
    pub fn cancel(&self) {
        if self.pending.borrow_mut().take().is_some() {
            self.close();
        }
    }

    /// Handles one key press while the panel is key.
    pub fn key_pressed(&self, event: &NSEvent) {
        if event.isARepeat() || self.pending.borrow().is_none() {
            return;
        }
        let keycode = KeyCode(event.keyCode());
        if keycode == KeyCode::ESCAPE {
            self.cancel();
            return;
        }
        let app = App::shared();
        let Some(key) = app.resolve_key(keycode) else {
            self.set_hint(Hint::Unusable);
            return;
        };
        let taken_by = app.read(|config| {
            if config.settings.quick_assign_key == Some(key) {
                return Some("Quick-Assign".to_owned());
            }
            let root = &config.palette.entries;
            let owner = root.iter().find(|entry| entry.key == Some(key));
            owner.map(|entry| entry.name.clone())
        });
        if let Some(owner) = taken_by {
            self.set_hint(Hint::Taken { key, owner });
            return;
        }
        let Some(pending) = self.pending.borrow_mut().take() else {
            return;
        };
        self.close();
        app.assign(AssignRequest { app: pending, key });
    }

    fn close(&self) {
        if let Some(widgets) = self.widgets.get() {
            widgets.panel.orderOut(None);
        }
    }

    fn set_hint(&self, hint: Hint) {
        let Some(widgets) = self.widgets.get() else {
            return;
        };
        let (text, color) = match hint {
            Hint::Prompt => (
                "Press the key you want to use with Right ⌘.\nEsc cancels.".to_owned(),
                NSColor::secondaryLabelColor(),
            ),
            Hint::Unusable => (
                "That key cannot be used. Press a letter, number or symbol.".to_owned(),
                NSColor::systemOrangeColor(),
            ),
            Hint::Taken { key, owner } => (
                format!(
                    "{} is already used by {owner}.\nPress a different key.",
                    key.keycap()
                ),
                NSColor::systemOrangeColor(),
            ),
        };
        widgets.hint.setStringValue(&ns(&text));
        widgets.hint.setTextColor(Some(&color));
    }
}

impl Default for Recorder {
    fn default() -> Recorder {
        Recorder::new()
    }
}

#[cfg(debug_assertions)]
impl Recorder {
    /// Renders the panel's prompt and "key taken" states to PNG files in
    /// `dir` (see `ui::snapshot`), without ever showing the panel.
    pub fn snapshot(&self, dir: &std::path::Path) {
        use super::snapshot::{write_png, WritePngRequest};

        let widgets = self.widgets.get_or_init(build_widgets);
        let Some(content) = widgets.panel.contentView() else {
            return;
        };
        let finder = std::path::Path::new("/System/Library/CoreServices/Finder.app");
        widgets.icon.setImage(Some(&icons::file_icon(finder)));
        widgets.title.setStringValue(&ns("Add Finder"));
        self.set_hint(Hint::Prompt);
        write_png(WritePngRequest {
            view: &content,
            path: dir.join("recorder-prompt.png"),
        });
        if let Some(key) = Key::new('s') {
            self.set_hint(Hint::Taken {
                key,
                owner: "Safari".to_owned(),
            });
            write_png(WritePngRequest {
                view: &content,
                path: dir.join("recorder-taken.png"),
            });
        }
    }
}

enum Hint {
    Prompt,
    Unusable,
    Taken { key: Key, owner: String },
}

fn build_widgets() -> Widgets {
    let mtm = mtm();
    let panel = RecorderPanel::new();
    // SAFETY: the panel is owned through `Retained`; AppKit must not release
    // it a second time when it closes.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setLevel(NSFloatingWindowLevel);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Transient,
    );
    panel.setHidesOnDeactivate(false);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(true);
    panel.setDelegate(Some(ProtocolObject::from_ref(&*panel)));

    let frame = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(PANEL_WIDTH, PANEL_HEIGHT),
    );
    let effect = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
    effect.setMaterial(NSVisualEffectMaterial::HUDWindow);
    effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    effect.setState(NSVisualEffectState::Active);
    effect.setWantsLayer(true);
    if let Some(layer) = effect.layer() {
        layer.setCornerRadius(CORNER_RADIUS);
        layer.setMasksToBounds(true);
    }
    panel.setContentView(Some(&effect));

    let icon = NSImageView::initWithFrame(NSImageView::alloc(mtm), NSRect::ZERO);
    icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
    fix_size(FixSizeRequest {
        view: &icon,
        side: 52.0,
    });

    // SAFETY: reading immutable AppKit constants.
    let (semibold, regular) = unsafe { (NSFontWeightSemibold, NSFontWeightRegular) };
    let title = label(LabelRequest {
        text: "Assign",
        font: NSFont::systemFontOfSize_weight(16.0, semibold),
        color: NSColor::labelColor(),
    });
    let hint = NSTextField::wrappingLabelWithString(&ns(""), mtm);
    hint.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, regular)));
    hint.setAlignment(NSTextAlignment::Center);
    hint.setSelectable(false);

    let stack = NSStackView::initWithFrame(NSStackView::alloc(mtm), NSRect::ZERO);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    stack.setAlignment(NSLayoutAttribute::CenterX);
    stack.setSpacing(8.0);
    stack.addArrangedSubview(&icon);
    stack.addArrangedSubview(&title);
    stack.addArrangedSubview(&hint);
    effect.addSubview(&stack);
    pin(PinRequest {
        view: &stack,
        to: &effect,
        insets: uniform_insets(18.0),
    });

    Widgets {
        panel,
        icon,
        title,
        hint,
    }
}

/// Centres the panel horizontally, a little above the middle of the screen.
fn position(panel: &NSPanel) {
    let Some(screen) = NSScreen::mainScreen(mtm()) else {
        panel.center();
        return;
    };
    let area = screen.visibleFrame();
    let x = area.origin.x + (area.size.width - PANEL_WIDTH) / 2.0;
    let y = area.origin.y + (area.size.height - PANEL_HEIGHT) * 0.62;
    panel.setFrame_display(
        NSRect::new(
            NSPoint::new(x.round(), y.round()),
            NSSize::new(PANEL_WIDTH, PANEL_HEIGHT),
        ),
        true,
    );
}
