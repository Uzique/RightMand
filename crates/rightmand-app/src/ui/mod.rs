//! AppKit user interface: menu bar item, HUD, palette editor and the
//! quick-assign recorder. All of it runs on the main thread.

pub mod app_picker;
pub mod editor;
pub mod editor_model;
pub mod general;
pub mod hud;
pub mod icons;
pub mod menubar;
pub mod recorder;
#[cfg(debug_assertions)]
pub mod snapshot;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBox, NSBoxType, NSButton, NSColor, NSFont, NSFontWeightSemibold, NSLayoutAttribute,
    NSLayoutConstraint, NSPopUpButton, NSStackView, NSTextAlignment, NSTextField,
    NSTextFieldDelegate, NSTitlePosition, NSUserInterfaceLayoutOrientation, NSView,
};
use objc2_foundation::{NSArray, NSEdgeInsets, NSRect, NSSize, NSString};

/// The main-thread token AppKit constructors ask for.
///
/// Every function in `ui` is reached from an AppKit callback or from a block
/// dispatched to the main queue, so this cannot fail; if it ever did, the
/// process aborts instead of touching AppKit from the wrong thread.
pub fn mtm() -> MainThreadMarker {
    MainThreadMarker::new().expect("UI code runs on the main thread")
}

/// Shorthand for `NSString::from_str`.
pub fn ns(text: &str) -> Retained<NSString> {
    NSString::from_str(text)
}

/// Parameters of [`label`].
#[derive(Debug)]
pub struct LabelRequest<'a> {
    /// The text to show.
    pub text: &'a str,
    /// Its font.
    pub font: Retained<NSFont>,
    /// Its colour.
    pub color: Retained<NSColor>,
}

/// A non-editable, single-line text label.
pub fn label(req: LabelRequest<'_>) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&ns(req.text), mtm());
    field.setFont(Some(&req.font));
    field.setTextColor(Some(&req.color));
    field
}

/// Parameters of [`pin`].
#[derive(Debug)]
pub struct PinRequest<'a> {
    /// The view to constrain.
    pub view: &'a NSView,
    /// The view whose edges it follows (normally its superview).
    pub to: &'a NSView,
    /// Distance from each edge.
    pub insets: NSEdgeInsets,
}

/// Pins all four edges of a view to another view with Auto Layout.
pub fn pin(req: PinRequest<'_>) {
    let PinRequest { view, to, insets } = req;
    view.setTranslatesAutoresizingMaskIntoConstraints(false);
    let constraints = [
        view.leadingAnchor()
            .constraintEqualToAnchor_constant(&to.leadingAnchor(), insets.left),
        to.trailingAnchor()
            .constraintEqualToAnchor_constant(&view.trailingAnchor(), insets.right),
        view.topAnchor()
            .constraintEqualToAnchor_constant(&to.topAnchor(), insets.top),
        to.bottomAnchor()
            .constraintEqualToAnchor_constant(&view.bottomAnchor(), insets.bottom),
    ];
    NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(&constraints));
}

/// The same inset on all four sides.
pub fn uniform_insets(inset: f64) -> NSEdgeInsets {
    NSEdgeInsets {
        top: inset,
        left: inset,
        bottom: inset,
        right: inset,
    }
}

/// Parameters of [`fix_size`].
#[derive(Debug)]
pub struct FixSizeRequest<'a> {
    /// The view to constrain.
    pub view: &'a NSView,
    /// Its width and height in points.
    pub side: f64,
}

/// Constrains a view to a fixed square size.
pub fn fix_size(req: FixSizeRequest<'_>) {
    let FixSizeRequest { view, side } = req;
    view.setTranslatesAutoresizingMaskIntoConstraints(false);
    view.widthAnchor()
        .constraintEqualToConstant(side)
        .setActive(true);
    view.heightAnchor()
        .constraintEqualToConstant(side)
        .setActive(true);
}

/// Parameters of [`button`] and [`checkbox`].
#[derive(Debug)]
pub struct ButtonRequest<'a> {
    /// The button's title.
    pub title: &'a str,
    /// The object that receives the action.
    pub target: &'a AnyObject,
    /// The action selector, with the standard `(id sender)` signature.
    pub action: Sel,
}

/// A push button.
pub fn button(req: ButtonRequest<'_>) -> Retained<NSButton> {
    // SAFETY: callers pass a selector that `target` implements with the
    // standard action signature; the target outlives the button (both are
    // owned by the same window controller).
    unsafe {
        NSButton::buttonWithTitle_target_action(
            &ns(req.title),
            Some(req.target),
            Some(req.action),
            mtm(),
        )
    }
}

/// A checkbox.
pub fn checkbox(req: ButtonRequest<'_>) -> Retained<NSButton> {
    // SAFETY: as in `button`.
    unsafe {
        NSButton::checkboxWithTitle_target_action(
            &ns(req.title),
            Some(req.target),
            Some(req.action),
            mtm(),
        )
    }
}

/// Parameters of [`popup`].
#[derive(Debug)]
pub struct PopupRequest<'a> {
    /// The choices, in order.
    pub titles: &'a [&'a str],
    /// The object that receives the action.
    pub target: &'a AnyObject,
    /// The action sent when the selection changes.
    pub action: Sel,
}

/// A pop-up button listing fixed choices.
pub fn popup(req: PopupRequest<'_>) -> Retained<NSPopUpButton> {
    let popup =
        NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm()), NSRect::ZERO, false);
    for title in req.titles {
        popup.addItemWithTitle(&ns(title));
    }
    // SAFETY: as in `button`.
    unsafe {
        popup.setTarget(Some(req.target));
        popup.setAction(Some(req.action));
    }
    popup
}

/// Parameters of [`text_field`].
#[derive(Debug)]
pub struct TextFieldRequest<'a> {
    /// Greyed-out hint shown while the field is empty.
    pub placeholder: &'a str,
    /// Identifies the field to its delegate.
    pub tag: isize,
    /// Receives the editing notifications.
    pub delegate: &'a ProtocolObject<dyn NSTextFieldDelegate>,
}

/// An editable single-line text field.
pub fn text_field(req: TextFieldRequest<'_>) -> Retained<NSTextField> {
    let field = NSTextField::textFieldWithString(&ns(""), mtm());
    field.setPlaceholderString(Some(&ns(req.placeholder)));
    field.setTag(req.tag);
    field.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
    // SAFETY: the delegate is the window's controller object, which outlives
    // every control in the window; the reference is weak on AppKit's side.
    unsafe { field.setDelegate(Some(req.delegate)) };
    field
}

/// A small grey caption, as used above form controls.
pub fn caption(text: &str) -> Retained<NSTextField> {
    label(LabelRequest {
        text,
        font: NSFont::systemFontOfSize(NSFont::smallSystemFontSize()),
        color: NSColor::secondaryLabelColor(),
    })
}

/// Parameters of [`stack`].
#[derive(Debug)]
pub struct StackRequest<'a> {
    /// The arranged subviews, in order.
    pub views: &'a [&'a NSView],
    /// Horizontal or vertical.
    pub orientation: NSUserInterfaceLayoutOrientation,
    /// Space between neighbours.
    pub spacing: f64,
}

/// A stack view. Vertical stacks align their children to the leading edge,
/// horizontal ones to the vertical centre.
pub fn stack(req: StackRequest<'_>) -> Retained<NSStackView> {
    let stack = NSStackView::stackViewWithViews(&NSArray::from_slice(req.views), mtm());
    stack.setOrientation(req.orientation);
    stack.setSpacing(req.spacing);
    stack.setAlignment(
        if req.orientation == NSUserInterfaceLayoutOrientation::Vertical {
            NSLayoutAttribute::Leading
        } else {
            NSLayoutAttribute::CenterY
        },
    );
    stack
}

/// Parameters of [`keycap_badge`].
#[derive(Debug)]
pub struct KeycapBadgeRequest<'a> {
    /// What is printed on the key.
    pub text: &'a str,
    /// Width and height of the badge, in points.
    pub side: f64,
    /// Point size of the glyph.
    pub font_size: f64,
    /// Colour of the glyph.
    pub color: Retained<NSColor>,
}

/// A rounded square that looks like a keyboard key, with one glyph in a
/// monospaced face. The HUD and the editor's list draw keys the same way.
pub fn keycap_badge(req: KeycapBadgeRequest<'_>) -> Retained<NSBox> {
    let KeycapBadgeRequest {
        text,
        side,
        font_size,
        color,
    } = req;
    let badge = NSBox::initWithFrame(NSBox::alloc(mtm()), NSRect::ZERO);
    badge.setBoxType(NSBoxType::Custom);
    badge.setTitlePosition(NSTitlePosition::NoTitle);
    badge.setContentViewMargins(NSSize::new(0.0, 0.0));
    badge.setFillColor(&NSColor::quaternaryLabelColor());
    badge.setBorderColor(&NSColor::separatorColor());
    badge.setBorderWidth(1.0);
    badge.setCornerRadius(side * 0.26);
    fix_size(FixSizeRequest { view: &badge, side });

    // SAFETY: reading an immutable AppKit constant.
    let weight = unsafe { NSFontWeightSemibold };
    let glyph = label(LabelRequest {
        text,
        font: NSFont::monospacedSystemFontOfSize_weight(font_size, weight),
        color,
    });
    glyph.setAlignment(NSTextAlignment::Center);
    glyph.setTranslatesAutoresizingMaskIntoConstraints(false);
    badge.addSubview(&glyph);
    glyph
        .centerXAnchor()
        .constraintEqualToAnchor(&badge.centerXAnchor())
        .setActive(true);
    glyph
        .centerYAnchor()
        .constraintEqualToAnchor(&badge.centerYAnchor())
        .setActive(true);
    badge
}
