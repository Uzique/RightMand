//! The heads-up display: a floating cheat sheet of the current palette.
//!
//! The HUD is a borderless, non-activating `NSPanel` that ignores the mouse
//! and never becomes key, so showing it cannot move focus or steal a click.
//! What it shows is described by a pure [`HudModel`]; the view code below it
//! only lays that model out.

use std::cell::Cell;
use std::fmt;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadOnly;
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSBackingStoreType, NSBox, NSBoxType,
    NSColor, NSEvent, NSFont, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold,
    NSImageScaling, NSImageView, NSLayoutAttribute, NSLayoutConstraintOrientation,
    NSLayoutPriorityDefaultLow, NSLayoutPriorityRequired, NSLineBreakMode, NSPanel, NSScreen,
    NSStackView, NSStatusWindowLevel, NSTextAlignment, NSTitlePosition,
    NSUserInterfaceLayoutOrientation, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSValue};
use objc2_quartz_core::{
    kCAMediaTimingFunctionEaseOut, CABasicAnimation, CAMediaTiming, CAMediaTimingFunction,
    CATransform3D, NSValueCATransform3DAdditions,
};
use rightmand_core::config::{Config, HudPosition, HudSettings};
use rightmand_core::key::Key;
use rightmand_core::palette::{Entry, EntryId};

use super::icons::IconSpec;
use super::{
    fix_size, keycap_badge, label, mtm, ns, pin, uniform_insets, FixSizeRequest,
    KeycapBadgeRequest, LabelRequest, PinRequest,
};

/// Fade-in duration, in seconds.
const FADE_SECONDS: f64 = 0.1;
/// Scale the HUD grows from while fading in.
const FADE_FROM_SCALE: f64 = 0.96;
/// Corner radius of the HUD, in points.
const CORNER_RADIUS: f64 = 15.0;
/// Space between the HUD's edge and its content.
const PADDING: f64 = 14.0;
/// Narrowest the HUD gets, so a two-entry palette does not look like a chip.
const MIN_COLUMN_WIDTH: f64 = 200.0;
/// Widest a single label may grow before it is truncated.
const MAX_LABEL_WIDTH: f64 = 260.0;
/// Distance from the top or bottom of the screen for the edge placements.
const EDGE_MARGIN: f64 = 72.0;

/// One line of the HUD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HudRow {
    /// The key to press.
    pub key: Key,
    /// The icon to draw.
    pub icon: IconSpec,
    /// The entry's name.
    pub label: String,
    /// Whether the key opens a subpalette (drawn with a chevron).
    pub opens_palette: bool,
}

/// Everything one HUD frame shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HudModel {
    /// The path to the current palette, e.g. `⌘R › M · Messaging`.
    pub breadcrumb: String,
    /// The keys that do something at this level, in palette order.
    pub rows: Vec<HudRow>,
}

/// Parameters of [`HudModel::build`].
#[derive(Clone, Copy, Debug)]
pub struct BuildModelRequest<'a> {
    /// The current configuration.
    pub config: &'a Config,
    /// The palette to show; `None` is the root.
    pub node: Option<EntryId>,
}

impl HudModel {
    /// Describes one palette level. Returns `None` when `node` no longer
    /// exists (the config changed under an open session).
    ///
    /// The rows mirror what the event tap will act on: disabled and keyless
    /// entries are left out, and when two entries share a key only the first
    /// — the one that actually fires — is listed.
    pub fn build(req: BuildModelRequest<'_>) -> Option<HudModel> {
        let BuildModelRequest { config, node } = req;
        let palette = &config.palette;
        let entries = palette.children(node)?;

        let mut breadcrumb = "⌘R".to_owned();
        if let Some(id) = node {
            let mut chain = palette.ancestors(id)?;
            chain.push(id);
            for step in chain {
                let entry = palette.find(step)?;
                breadcrumb.push_str(" › ");
                breadcrumb.push_str(&crumb(entry));
            }
        }

        let mut rows: Vec<HudRow> = Vec::new();
        for entry in entries.iter().filter(|entry| entry.enabled) {
            let Some(key) = entry.key else { continue };
            if rows.iter().any(|row| row.key == key) {
                continue;
            }
            rows.push(HudRow {
                key,
                icon: IconSpec::for_entry(entry),
                label: entry.name.clone(),
                opens_palette: entry.target.is_subpalette(),
            });
        }
        if node.is_none() {
            let quick_assign = config.settings.quick_assign_key;
            if let Some(key) = quick_assign.filter(|key| rows.iter().all(|row| row.key != *key)) {
                rows.push(HudRow {
                    key,
                    icon: IconSpec::Symbol("plus.circle".to_owned()),
                    label: "Add This App…".to_owned(),
                    opens_palette: false,
                });
            }
        }
        Some(HudModel { breadcrumb, rows })
    }
}

fn crumb(entry: &Entry) -> String {
    match entry.key {
        Some(key) => format!("{} · {}", key.keycap(), entry.name),
        None => entry.name.clone(),
    }
}

/// Parameters of [`Hud::show`].
#[derive(Clone, Debug)]
pub struct ShowRequest {
    /// What to show.
    pub model: HudModel,
    /// How to show it.
    pub settings: HudSettings,
}

/// Point sizes that differ between the regular and the compact HUD.
#[derive(Clone, Copy, Debug)]
struct Metrics {
    keycap: f64,
    keycap_font: f64,
    icon: f64,
    label_font: f64,
    row_spacing: f64,
    rows_per_column: usize,
}

impl Metrics {
    fn for_settings(settings: &HudSettings) -> Metrics {
        if settings.compact {
            Metrics {
                keycap: 19.0,
                keycap_font: 11.0,
                icon: 15.0,
                label_font: 12.0,
                row_spacing: 4.0,
                rows_per_column: 14,
            }
        } else {
            Metrics {
                keycap: 24.0,
                keycap_font: 13.0,
                icon: 20.0,
                label_font: 14.0,
                row_spacing: 7.0,
                rows_per_column: 10,
            }
        }
    }
}

/// The HUD window.
pub struct Hud {
    panel: Retained<NSPanel>,
    effect: Retained<NSVisualEffectView>,
    content: Cell<Option<Retained<NSView>>>,
    visible: Cell<bool>,
}

impl fmt::Debug for Hud {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hud")
            .field("visible", &self.visible.get())
            .finish_non_exhaustive()
    }
}

impl Hud {
    /// Creates the (hidden) HUD window.
    pub fn new() -> Hud {
        let mtm = mtm();
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(280.0, 120.0));
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            frame,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            true,
        );
        // SAFETY: the panel is owned by `Hud` through `Retained`; letting
        // AppKit release it on close as well would over-release it.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setLevel(NSStatusWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        panel.setIgnoresMouseEvents(true);
        panel.setHidesOnDeactivate(false);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);

        let effect = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
        effect.setMaterial(NSVisualEffectMaterial::HUDWindow);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        // The panel is never key, so "follows window active state" would
        // render the material in its washed-out inactive form.
        effect.setState(NSVisualEffectState::Active);
        effect.setWantsLayer(true);
        if let Some(layer) = effect.layer() {
            layer.setCornerRadius(CORNER_RADIUS);
            layer.setMasksToBounds(true);
        }
        panel.setContentView(Some(&effect));

        // A 1pt hairline that follows the rounded edge. `NSBox` resolves
        // `separatorColor` at draw time, so it adapts to light and dark.
        let border = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
        border.setBoxType(NSBoxType::Custom);
        border.setTitlePosition(NSTitlePosition::NoTitle);
        border.setFillColor(&NSColor::clearColor());
        border.setBorderColor(&NSColor::separatorColor());
        border.setBorderWidth(1.0);
        border.setCornerRadius(CORNER_RADIUS);
        effect.addSubview(&border);
        pin(PinRequest {
            view: &border,
            to: &effect,
            insets: uniform_insets(0.0),
        });

        Hud {
            panel,
            effect,
            content: Cell::new(None),
            visible: Cell::new(false),
        }
    }

    /// Whether the HUD is on screen.
    pub fn is_visible(&self) -> bool {
        self.visible.get()
    }

    /// Shows the HUD, or updates it in place if it is already visible.
    pub fn show(&self, req: ShowRequest) {
        let ShowRequest { model, settings } = req;
        let content = build_content(ContentRequest {
            model: &model,
            settings: &settings,
        });
        if let Some(old) = self.content.take() {
            old.removeFromSuperview();
        }
        self.effect.addSubview(&content);
        pin(PinRequest {
            view: &content,
            to: &self.effect,
            insets: uniform_insets(PADDING),
        });
        let fitting = content.fittingSize();
        self.content.set(Some(content));

        let size = NSSize::new(
            fitting.width + 2.0 * PADDING,
            fitting.height + 2.0 * PADDING,
        );
        let frame = place(PlaceRequest {
            size,
            position: settings.position,
        });
        self.panel.setFrame_display(frame, true);
        self.panel.invalidateShadow();

        if self.visible.replace(true) {
            return;
        }
        self.panel.setAlphaValue(0.0);
        self.panel.orderFrontRegardless();
        self.fade_in(size);
    }

    /// Takes the HUD off screen immediately.
    pub fn hide(&self) {
        if self.visible.replace(false) {
            self.panel.orderOut(None);
        }
    }

    /// 100 ms opacity fade plus a slight grow from the centre.
    fn fade_in(&self, size: NSSize) {
        let panel = self.panel.clone();
        let changes = RcBlock::new(move |context: NonNull<NSAnimationContext>| {
            // SAFETY: AppKit passes a valid context for the duration of the
            // block.
            unsafe { context.as_ref() }.setDuration(FADE_SECONDS);
            panel.animator().setAlphaValue(1.0);
        });
        NSAnimationContext::runAnimationGroup(&changes);

        let Some(layer) = self.effect.layer() else {
            return;
        };
        let grow = CABasicAnimation::animationWithKeyPath(Some(&ns("transform")));
        let from = scale_about_center(ScaleRequest {
            size,
            scale: FADE_FROM_SCALE,
        });
        let to = scale_about_center(ScaleRequest { size, scale: 1.0 });
        // SAFETY: boxing a plain-data struct by value; no preconditions.
        let (from, to) = unsafe {
            (
                NSValue::valueWithCATransform3D(from),
                NSValue::valueWithCATransform3D(to),
            )
        };
        let from: &AnyObject = &from;
        let to: &AnyObject = &to;
        // SAFETY: a `transform` animation takes `NSValue`-boxed
        // `CATransform3D`s, which is what both values are.
        unsafe {
            grow.setFromValue(Some(from));
            grow.setToValue(Some(to));
        }
        grow.setDuration(FADE_SECONDS);
        // SAFETY: reading an immutable framework constant.
        let ease_out = unsafe { kCAMediaTimingFunctionEaseOut };
        grow.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(ease_out)));
        layer.addAnimation_forKey(&grow, Some(&ns("rightmand.grow")));
    }
}

impl Default for Hud {
    fn default() -> Hud {
        Hud::new()
    }
}

#[cfg(debug_assertions)]
impl Hud {
    /// Renders the HUD's current content to a PNG (see `ui::snapshot`).
    pub fn snapshot(&self, path: std::path::PathBuf) {
        super::snapshot::write_png(super::snapshot::WritePngRequest {
            view: &self.effect,
            path,
        });
    }
}

struct ScaleRequest {
    size: NSSize,
    scale: f64,
}

/// A uniform scale that keeps the centre of a `size`-sized layer fixed.
/// (An AppKit-backed layer is anchored at its corner, so a bare scale would
/// grow from the bottom-left.)
fn scale_about_center(req: ScaleRequest) -> CATransform3D {
    let ScaleRequest { size, scale } = req;
    CATransform3D {
        m11: scale,
        m12: 0.0,
        m13: 0.0,
        m14: 0.0,
        m21: 0.0,
        m22: scale,
        m23: 0.0,
        m24: 0.0,
        m31: 0.0,
        m32: 0.0,
        m33: 1.0,
        m34: 0.0,
        m41: size.width / 2.0 * (1.0 - scale),
        m42: size.height / 2.0 * (1.0 - scale),
        m43: 0.0,
        m44: 1.0,
    }
}

struct PlaceRequest {
    size: NSSize,
    position: HudPosition,
}

/// The HUD's frame on the screen that currently holds the mouse pointer.
fn place(req: PlaceRequest) -> NSRect {
    let PlaceRequest { size, position } = req;
    let mtm = mtm();
    let mouse = NSEvent::mouseLocation();
    let on_screen = |frame: NSRect| {
        mouse.x >= frame.origin.x
            && mouse.x < frame.origin.x + frame.size.width
            && mouse.y >= frame.origin.y
            && mouse.y < frame.origin.y + frame.size.height
    };
    let screen = NSScreen::screens(mtm)
        .iter()
        .find(|screen| on_screen(screen.frame()))
        .or_else(|| NSScreen::mainScreen(mtm));
    let area = match screen {
        Some(screen) => screen.visibleFrame(),
        None => NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0)),
    };
    let x = area.origin.x + (area.size.width - size.width) / 2.0;
    let y = match position {
        HudPosition::Center => area.origin.y + (area.size.height - size.height) / 2.0,
        HudPosition::TopCenter => area.origin.y + area.size.height - size.height - EDGE_MARGIN,
        HudPosition::BottomCenter => area.origin.y + EDGE_MARGIN,
    };
    // Whole points keep the hairline border crisp.
    NSRect::new(NSPoint::new(x.round(), y.round()), size)
}

struct ContentRequest<'a> {
    model: &'a HudModel,
    settings: &'a HudSettings,
}

/// Lays a model out as: breadcrumb, then the rows in one or more columns.
fn build_content(req: ContentRequest<'_>) -> Retained<NSView> {
    let ContentRequest { model, settings } = req;
    let metrics = Metrics::for_settings(settings);
    let mtm = mtm();

    let root = NSStackView::initWithFrame(NSStackView::alloc(mtm), NSRect::ZERO);
    root.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    root.setAlignment(NSLayoutAttribute::Leading);
    root.setSpacing(metrics.row_spacing + 4.0);

    let header = label(LabelRequest {
        text: &model.breadcrumb,
        font: NSFont::systemFontOfSize_weight(metrics.label_font - 2.0, semibold()),
        color: NSColor::secondaryLabelColor(),
    });
    root.addArrangedSubview(&header);

    if model.rows.is_empty() {
        for (text, color) in [
            ("No shortcuts here yet", NSColor::secondaryLabelColor()),
            (
                "Click ⌘ in the menu bar to add some",
                NSColor::tertiaryLabelColor(),
            ),
        ] {
            let line = label(LabelRequest {
                text,
                font: NSFont::systemFontOfSize_weight(metrics.label_font, regular()),
                color,
            });
            root.addArrangedSubview(&line);
        }
        root.widthAnchor()
            .constraintGreaterThanOrEqualToConstant(MIN_COLUMN_WIDTH)
            .setActive(true);
        return Retained::into_super(root);
    }

    let columns = NSStackView::initWithFrame(NSStackView::alloc(mtm), NSRect::ZERO);
    columns.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    columns.setAlignment(NSLayoutAttribute::Top);
    columns.setSpacing(22.0);
    for chunk in model.rows.chunks(metrics.rows_per_column) {
        let column = NSStackView::initWithFrame(NSStackView::alloc(mtm), NSRect::ZERO);
        column.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        column.setAlignment(NSLayoutAttribute::Leading);
        column.setSpacing(metrics.row_spacing);
        column
            .widthAnchor()
            .constraintGreaterThanOrEqualToConstant(MIN_COLUMN_WIDTH)
            .setActive(true);
        for row in chunk {
            let view = build_row(RowRequest {
                row,
                metrics,
                show_icon: settings.show_icons,
            });
            column.addArrangedSubview(&view);
            // Rows span the column so the chevrons line up on the right.
            view.widthAnchor()
                .constraintEqualToAnchor(&column.widthAnchor())
                .setActive(true);
        }
        columns.addArrangedSubview(&column);
    }
    root.addArrangedSubview(&columns);
    Retained::into_super(root)
}

struct RowRequest<'a> {
    row: &'a HudRow,
    metrics: Metrics,
    show_icon: bool,
}

/// `[Keycap] [Icon] [Label] ……… [›]`
fn build_row(req: RowRequest<'_>) -> Retained<NSStackView> {
    let RowRequest {
        row,
        metrics,
        show_icon,
    } = req;
    let mtm = mtm();
    let stack = NSStackView::initWithFrame(NSStackView::alloc(mtm), NSRect::ZERO);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    stack.setAlignment(NSLayoutAttribute::CenterY);
    stack.setSpacing(8.0);

    stack.addArrangedSubview(&build_keycap(KeycapRequest {
        key: row.key,
        metrics,
    }));

    if show_icon {
        match (&row.icon, row.icon.image()) {
            (_, Some(image)) => {
                let view = NSImageView::imageViewWithImage(&image, mtm);
                view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
                view.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
                fix_size(FixSizeRequest {
                    view: &view,
                    side: metrics.icon,
                });
                stack.addArrangedSubview(&view);
            }
            (IconSpec::Emoji(emoji), None) => {
                let view = label(LabelRequest {
                    text: emoji,
                    font: NSFont::systemFontOfSize(metrics.icon - 4.0),
                    color: NSColor::labelColor(),
                });
                view.setAlignment(NSTextAlignment::Center);
                view.widthAnchor()
                    .constraintEqualToConstant(metrics.icon)
                    .setActive(true);
                stack.addArrangedSubview(&view);
            }
            // An unknown symbol name: keep the column aligned with a gap.
            (_, None) => {
                let spacer = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
                fix_size(FixSizeRequest {
                    view: &spacer,
                    side: metrics.icon,
                });
                stack.addArrangedSubview(&spacer);
            }
        }
    }

    let name = label(LabelRequest {
        text: &row.label,
        font: NSFont::systemFontOfSize_weight(metrics.label_font, medium()),
        color: NSColor::labelColor(),
    });
    name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    name.widthAnchor()
        .constraintLessThanOrEqualToConstant(MAX_LABEL_WIDTH)
        .setActive(true);
    // The label absorbs the row's spare width, pushing the chevron right.
    name.setContentHuggingPriority_forOrientation(
        NSLayoutPriorityDefaultLow - 1.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
    stack.addArrangedSubview(&name);

    if row.opens_palette {
        let chevron = label(LabelRequest {
            text: "›",
            font: NSFont::systemFontOfSize_weight(metrics.label_font + 1.0, semibold()),
            color: NSColor::tertiaryLabelColor(),
        });
        chevron.setContentHuggingPriority_forOrientation(
            NSLayoutPriorityRequired,
            NSLayoutConstraintOrientation::Horizontal,
        );
        stack.addArrangedSubview(&chevron);
    }
    stack
}

struct KeycapRequest {
    key: Key,
    metrics: Metrics,
}

/// The key's badge, sized for the HUD.
fn build_keycap(req: KeycapRequest) -> Retained<NSBox> {
    let KeycapRequest { key, metrics } = req;
    keycap_badge(KeycapBadgeRequest {
        text: &key.keycap().to_string(),
        side: metrics.keycap,
        font_size: metrics.keycap_font,
        color: NSColor::labelColor(),
    })
}

fn regular() -> f64 {
    // SAFETY: reading an immutable AppKit constant.
    unsafe { NSFontWeightRegular }
}

fn medium() -> f64 {
    // SAFETY: reading an immutable AppKit constant.
    unsafe { NSFontWeightMedium }
}

fn semibold() -> f64 {
    // SAFETY: reading an immutable AppKit constant.
    unsafe { NSFontWeightSemibold }
}

#[cfg(test)]
mod tests {
    use rightmand_core::palette::{NewEntryRequest, Palette, SubpaletteTarget, Target, UrlTarget};

    use super::*;

    fn url(key: char, name: &str) -> Entry {
        Entry::new(NewEntryRequest {
            key: Key::new(key),
            name: name.to_owned(),
            target: Target::Url(UrlTarget {
                url: "https://example.com".to_owned(),
            }),
        })
    }

    fn sample() -> (Config, EntryId, EntryId) {
        let deep = Entry::new(NewEntryRequest {
            key: Key::new('d'),
            name: "Deep".to_owned(),
            target: Target::Subpalette(SubpaletteTarget {
                entries: vec![url('z', "Zed")],
            }),
        });
        let deep_id = deep.id;
        let messaging = Entry::new(NewEntryRequest {
            key: Key::new('m'),
            name: "Messaging".to_owned(),
            target: Target::Subpalette(SubpaletteTarget {
                entries: vec![url('s', "Slack"), deep],
            }),
        });
        let messaging_id = messaging.id;
        let mut ghost = url('g', "Ghost");
        ghost.enabled = false;
        let mut keyless = url('k', "Keyless");
        keyless.key = None;
        let config = Config {
            palette: Palette {
                entries: vec![
                    url('s', "Safari"),
                    messaging,
                    ghost,
                    keyless,
                    url('s', "Shadowed"),
                ],
            },
            ..Config::default()
        };
        (config, messaging_id, deep_id)
    }

    fn labels(model: &HudModel) -> Vec<&str> {
        model.rows.iter().map(|row| row.label.as_str()).collect()
    }

    #[test]
    fn root_lists_only_keys_that_fire() {
        let (config, _, _) = sample();
        let model = HudModel::build(BuildModelRequest {
            config: &config,
            node: None,
        })
        .expect("root exists");
        assert_eq!(model.breadcrumb, "⌘R");
        assert_eq!(labels(&model), ["Safari", "Messaging"]);
        assert!(model.rows[1].opens_palette);
        assert!(!model.rows[0].opens_palette);
    }

    #[test]
    fn breadcrumb_follows_the_path() {
        let (config, messaging, deep) = sample();
        let model = HudModel::build(BuildModelRequest {
            config: &config,
            node: Some(messaging),
        })
        .expect("messaging exists");
        assert_eq!(model.breadcrumb, "⌘R › M · Messaging");
        assert_eq!(labels(&model), ["Slack", "Deep"]);

        let model = HudModel::build(BuildModelRequest {
            config: &config,
            node: Some(deep),
        })
        .expect("deep exists");
        assert_eq!(model.breadcrumb, "⌘R › M · Messaging › D · Deep");
        assert_eq!(labels(&model), ["Zed"]);
    }

    #[test]
    fn quick_assign_row_appears_only_at_root_and_only_when_free() {
        let (mut config, messaging, _) = sample();
        config.settings.quick_assign_key = Key::new('=');
        let root = HudModel::build(BuildModelRequest {
            config: &config,
            node: None,
        })
        .expect("root exists");
        assert_eq!(root.rows.last().map(|row| row.key), Key::new('='));
        let nested = HudModel::build(BuildModelRequest {
            config: &config,
            node: Some(messaging),
        })
        .expect("messaging exists");
        assert!(nested.rows.iter().all(|row| Some(row.key) != Key::new('=')));

        config.settings.quick_assign_key = Key::new('s');
        let root = HudModel::build(BuildModelRequest {
            config: &config,
            node: None,
        })
        .expect("root exists");
        assert_eq!(labels(&root), ["Safari", "Messaging"]);
    }

    #[test]
    fn vanished_palette_yields_no_model() {
        let (config, _, _) = sample();
        let gone = EntryId::fresh();
        assert_eq!(
            HudModel::build(BuildModelRequest {
                config: &config,
                node: Some(gone),
            }),
            None
        );
    }

    #[test]
    fn scaling_keeps_the_centre_fixed() {
        let size = NSSize::new(200.0, 100.0);
        let t = scale_about_center(ScaleRequest { size, scale: 0.5 });
        // The centre (100, 50) maps to itself: x' = x * m11 + m41.
        assert!((100.0 * t.m11 + t.m41 - 100.0).abs() < 1e-9);
        assert!((50.0 * t.m22 + t.m42 - 50.0).abs() < 1e-9);
        let identity = scale_about_center(ScaleRequest { size, scale: 1.0 });
        assert_eq!((identity.m41, identity.m42), (0.0, 0.0));
    }
}
