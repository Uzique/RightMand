//! The `CGEventTap`: the only place RightMand touches the keyboard stream.
//!
//! # Design
//!
//! * The tap runs on its **own thread** with its own `CFRunLoop` at
//!   user-interactive QoS. A session-level tap sits in the path of every
//!   keystroke on the system; hosting it on the main thread would make all
//!   typing wait whenever AppKit is busy drawing the editor.
//! * The callback does three things and nothing else: read four integers out
//!   of the event, run the pure state machine, and hand any effects to a sink
//!   that forwards them to the main thread. No allocation-heavy work, no
//!   I/O, no AppKit, no logging.
//! * The verdict is binary: return the event pointer **unmodified**, or
//!   return null to swallow it. RightMand never edits or synthesises events,
//!   so an event that is not ours is bit-for-bit what macOS produced.
//! * If macOS disables the tap (callback too slow, or secure-input
//!   transitions), the callback re-enables it immediately and resets the
//!   state machine, because events were missed while it was off.

use std::ffi::c_void;
use std::fmt;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::Instant;

use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRetained, CFRunLoop};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventMask, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};
use rightmand_core::key::{KeyCode, ModifierFlags};
use rightmand_core::state_machine::{Effect, InputEvent, InputKind, StateMachine};

use super::ffi;
use super::keymap::Keymap;

/// Why macOS switched the tap off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisableReason {
    /// `kCGEventTapDisabledByTimeout`: the callback took too long.
    Timeout,
    /// `kCGEventTapDisabledByUserInput`.
    UserInput,
}

/// Something the tap thread reports to the rest of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapSignal {
    /// A state-machine effect to carry out on the main thread.
    Effect(Effect),
    /// macOS disabled the tap; it has already been re-enabled.
    Reenabled(DisableReason),
}

/// Receives [`TapSignal`]s on the tap thread. It must return quickly and
/// must not block: its job is to forward the signal to another thread.
pub type TapSink = Box<dyn Fn(TapSignal) + Send + Sync>;

/// Parameters of [`EventTap::start`].
pub struct StartRequest {
    /// The state machine, shared with the main thread (which swaps in new
    /// palettes and toggles pause).
    pub machine: Arc<Mutex<StateMachine>>,
    /// The keycode → binding key table.
    pub keymap: Arc<Keymap>,
    /// Where effects and diagnostics go.
    pub sink: TapSink,
}

impl fmt::Debug for StartRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartRequest").finish_non_exhaustive()
    }
}

/// Why the tap could not be started.
#[derive(Debug)]
pub enum TapError {
    /// `CGEventTapCreate` returned null — in practice, Accessibility
    /// permission has not been granted.
    CreationRefused,
    /// The run-loop source for the tap could not be created.
    NoRunLoopSource,
    /// The tap thread could not be spawned or died before reporting.
    Thread(String),
}

impl fmt::Display for TapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TapError::CreationRefused => write!(
                f,
                "macOS refused to create the event tap (Accessibility permission is required)"
            ),
            TapError::NoRunLoopSource => write!(f, "could not attach the event tap to a run loop"),
            TapError::Thread(message) => write!(f, "event tap thread failed: {message}"),
        }
    }
}

impl std::error::Error for TapError {}

/// Callback timing, for verifying the sub-millisecond budget in the field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TapStats {
    /// Keyboard events seen since the tap started.
    pub events: u64,
    /// Longest time spent inside the callback, in nanoseconds.
    pub max_callback_nanos: u64,
}

/// The mach port behind the tap.
struct TapPort(CFRetained<CFMachPort>);

// SAFETY: `CFMachPort` is a thread-safe Core Foundation object, and the only
// operations performed through this handle — `CGEventTapEnable` and
// `CGEventTapIsEnabled` — are documented as callable from any thread.
unsafe impl Send for TapPort {}
// SAFETY: as above; the handle exposes no interior mutability of its own.
unsafe impl Sync for TapPort {}

/// Everything the callback needs, reached through the tap's `user_info`.
struct TapContext {
    machine: Arc<Mutex<StateMachine>>,
    keymap: Arc<Keymap>,
    sink: TapSink,
    port: OnceLock<TapPort>,
    events: AtomicU64,
    max_callback_nanos: AtomicU64,
}

impl TapContext {
    fn lock_machine(&self) -> MutexGuard<'_, StateMachine> {
        // With `panic = "abort"` the mutex cannot actually be poisoned, and
        // the state machine has no invariant a panic could break halfway.
        self.machine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn emit(&self, signal: TapSignal) {
        (self.sink)(signal);
    }

    /// Turns the tap back on after macOS disabled it.
    fn recover(&self, reason: DisableReason) {
        if let Some(port) = self.port.get() {
            CGEvent::tap_enable(&port.0, true);
        }
        // Events were dropped while the tap was off: key-ups and the Right ⌘
        // release may be among them.
        let effects = self.lock_machine().reset();
        for effect in effects.iter() {
            self.emit(TapSignal::Effect(effect));
        }
        self.emit(TapSignal::Reenabled(reason));
    }

    fn record(&self, started: Instant) {
        let nanos = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.events.fetch_add(1, Ordering::Relaxed);
        self.max_callback_nanos.fetch_max(nanos, Ordering::Relaxed);
    }
}

/// A running event tap. The tap lives for the rest of the process.
pub struct EventTap {
    context: Arc<TapContext>,
}

impl fmt::Debug for EventTap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventTap")
            .field("enabled", &self.is_enabled())
            .field("stats", &self.stats())
            .finish()
    }
}

impl EventTap {
    /// Creates the tap on a dedicated thread and waits until it is live.
    pub fn start(req: StartRequest) -> Result<EventTap, TapError> {
        let context = Arc::new(TapContext {
            machine: req.machine,
            keymap: req.keymap,
            sink: req.sink,
            port: OnceLock::new(),
            events: AtomicU64::new(0),
            max_callback_nanos: AtomicU64::new(0),
        });
        let (ready, started) = mpsc::channel();
        let thread_context = Arc::clone(&context);
        thread::Builder::new()
            .name("rightmand.event-tap".to_owned())
            .spawn(move || {
                run_tap_thread(TapThread {
                    context: thread_context,
                    ready,
                });
            })
            .map_err(|error| TapError::Thread(error.to_string()))?;
        started
            .recv()
            .map_err(|error| TapError::Thread(error.to_string()))??;
        Ok(EventTap { context })
    }

    /// Whether macOS currently has the tap enabled.
    pub fn is_enabled(&self) -> bool {
        match self.context.port.get() {
            Some(port) => CGEvent::tap_is_enabled(&port.0),
            None => false,
        }
    }

    /// Re-enables the tap if macOS has it disabled. Returns whether it had
    /// to. A belt-and-braces check for the main thread; the callback already
    /// recovers on its own.
    pub fn ensure_enabled(&self) -> bool {
        if self.is_enabled() {
            return false;
        }
        if let Some(port) = self.context.port.get() {
            CGEvent::tap_enable(&port.0, true);
        }
        let _ = self.context.lock_machine().reset();
        true
    }

    /// Callback timing so far.
    pub fn stats(&self) -> TapStats {
        TapStats {
            events: self.context.events.load(Ordering::Relaxed),
            max_callback_nanos: self.context.max_callback_nanos.load(Ordering::Relaxed),
        }
    }
}

struct TapThread {
    context: Arc<TapContext>,
    ready: Sender<Result<(), TapError>>,
}

fn run_tap_thread(thread: TapThread) {
    let TapThread { context, ready } = thread;
    // SAFETY: plain libSystem call on the current thread. Failure only means
    // the thread keeps its default priority.
    unsafe { ffi::pthread_set_qos_class_self_np(ffi::QOS_CLASS_USER_INTERACTIVE, 0) };

    let mask: CGEventMask = (1 << CGEventType::KeyDown.0)
        | (1 << CGEventType::KeyUp.0)
        | (1 << CGEventType::FlagsChanged.0);
    // The tap holds one strong reference to the context for as long as it
    // exists, i.e. for the life of the process.
    let user_info = Arc::into_raw(Arc::clone(&context));

    // SAFETY: `tap_callback` matches `CGEventTapCallBack`, and `user_info`
    // points at a `TapContext` kept alive by the reference leaked just above.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(tap_callback),
            user_info.cast_mut().cast::<c_void>(),
        )
    };
    let Some(port) = port else {
        // SAFETY: no tap was created, so nothing else holds `user_info`;
        // this reclaims the reference taken by `Arc::into_raw` above.
        drop(unsafe { Arc::from_raw(user_info) });
        let _ = ready.send(Err(TapError::CreationRefused));
        return;
    };
    let Some(source) = CFMachPort::new_run_loop_source(None, Some(&port), 0) else {
        port.invalidate();
        // SAFETY: the tap was invalidated before ever being scheduled, so
        // the callback can never run; reclaim its reference.
        drop(unsafe { Arc::from_raw(user_info) });
        let _ = ready.send(Err(TapError::NoRunLoopSource));
        return;
    };
    let Some(run_loop) = CFRunLoop::current() else {
        port.invalidate();
        // SAFETY: as above.
        drop(unsafe { Arc::from_raw(user_info) });
        let _ = ready.send(Err(TapError::NoRunLoopSource));
        return;
    };

    // SAFETY: reading an immutable Core Foundation constant.
    let common_modes = unsafe { kCFRunLoopCommonModes };
    run_loop.add_source(Some(&source), common_modes);
    CGEvent::tap_enable(&port, true);
    // First and only write: the thread was just created.
    let _ = context.port.set(TapPort(port));
    let _ = ready.send(Ok(()));

    CFRunLoop::run();
}

/// The tap callback. See the module docs for what it may and may not do.
///
/// # Safety
///
/// Called by Core Graphics with a valid event and the `user_info` pointer
/// registered in [`run_tap_thread`].
unsafe extern "C-unwind" fn tap_callback(
    _proxy: CGEventTapProxy,
    event_type: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    let started = Instant::now();
    // SAFETY: `user_info` is the `TapContext` leaked for the tap's lifetime
    // in `run_tap_thread`; it is never freed while the tap exists.
    let context = unsafe { &*user_info.cast::<TapContext>() };

    let kind = match event_type {
        CGEventType::KeyDown => {
            // SAFETY: Core Graphics guarantees `event` is valid for the
            // duration of the callback.
            let event_ref = unsafe { event.as_ref() };
            let autorepeat = CGEvent::integer_value_field(
                Some(event_ref),
                CGEventField::KeyboardEventAutorepeat,
            ) != 0;
            InputKind::KeyDown { autorepeat }
        }
        CGEventType::KeyUp => InputKind::KeyUp,
        CGEventType::FlagsChanged => InputKind::FlagsChanged,
        CGEventType::TapDisabledByTimeout => {
            context.recover(DisableReason::Timeout);
            return event.as_ptr();
        }
        CGEventType::TapDisabledByUserInput => {
            context.recover(DisableReason::UserInput);
            return event.as_ptr();
        }
        _ => return event.as_ptr(),
    };

    // SAFETY: as above, `event` is valid for the duration of the callback.
    let event_ref = unsafe { event.as_ref() };
    let raw_keycode =
        CGEvent::integer_value_field(Some(event_ref), CGEventField::KeyboardEventKeycode);
    let keycode = KeyCode(u16::try_from(raw_keycode).unwrap_or(u16::MAX));
    let input = InputEvent {
        kind,
        keycode,
        key: context.keymap.resolve(keycode),
        flags: ModifierFlags(CGEvent::flags(Some(event_ref)).0),
    };

    let decision = context.lock_machine().handle(input);
    for effect in decision.effects.iter() {
        context.emit(TapSignal::Effect(effect));
    }
    context.record(started);

    if decision.is_consumed() {
        ptr::null_mut()
    } else {
        event.as_ptr()
    }
}
