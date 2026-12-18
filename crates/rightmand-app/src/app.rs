//! The application object: owns the configuration and wires the event tap
//! to the launcher and the UI.
//!
//! # Threads
//!
//! [`App`] lives on the main thread and is reached through [`App::shared`].
//! The event tap thread shares exactly two things with it — the state
//! machine (behind a mutex held for microseconds) and the lock-free keymap —
//! and reports back by dispatching [`TapSignal`]s to the main queue.
//!
//! # Borrowing
//!
//! The configuration sits in a `RefCell`. [`App::read`] and [`App::edit`]
//! take closures so a borrow can never outlive a call; the closures must not
//! call back into AppKit (which could re-enter and borrow again).

use std::cell::{Cell, RefCell};
use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAlert, NSApplication, NSBeep, NSModalResponseOK, NSOpenPanel, NSSavePanel, NSWorkspace,
    NSWorkspaceDidWakeNotification,
};
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationName, NSObject,
    NSObjectProtocol, NSTimer,
};
use rightmand_core::config::{default_config_path, Config, ConfigFormat};
use rightmand_core::key::{Key, KeyCode};
use rightmand_core::palette::{
    AppRef, AppTarget, BookmarkedPath, Entry, EntryId, InsertRequest, NewEntryRequest, Target,
};
use rightmand_core::state_machine::{Effect, Effects, StateMachine};

use crate::macos::event_tap::{EventTap, StartRequest, TapSignal, TapStats};
use crate::macos::keymap::Keymap;
use crate::macos::launcher::{Launcher, OpenAppRequest, OpenFileRequest, OpenUrlRequest};
use crate::macos::notify::{self, Notice};
use crate::macos::scripts::{self, RunAppleScriptRequest, RunShellRequest};
use crate::macos::{apps, bookmark, login_item, permissions};
use crate::ui::editor::{Editor, EditorTab};
use crate::ui::hud::{BuildModelRequest, Hud, HudModel, ShowRequest};
use crate::ui::menubar::MenuBar;
use crate::ui::recorder::Recorder;
use crate::ui::{icons, mtm, ns};

/// How often to re-check Accessibility permission while it is missing.
const PERMISSION_POLL_SECONDS: f64 = 2.0;
/// Posted (system-wide) when the selected keyboard input source changes.
const INPUT_SOURCE_CHANGED: &str = "com.apple.Carbon.TISNotifySelectedKeyboardInputSourceChanged";
/// Overrides the config file location; used for development and testing.
const CONFIG_ENV: &str = "RIGHTMAND_CONFIG";

thread_local! {
    static APP: Cell<Option<&'static App>> = const { Cell::new(None) };
}

/// What RightMand is doing right now, for the menu bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The tap is running and shortcuts work.
    Active,
    /// The user paused RightMand from the menu.
    Paused,
    /// Accessibility permission has not been granted.
    NeedsAccessibility,
    /// Another app holds Secure Input; macOS is withholding keystrokes.
    SecureInput,
}

/// Parameters of [`App::assign`].
#[derive(Clone, Debug)]
pub struct AssignRequest {
    /// The application to bind.
    pub app: AppRef,
    /// The key to bind it to, in the root palette.
    pub key: Key,
}

/// Where the HUD is in its show-delay cycle.
#[derive(Clone, Copy, Debug, Default)]
struct HudSession {
    /// The palette the session is in (`None` = root).
    node: Option<EntryId>,
    /// The ticket of the pending delayed show, if one is scheduled.
    pending: Option<u64>,
}

/// The running application.
pub struct App {
    config_path: PathBuf,
    config: RefCell<Config>,
    machine: Arc<Mutex<StateMachine>>,
    keymap: Arc<Keymap>,
    tap: RefCell<Option<EventTap>>,
    permission_timer: RefCell<Option<Retained<NSTimer>>>,
    observers: RefCell<Vec<Retained<NSObject>>>,
    launcher: Launcher,
    hud: Hud,
    hud_session: Cell<HudSession>,
    next_ticket: Cell<u64>,
    menubar: MenuBar,
    editor: Editor,
    recorder: Recorder,
    /// Held for the life of the process; see [`acquire_instance_lock`].
    _instance_lock: Option<File>,
}

impl fmt::Debug for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("App")
            .field("config_path", &self.config_path)
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl App {
    /// Builds the application and starts everything. Call once, from
    /// `applicationDidFinishLaunching:`.
    ///
    /// Returns `None` when another instance already owns the config, in
    /// which case the caller should quit.
    pub fn start() -> Option<&'static App> {
        let config_path = config_path();
        let instance_lock = match acquire_instance_lock(&config_path) {
            InstanceLock::Acquired(file) => Some(file),
            InstanceLock::Unavailable => None,
            InstanceLock::HeldByAnotherInstance => return None,
        };
        let loaded = load_or_create(&config_path);
        let index = Arc::new(loaded.config.build_index());
        let app: &'static App = Box::leak(Box::new(App {
            config_path,
            config: RefCell::new(loaded.config),
            machine: Arc::new(Mutex::new(StateMachine::new(index))),
            keymap: Arc::new(Keymap::new()),
            tap: RefCell::new(None),
            permission_timer: RefCell::new(None),
            observers: RefCell::new(Vec::new()),
            launcher: Launcher::new(),
            hud: Hud::new(),
            hud_session: Cell::new(HudSession::default()),
            next_ticket: Cell::new(1),
            menubar: MenuBar::new(),
            editor: Editor::new(),
            recorder: Recorder::new(),
            _instance_lock: instance_lock,
        }));
        APP.with(|slot| slot.set(Some(app)));

        log::info!("keymap source: {:?}", app.keymap.reload());
        app.warm_icons();
        app.observe_system();
        let tap_started = app.start_tap();
        if !tap_started {
            permissions::prompt_for_accessibility();
            app.poll_for_permission();
        }
        app.menubar.refresh();
        #[cfg(debug_assertions)]
        if let Some(dir) = std::env::var_os("RIGHTMAND_SNAPSHOT_DIR") {
            app.snapshot(Path::new(&dir));
            NSApplication::sharedApplication(mtm()).terminate(None);
            return Some(app);
        }
        // A first launch has nothing to show but a menu bar icon, and
        // without Accessibility nothing works at all: either way, open the
        // window that says what to do next.
        if loaded.first_run || !tap_started {
            app.open_editor();
        }
        Some(app)
    }

    /// The application object.
    ///
    /// # Panics
    ///
    /// When called off the main thread or before [`App::start`]; both are
    /// programming errors.
    pub fn shared() -> &'static App {
        APP.with(Cell::get)
            .expect("App::shared is called on the main thread after App::start")
    }

    /// Runs `f` with the current configuration.
    pub fn read<R>(&self, f: impl FnOnce(&Config) -> R) -> R {
        f(&self.config.borrow())
    }

    /// Changes the configuration, then saves it and hands the new palette to
    /// the event tap. Callers refresh whatever UI shows the changed data.
    pub fn edit(&self, change: impl FnOnce(&mut Config)) {
        change(&mut self.config.borrow_mut());
        self.commit();
    }

    /// The current state, for the menu bar.
    pub fn status(&self) -> Status {
        if self.tap.borrow().is_none() {
            Status::NeedsAccessibility
        } else if self.lock_machine().is_paused() {
            Status::Paused
        } else if permissions::secure_input_active() {
            Status::SecureInput
        } else {
            Status::Active
        }
    }

    /// Pauses or resumes shortcut handling. While paused, Right ⌘ behaves
    /// exactly like Left ⌘.
    pub fn toggle_pause(&self) {
        let effects = {
            let mut machine = self.lock_machine();
            let paused = !machine.is_paused();
            machine.set_paused(paused)
        };
        self.apply(effects);
        self.menubar.refresh();
    }

    /// Opens (or brings forward) the editor window on its list of
    /// shortcuts.
    pub fn open_editor(&self) {
        NSApplication::sharedApplication(mtm()).activate();
        self.editor.show_tab(EditorTab::Shortcuts);
    }

    /// Starts recording a key for the frontmost application.
    pub fn quick_assign(&self) {
        match apps::frontmost() {
            Some(app) => self.recorder.begin(app),
            None => NSBeep(),
        }
    }

    /// Binds an application to a key in the root palette, replacing nothing:
    /// the recorder only offers free keys.
    pub fn assign(&self, req: AssignRequest) {
        let AssignRequest { app, key } = req;
        let entry = Entry::new(NewEntryRequest {
            key: Some(key),
            name: app.location.display_name(),
            target: Target::App(AppTarget { app, repress: None }),
        });
        self.edit(|config| {
            // Inserting at the root cannot fail.
            let _ = config.palette.insert(InsertRequest {
                entry,
                parent: None,
                index: None,
            });
        });
        self.editor.reload();
    }

    /// The binding key a physical key produces on the ASCII-capable layout.
    pub fn resolve_key(&self, keycode: KeyCode) -> Option<Key> {
        self.keymap.resolve(keycode)
    }

    /// Asks where to save, then writes the configuration as TOML or JSON
    /// according to the chosen file extension.
    pub fn export_config(&self) {
        NSApplication::sharedApplication(mtm()).activate();
        let panel = NSSavePanel::savePanel(mtm());
        panel.setTitle(Some(&ns("Export RightMand Configuration")));
        panel.setMessage(Some(&ns(
            "Use a .toml or .json extension to choose the format.",
        )));
        panel.setNameFieldStringValue(&ns("rightmand-config.toml"));
        panel.setCanCreateDirectories(true);
        if panel.runModal() != NSModalResponseOK {
            return;
        }
        let Some(mut path) = panel.URL().and_then(|url| bookmark::url_path(&url)) else {
            return;
        };
        let format = ConfigFormat::from_path(&path).unwrap_or_else(|| {
            path.as_mut_os_string().push(".toml");
            ConfigFormat::Toml
        });
        let written = self
            .read(|config| config.to_text(format))
            .map_err(|error| error.to_string())
            .and_then(|text| std::fs::write(&path, text).map_err(|error| error.to_string()));
        if let Err(message) = written {
            alert(AlertRequest {
                title: "The configuration could not be exported.",
                detail: &message,
            });
        }
    }

    /// Asks for a `.toml` or `.json` file and replaces the configuration
    /// with it. The previous configuration is kept next to the live one as
    /// `config.backup.toml`.
    pub fn import_config(&self) {
        NSApplication::sharedApplication(mtm()).activate();
        let panel = NSOpenPanel::openPanel(mtm());
        panel.setTitle(Some(&ns("Import RightMand Configuration")));
        panel.setMessage(Some(&ns(
            "Choose a .toml or .json file. It replaces your current palettes and settings.",
        )));
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        if panel.runModal() != NSModalResponseOK {
            return;
        }
        let Some(path) = panel.URL().and_then(|url| bookmark::url_path(&url)) else {
            return;
        };
        match Config::load(&path) {
            Ok(imported) => {
                let backup = self.config_path.with_file_name("config.backup.toml");
                if let Err(error) = self.read(|config| config.save(&backup)) {
                    log::warn!("could not write {}: {error}", backup.display());
                }
                self.edit(|config| *config = imported);
                icons::forget_file_icons();
                self.editor.reload();
            }
            Err(error) => alert(AlertRequest {
                title: "The configuration could not be imported.",
                detail: &error.to_string(),
            }),
        }
    }

    /// Turns Launch at Login on or off, reporting a failure in an alert.
    pub fn toggle_login_item(&self) {
        let enable = !login_item::state().is_on();
        if let Err(message) = login_item::set_enabled(enable) {
            NSApplication::sharedApplication(mtm()).activate();
            alert(AlertRequest {
                title: "Launch at Login could not be changed.",
                detail: &message,
            });
        }
    }

    /// Makes sure the tap is alive; called whenever the menu opens.
    pub fn check_tap(&self) {
        if self.tap.borrow().is_none() {
            self.start_tap();
            return;
        }
        let reenabled = self
            .tap
            .borrow()
            .as_ref()
            .is_some_and(EventTap::ensure_enabled);
        if reenabled {
            log::warn!("the event tap was found disabled and has been re-enabled");
            self.end_hud_session();
        }
    }

    /// Carries out one report from the event tap thread.
    pub fn handle_signal(&self, signal: TapSignal) {
        match signal {
            TapSignal::Effect(effect) => self.perform(effect),
            TapSignal::Reenabled(reason) => {
                let stats = self.tap.borrow().as_ref().map(EventTap::stats);
                log::warn!(
                    "macOS disabled the event tap ({reason:?}); it has been re-enabled. \
                     Callback stats so far: {stats:?}"
                );
            }
        }
    }

    fn lock_machine(&self) -> MutexGuard<'_, StateMachine> {
        self.machine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Saves the configuration and gives the event tap the new palette.
    fn commit(&self) {
        let (saved, index) = {
            let config = self.config.borrow();
            (config.save(&self.config_path), config.build_index())
        };
        if let Err(error) = saved {
            notify::post(Notice {
                title: "RightMand could not save its configuration".to_owned(),
                body: error.to_string(),
            });
        }
        let effects = self.lock_machine().set_index(Arc::new(index));
        self.apply(effects);
        self.warm_icons();
        if self.hud.is_visible() {
            self.show_hud();
        }
    }

    fn apply(&self, effects: Effects) {
        for effect in effects.iter() {
            self.perform(effect);
        }
    }

    fn perform(&self, effect: Effect) {
        match effect {
            Effect::SessionStarted => {
                self.hud_session.set(HudSession::default());
                self.schedule_hud();
            }
            Effect::ShowPalette(node) => {
                let session = self.hud_session.get();
                self.hud_session.set(HudSession { node, ..session });
                if self.hud.is_visible() {
                    self.show_hud();
                } else if session.pending.is_none() {
                    // The HUD was dismissed by a launch earlier in this hold;
                    // navigating again earns it back after the usual delay.
                    self.schedule_hud();
                }
            }
            Effect::Trigger(id) => {
                self.dismiss_hud();
                self.trigger(id);
            }
            Effect::QuickAssign => {
                self.dismiss_hud();
                self.quick_assign();
            }
            Effect::Reject => NSBeep(),
            Effect::SessionEnded => {
                self.end_hud_session();
                log::debug!("session ended; event tap so far: {:?}", self.tap_stats());
            }
        }
    }

    /// Shows the HUD after the configured delay, unless the session ends or
    /// launches something first. A fast chord therefore never flashes it.
    fn schedule_hud(&self) {
        let delay_ms = self.read(|config| config.settings.hud.delay_ms);
        if delay_ms == 0 {
            self.show_hud();
            return;
        }
        let ticket = self.next_ticket.get();
        self.next_ticket.set(ticket + 1);
        let session = self.hud_session.get();
        self.hud_session.set(HudSession {
            pending: Some(ticket),
            ..session
        });
        let when = DispatchTime::try_from(Duration::from_millis(u64::from(delay_ms)))
            .unwrap_or(DispatchTime::NOW);
        let scheduled = DispatchQueue::main().after(when, move || {
            let app = App::shared();
            if app.hud_session.get().pending == Some(ticket) {
                app.show_hud();
            }
        });
        if scheduled.is_err() {
            self.show_hud();
        }
    }

    fn show_hud(&self) {
        let session = self.hud_session.get();
        self.hud_session.set(HudSession {
            pending: None,
            ..session
        });
        let request = self.read(|config| {
            let model = HudModel::build(BuildModelRequest {
                config,
                node: session.node,
            })?;
            Some(ShowRequest {
                model,
                settings: config.settings.hud,
            })
        });
        match request {
            Some(request) => self.hud.show(request),
            None => self.hud.hide(),
        }
    }

    /// Hides the HUD and cancels a pending show, keeping the session's
    /// position in the palette tree.
    fn dismiss_hud(&self) {
        let session = self.hud_session.get();
        self.hud_session.set(HudSession {
            pending: None,
            ..session
        });
        self.hud.hide();
    }

    fn end_hud_session(&self) {
        self.hud_session.set(HudSession::default());
        self.hud.hide();
        self.launcher.end_session();
    }

    /// Runs an entry's target.
    fn trigger(&self, id: EntryId) {
        let Some((entry, settings)) = self.read(|config| {
            let entry = config.palette.find(id)?.clone();
            Some((entry, config.settings.clone()))
        }) else {
            return;
        };
        let name = entry.name.as_str();
        let refreshed = match &entry.target {
            Target::App(target) => self.launcher.open_app(OpenAppRequest {
                name,
                target,
                default_repress: settings.repress,
            }),
            Target::File(target) => self.launcher.open_file(OpenFileRequest { name, target }),
            Target::Url(target) => {
                self.launcher.open_url(OpenUrlRequest { name, target });
                None
            }
            Target::Shell(target) => {
                scripts::run_shell(RunShellRequest {
                    name: entry.name.clone(),
                    target: target.clone(),
                    shell: settings.shell.clone(),
                });
                None
            }
            Target::AppleScript(target) => {
                scripts::run_applescript(RunAppleScriptRequest {
                    name: entry.name.clone(),
                    target: target.clone(),
                });
                None
            }
            // The state machine enters subpalettes; it never triggers them.
            Target::Subpalette(_) => None,
        };
        if let Some(location) = refreshed {
            self.store_location(StoreLocationRequest { id, location });
        }
    }

    /// Writes a corrected file location back into the config after a
    /// bookmark revealed that the file moved.
    fn store_location(&self, req: StoreLocationRequest) {
        let StoreLocationRequest { id, location } = req;
        log::info!("entry target moved to {}", location.path);
        self.edit(
            |config| match config.palette.find_mut(id).map(|entry| &mut entry.target) {
                Some(Target::App(target)) => target.app.location = location,
                Some(Target::File(target)) => target.location = location,
                _ => {}
            },
        );
        self.editor.reload();
    }

    /// Creates the event tap. Returns whether it is running afterwards.
    fn start_tap(&self) -> bool {
        if self.tap.borrow().is_some() {
            return true;
        }
        if !permissions::accessibility_trusted() {
            return false;
        }
        let started = EventTap::start(StartRequest {
            machine: Arc::clone(&self.machine),
            keymap: Arc::clone(&self.keymap),
            sink: Box::new(|signal| {
                DispatchQueue::main().exec_async(move || App::shared().handle_signal(signal));
            }),
        });
        match started {
            Ok(tap) => {
                log::info!("event tap started");
                *self.tap.borrow_mut() = Some(tap);
                if let Some(timer) = self.permission_timer.borrow_mut().take() {
                    timer.invalidate();
                }
                self.menubar.refresh();
                true
            }
            Err(error) => {
                log::warn!("{error}");
                false
            }
        }
    }

    /// Re-checks Accessibility every couple of seconds until it is granted.
    /// The timer exists only while permission is missing, so a working
    /// RightMand has no periodic wake-ups at all.
    fn poll_for_permission(&self) {
        let tick = RcBlock::new(|_timer: NonNull<NSTimer>| {
            App::shared().start_tap();
        });
        // SAFETY: the block only touches main-thread state, and a scheduled
        // timer fires on the thread that scheduled it — the main thread.
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                PERMISSION_POLL_SECONDS,
                true,
                &tick,
            )
        };
        timer.setTolerance(PERMISSION_POLL_SECONDS / 2.0);
        *self.permission_timer.borrow_mut() = Some(timer);
    }

    /// Subscribes to the two system events RightMand reacts to: keyboard
    /// layout changes (rebuild the keymap) and wake from sleep (make sure
    /// the tap survived).
    fn observe_system(&self) {
        let on_layout_change = RcBlock::new(|_note: NonNull<NSNotification>| {
            let source = App::shared().keymap.reload();
            log::info!("keyboard layout changed; keymap source: {source:?}");
        });
        let layout_name = NSNotificationName::from_str(INPUT_SOURCE_CHANGED);
        // SAFETY: the block is `'static`, only touches main-thread state and
        // is delivered on the main queue as requested.
        let layout_token = unsafe {
            NSDistributedNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(&layout_name),
                    None,
                    Some(&objc2_foundation::NSOperationQueue::mainQueue()),
                    &on_layout_change,
                )
        };

        let on_wake = RcBlock::new(|_note: NonNull<NSNotification>| {
            App::shared().check_tap();
        });
        // SAFETY: as above; `NSWorkspaceDidWakeNotification` is an immutable
        // framework constant.
        let wake_token = unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceDidWakeNotification),
                    None,
                    Some(&objc2_foundation::NSOperationQueue::mainQueue()),
                    &on_wake,
                )
        };
        let mut observers = self.observers.borrow_mut();
        observers.push(token_object(layout_token));
        observers.push(token_object(wake_token));
    }

    /// The application object, or `None` before [`App::start`] has run (or
    /// after it refused to start).
    pub fn try_shared() -> Option<&'static App> {
        APP.with(Cell::get)
    }

    /// The menu bar item.
    pub fn menubar(&self) -> &MenuBar {
        &self.menubar
    }

    /// The quick-assign recorder.
    pub fn recorder(&self) -> &Recorder {
        &self.recorder
    }

    /// The palette editor.
    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    /// Where the configuration file lives.
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// Event tap timing, when the tap is running.
    pub fn tap_stats(&self) -> Option<TapStats> {
        self.tap.borrow().as_ref().map(EventTap::stats)
    }

    /// Loads every entry's icon into the cache.
    fn warm_icons(&self) {
        let specs = self.read(|config| {
            let entries = config.palette.all_entries();
            entries
                .iter()
                .map(|entry| icons::IconSpec::for_entry(entry))
                .collect::<Vec<_>>()
        });
        icons::warm(&specs);
    }

    /// Renders the HUD (every palette level, regular and compact) and the
    /// editor to PNG files in `dir`. Debug builds only; see `ui::snapshot`.
    #[cfg(debug_assertions)]
    pub fn snapshot(&self, dir: &Path) {
        let mut nodes: Vec<(String, Option<EntryId>)> = vec![("root".to_owned(), None)];
        nodes.extend(self.read(|config| {
            let entries = config.palette.all_entries();
            entries
                .iter()
                .filter(|entry| entry.target.is_subpalette())
                .map(|entry| (entry.name.to_lowercase().replace(' ', "-"), Some(entry.id)))
                .collect::<Vec<_>>()
        }));
        for compact in [false, true] {
            for (name, node) in &nodes {
                let request = self.read(|config| {
                    let model = HudModel::build(BuildModelRequest {
                        config,
                        node: *node,
                    })?;
                    let mut settings = config.settings.hud;
                    settings.compact = compact;
                    Some(ShowRequest { model, settings })
                });
                if let Some(request) = request {
                    self.hud.show(request);
                    let suffix = if compact { "-compact" } else { "" };
                    self.hud
                        .snapshot(dir.join(format!("hud-{name}{suffix}.png")));
                }
            }
        }
        self.hud.hide();
        self.recorder.snapshot(dir);
        self.editor.snapshot(dir);
    }

    /// Opens (or brings forward) the editor window on its Settings tab.
    pub fn open_settings(&self) {
        NSApplication::sharedApplication(mtm()).activate();
        self.editor.show_tab(EditorTab::Settings);
    }
}

struct StoreLocationRequest {
    id: EntryId,
    location: BookmarkedPath,
}

/// Erases an observer token's protocol type so tokens can share a `Vec`.
fn token_object(token: Retained<impl NSObjectProtocol + objc2::Message>) -> Retained<NSObject> {
    // SAFETY: notification-centre tokens are opaque `NSObject` instances;
    // they are only retained here to keep the observation alive.
    unsafe { Retained::cast_unchecked(token) }
}

/// Parameters of [`alert`].
#[derive(Clone, Copy, Debug)]
pub struct AlertRequest<'a> {
    /// The bold first line.
    pub title: &'a str,
    /// The explanation under it.
    pub detail: &'a str,
}

/// Shows a modal alert with a single OK button.
pub fn alert(req: AlertRequest<'_>) {
    let alert = NSAlert::new(mtm());
    alert.setMessageText(&ns(req.title));
    alert.setInformativeText(&ns(req.detail));
    alert.runModal();
}

fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os(CONFIG_ENV).filter(|value| !value.is_empty()) {
        return PathBuf::from(path);
    }
    default_config_path(&bookmark::expand_tilde("~"))
}

struct LoadedConfig {
    config: Config,
    first_run: bool,
}

/// Reads the config, creating an empty one on first launch. A file
/// that cannot be parsed is moved aside (never overwritten) and reported.
fn load_or_create(path: &Path) -> LoadedConfig {
    if !path.exists() {
        let config = Config::default();
        if let Err(error) = config.save(path) {
            log::warn!("could not create {}: {error}", path.display());
        }
        return LoadedConfig {
            config,
            first_run: true,
        };
    }
    match Config::load(path) {
        Ok(config) => LoadedConfig {
            config,
            first_run: false,
        },
        Err(error) => {
            let mut aside = path.as_os_str().to_owned();
            aside.push(".invalid");
            let aside = PathBuf::from(aside);
            let kept = std::fs::rename(path, &aside).is_ok();
            notify::post(Notice {
                title: "RightMand could not read its configuration".to_owned(),
                body: if kept {
                    format!(
                        "{error} The file was kept as {} and RightMand started with no shortcuts.",
                        aside.display()
                    )
                } else {
                    format!("{error} RightMand started with no shortcuts.")
                },
            });
            let config = Config::default();
            if kept {
                if let Err(error) = config.save(path) {
                    log::warn!("could not write {}: {error}", path.display());
                }
            }
            LoadedConfig {
                config,
                first_run: false,
            }
        }
    }
}

enum InstanceLock {
    Acquired(File),
    /// The lock file could not be created; run without the guarantee rather
    /// than refuse to start.
    Unavailable,
    HeldByAnotherInstance,
}

/// Takes an exclusive advisory lock next to the config file. Two instances
/// would each install an event tap and launch everything twice.
fn acquire_instance_lock(config_path: &Path) -> InstanceLock {
    let Some(dir) = config_path.parent() else {
        return InstanceLock::Unavailable;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return InstanceLock::Unavailable;
    }
    let Ok(file) = File::create(dir.join(".instance.lock")) else {
        return InstanceLock::Unavailable;
    };
    match file.try_lock() {
        Ok(()) => InstanceLock::Acquired(file),
        Err(std::fs::TryLockError::WouldBlock) => InstanceLock::HeldByAnotherInstance,
        Err(std::fs::TryLockError::Error(_)) => InstanceLock::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rightmand-app-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn first_launch_writes_an_empty_config() {
        let dir = scratch("first");
        let path = dir.join("nested").join("config.toml");
        let loaded = load_or_create(&path);
        assert!(loaded.first_run);
        assert!(path.exists());
        let again = load_or_create(&path);
        assert!(!again.first_run);
        assert!(loaded.config.palette.entries.is_empty());
        assert!(again.config.palette.entries.is_empty());
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn unreadable_config_is_moved_aside_not_overwritten() {
        let dir = scratch("invalid");
        let path = dir.join("config.toml");
        std::fs::write(&path, "this is = not [valid").expect("write garbage");
        let loaded = load_or_create(&path);
        assert!(!loaded.first_run);
        let aside = dir.join("config.toml.invalid");
        assert_eq!(
            std::fs::read_to_string(&aside).expect("the bad file is kept"),
            "this is = not [valid"
        );
        assert!(Config::load(&path).is_ok(), "a valid config replaced it");
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn second_instance_is_locked_out() {
        let dir = scratch("lock");
        let path = dir.join("config.toml");
        let first = acquire_instance_lock(&path);
        assert!(matches!(first, InstanceLock::Acquired(_)));
        assert!(matches!(
            acquire_instance_lock(&path),
            InstanceLock::HeldByAnotherInstance
        ));
        drop(first);
        assert!(matches!(
            acquire_instance_lock(&path),
            InstanceLock::Acquired(_)
        ));
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}
