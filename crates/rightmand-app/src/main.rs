//! RightMand — a launcher that lives on the Right Command key.
//!
//! Hold Right ⌘ and press a key to launch or focus an app, open a file, run
//! a script or step into a nested palette. Left ⌘ is never touched.
//!
//! The binary is a plain AppKit application written against the `objc2`
//! bindings: no web view, no cross-platform UI toolkit, no helper process.
//! `rightmand-core` holds the portable logic (configuration, palette tree,
//! key state machine); this crate is the macOS shell around it.

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod logging;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod ui;

#[cfg(target_os = "macos")]
fn main() {
    use objc2::runtime::ProtocolObject;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    if let Some(flag) = std::env::args().nth(1) {
        match flag.as_str() {
            "--version" | "-V" => {
                println!("rightmand {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!(
                    "rightmand {}\n\n\
                     A macOS launcher driven by the Right Command key.\n\
                     Run it without arguments; it lives in the menu bar.\n\n\
                     Environment:\n  \
                     RIGHTMAND_CONFIG  path of the config file to use\n  \
                     RIGHTMAND_LOG     log level: off, warn, info (default), debug, trace",
                    env!("CARGO_PKG_VERSION")
                );
                return;
            }
            // Finder passes `-psn_…` on some systems; ignore unknown flags.
            _ => {}
        }
    }

    logging::init();
    let mtm = MainThreadMarker::new().expect("main() runs on the main thread");
    let application = NSApplication::sharedApplication(mtm);
    // Also declared in Info.plist (`LSUIElement`); set here so an unbundled
    // `cargo run` binary behaves the same way.
    application.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate = delegate::AppDelegate::new();
    application.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    application.run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("RightMand only runs on macOS.");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
mod delegate {
    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, NSObjectProtocol};
    use objc2::{define_class, msg_send, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSApplicationDelegate};
    use objc2_foundation::NSNotification;

    use crate::app::App;
    use crate::ui::menubar;
    use crate::ui::mtm;

    define_class!(
        // SAFETY:
        // - `NSObject` has no subclassing requirements.
        // - `AppDelegate` does not implement `Drop`.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "RightMandAppDelegate"]
        pub struct AppDelegate;

        // SAFETY: `NSObjectProtocol` has no safety requirements.
        unsafe impl NSObjectProtocol for AppDelegate {}

        // SAFETY: the method signatures match the protocol's.
        unsafe impl NSApplicationDelegate for AppDelegate {
            #[unsafe(method(applicationDidFinishLaunching:))]
            fn did_finish_launching(&self, _notification: &NSNotification) {
                menubar::install_main_menu();
                if App::start().is_none() {
                    log::warn!("another RightMand instance is already running; quitting");
                    NSApplication::sharedApplication(mtm()).terminate(None);
                }
            }

            /// Stores whatever is still being typed in the editor.
            #[unsafe(method(applicationWillTerminate:))]
            fn will_terminate(&self, _notification: &NSNotification) {
                if let Some(app) = App::try_shared() {
                    app.editor().flush();
                }
            }

            /// Launching RightMand again (Finder, Spotlight, `open`) while it
            /// runs opens the editor: the app has no Dock icon to click.
            #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
            fn should_handle_reopen(&self, _sender: &NSApplication, _visible: bool) -> bool {
                if let Some(app) = App::try_shared() {
                    app.open_editor();
                }
                true
            }
        }
    );

    impl AppDelegate {
        pub fn new() -> Retained<AppDelegate> {
            let this = AppDelegate::alloc(mtm()).set_ivars(());
            // SAFETY: `NSObject`'s `init` takes no arguments and returns
            // `self`.
            unsafe { msg_send![super(this), init] }
        }
    }
}
