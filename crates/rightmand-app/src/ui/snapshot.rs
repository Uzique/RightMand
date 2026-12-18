//! Development aid: render RightMand's views to PNG files.
//!
//! Compiled into debug builds only. Running
//!
//! ```sh
//! RIGHTMAND_SNAPSHOT_DIR=/tmp/shots RIGHTMAND_CONFIG=/tmp/shots/config.toml \
//!     cargo run -p rightmand-app
//! ```
//!
//! writes the HUD and both editor tabs as images and quits. The views are
//! drawn off screen through AppKit's display cache, so this needs neither
//! Screen Recording nor Accessibility permission — handy for reviewing a UI
//! change in a pull request, or on a machine where the app is not trusted.
//! (Behind-window blur is not captured; materials render as flat colour.)

use std::path::PathBuf;

use block2::RcBlock;
use objc2_app_kit::{
    NSAppearanceCustomization, NSBitmapImageFileType, NSColor, NSGraphicsContext, NSRectFill,
    NSView,
};
use objc2_foundation::NSDictionary;

use super::ns;

/// Parameters of [`write_png`].
#[derive(Debug)]
pub struct WritePngRequest<'a> {
    /// The view to render, with its current size.
    pub view: &'a NSView,
    /// Where to write the image.
    pub path: PathBuf,
}

/// Renders a view (and its subviews) to a PNG file.
pub fn write_png(req: WritePngRequest<'_>) {
    let WritePngRequest { view, path } = req;
    view.layoutSubtreeIfNeeded();
    let bounds = view.bounds();
    let Some(bitmap) = view.bitmapImageRepForCachingDisplayInRect(bounds) else {
        log::warn!("no bitmap for {}", path.display());
        return;
    };
    // The display cache starts out transparent; paint what the window would
    // have painted behind the view, in the view's own appearance.
    let fill = RcBlock::new(|| {
        let previous = NSGraphicsContext::currentContext();
        NSGraphicsContext::setCurrentContext(
            NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap).as_deref(),
        );
        NSColor::windowBackgroundColor().setFill();
        NSRectFill(bounds);
        NSGraphicsContext::setCurrentContext(previous.as_deref());
    });
    view.effectiveAppearance()
        .performAsCurrentDrawingAppearance(&fill);
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);
    // SAFETY: an empty properties dictionary is valid for PNG output.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    };
    let written =
        png.is_some_and(|data| data.writeToFile_atomically(&ns(&path.to_string_lossy()), true));
    if written {
        log::info!("wrote {}", path.display());
    } else {
        log::warn!("could not write {}", path.display());
    }
}
