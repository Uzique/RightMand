//! End-to-end check of a *running* RightMand: does the event tap swallow
//! exactly what it should, and nothing else?
//!
//! The probe posts short synthetic key sequences at the HID level and
//! watches, from a listen-only tap placed *after* RightMand's, which of
//! those events come out the other side. Left ⌘ chords must pass through
//! untouched; Right ⌘ chords bound in the palette must disappear and run
//! their target.
//!
//! # Running it
//!
//! Start RightMand with the probe's palette, then run the probe:
//!
//! ```sh
//! dir=$(mktemp -d)
//! cargo run -p rightmand-app --example tap_probe -- --write-config "$dir"
//! RIGHTMAND_CONFIG="$dir/config.toml" cargo run -p rightmand-app &
//! sleep 2
//! cargo run -p rightmand-app --example tap_probe -- "$dir"
//! ```
//!
//! `tap_probe --chord <keycode>` presses a single Right ⌘ chord instead, to
//! exercise one shortcut of whatever palette RightMand has loaded.
//!
//! Both programs need Accessibility permission (in practice: the terminal
//! they are started from). The probe types into the current session for
//! about two seconds — keep your hands off the keyboard while it runs. The
//! first cases only use `'`, which is harmless if it leaks; the probe stops
//! at the first failure, before the cases that send ⌘⌫ and Escape.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::ptr::NonNull;
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRunLoop};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventMask, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

/// Stamped on every event the probe posts, so real typing is ignored.
const MAGIC: i64 = 0x5249_4748_544D; // "RIGHTM"

const KEY_QUOTE: u16 = 39; // '
const KEY_SEMICOLON: u16 = 41; // ;
const KEY_BACKSLASH: u16 = 42; // \
const KEY_SHIFT: u16 = 56;
const KEY_RIGHT_COMMAND: u16 = 54;
const KEY_LEFT_COMMAND: u16 = 55;
const KEY_DELETE: u16 = 51;
const KEY_ESCAPE: u16 = 53;

const FLAG_COMMAND: u64 = 0x0010_0000;
const FLAG_SHIFT: u64 = 0x0002_0000;
const DEVICE_LEFT_COMMAND: u64 = 0x08;
const DEVICE_RIGHT_COMMAND: u64 = 0x10;
const DEVICE_LEFT_SHIFT: u64 = 0x02;
/// Set by macOS on every event; harmless to include.
const NON_COALESCED: u64 = 0x100;

const RIGHT: u64 = FLAG_COMMAND | DEVICE_RIGHT_COMMAND;
const LEFT: u64 = FLAG_COMMAND | DEVICE_LEFT_COMMAND;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Flags,
    Down,
    Repeat,
    Up,
}

/// One synthetic event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    kind: Kind,
    keycode: u16,
    flags: u64,
}

/// An event seen downstream of RightMand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    kind: Kind,
    keycode: u16,
}

static SEEN: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

struct Case {
    name: &'static str,
    steps: Vec<Step>,
    /// Indexes into `steps` that must come out the other side.
    passes: Vec<usize>,
    /// Marker file the sequence must create (relative to the probe dir).
    fires: Option<&'static str>,
}

/// `flags!(keycode, flags)` and friends build one [`Step`] of a case table.
macro_rules! step_macro {
    ($name:ident, $kind:ident) => {
        macro_rules! $name {
            ($keycode:expr, $flags:expr) => {
                Step {
                    kind: Kind::$kind,
                    keycode: $keycode,
                    flags: $flags,
                }
            };
        }
    };
}
step_macro!(flags, Flags);
step_macro!(down, Down);
step_macro!(repeat, Repeat);
step_macro!(up, Up);

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "Left ⌘ chord on a bound key passes through untouched",
            steps: vec![
                flags!(KEY_LEFT_COMMAND, LEFT),
                down!(KEY_QUOTE, LEFT),
                up!(KEY_QUOTE, LEFT),
                flags!(KEY_LEFT_COMMAND, 0),
            ],
            passes: vec![0, 1, 2, 3],
            fires: None,
        },
        Case {
            name: "Right ⌘ chord on a bound key is swallowed and fires",
            steps: vec![
                flags!(KEY_RIGHT_COMMAND, RIGHT),
                down!(KEY_QUOTE, RIGHT),
                up!(KEY_QUOTE, RIGHT),
                flags!(KEY_RIGHT_COMMAND, 0),
            ],
            passes: vec![0, 3],
            fires: Some("fired-root"),
        },
        Case {
            name: "A lone Right ⌘ tap leaks nothing but its own flag changes",
            steps: vec![
                flags!(KEY_RIGHT_COMMAND, RIGHT),
                flags!(KEY_RIGHT_COMMAND, 0),
            ],
            passes: vec![0, 1],
            fires: None,
        },
        Case {
            name: "Auto-repeat and key-up of a swallowed key are swallowed, even after release",
            steps: vec![
                flags!(KEY_RIGHT_COMMAND, RIGHT),
                down!(KEY_QUOTE, RIGHT),
                repeat!(KEY_QUOTE, RIGHT),
                repeat!(KEY_QUOTE, RIGHT),
                flags!(KEY_RIGHT_COMMAND, 0),
                repeat!(KEY_QUOTE, 0),
                up!(KEY_QUOTE, 0),
            ],
            passes: vec![0, 4],
            fires: Some("fired-root"),
        },
        Case {
            name: "Right ⌘ with Left ⌘ also held is not ours",
            steps: vec![
                flags!(KEY_RIGHT_COMMAND, RIGHT),
                flags!(KEY_LEFT_COMMAND, RIGHT | LEFT),
                down!(KEY_QUOTE, RIGHT | LEFT),
                up!(KEY_QUOTE, RIGHT | LEFT),
                flags!(KEY_LEFT_COMMAND, RIGHT),
                down!(KEY_QUOTE, RIGHT),
                up!(KEY_QUOTE, RIGHT),
                flags!(KEY_RIGHT_COMMAND, 0),
            ],
            // Even after Left ⌘ is released the session stays cancelled
            // until Right ⌘ itself is released.
            passes: vec![0, 1, 2, 3, 4, 5, 6, 7],
            fires: None,
        },
        Case {
            name: "Right ⌘ + Shift is not ours",
            steps: vec![
                flags!(KEY_RIGHT_COMMAND, RIGHT),
                flags!(KEY_SHIFT, RIGHT | FLAG_SHIFT | DEVICE_LEFT_SHIFT),
                down!(KEY_QUOTE, RIGHT | FLAG_SHIFT | DEVICE_LEFT_SHIFT),
                up!(KEY_QUOTE, RIGHT | FLAG_SHIFT | DEVICE_LEFT_SHIFT),
                flags!(KEY_SHIFT, RIGHT),
                flags!(KEY_RIGHT_COMMAND, 0),
            ],
            passes: vec![0, 1, 2, 3, 4, 5],
            fires: None,
        },
        Case {
            name: "An unbound key at the root passes through and ends the session",
            steps: vec![
                flags!(KEY_RIGHT_COMMAND, RIGHT),
                down!(KEY_BACKSLASH, RIGHT),
                up!(KEY_BACKSLASH, RIGHT),
                down!(KEY_QUOTE, RIGHT),
                up!(KEY_QUOTE, RIGHT),
                flags!(KEY_RIGHT_COMMAND, 0),
            ],
            passes: vec![0, 1, 2, 3, 4, 5],
            fires: None,
        },
        Case {
            name: "Subpalette: enter with rollover, trigger inside",
            steps: vec![
                flags!(KEY_RIGHT_COMMAND, RIGHT),
                down!(KEY_SEMICOLON, RIGHT),
                down!(KEY_QUOTE, RIGHT),
                up!(KEY_SEMICOLON, RIGHT),
                up!(KEY_QUOTE, RIGHT),
                flags!(KEY_RIGHT_COMMAND, 0),
            ],
            passes: vec![0, 5],
            fires: Some("fired-nested"),
        },
        Case {
            name: "Subpalette swallows unbound keys; Backspace steps back to the root",
            steps: vec![
                flags!(KEY_RIGHT_COMMAND, RIGHT),
                down!(KEY_SEMICOLON, RIGHT),
                up!(KEY_SEMICOLON, RIGHT),
                down!(KEY_BACKSLASH, RIGHT),
                up!(KEY_BACKSLASH, RIGHT),
                down!(KEY_DELETE, RIGHT),
                up!(KEY_DELETE, RIGHT),
                down!(KEY_QUOTE, RIGHT),
                up!(KEY_QUOTE, RIGHT),
                flags!(KEY_RIGHT_COMMAND, 0),
            ],
            passes: vec![0, 9],
            fires: Some("fired-root"),
        },
        Case {
            name: "Escape cancels: it is swallowed, later keys are not",
            steps: vec![
                flags!(KEY_RIGHT_COMMAND, RIGHT),
                down!(KEY_ESCAPE, RIGHT),
                up!(KEY_ESCAPE, RIGHT),
                down!(KEY_QUOTE, RIGHT),
                up!(KEY_QUOTE, RIGHT),
                flags!(KEY_RIGHT_COMMAND, 0),
            ],
            passes: vec![0, 3, 4, 5],
            fires: None,
        },
    ]
}

/// The palette the cases above assume.
fn config(dir: &Path) -> String {
    let dir = dir.display();
    format!(
        r#"version = 1

[settings]
repress = "do_nothing"
shell = "/bin/sh"

[settings.hud]
delay_ms = 150
position = "center"
show_icons = true
compact = false

[[palette.entries]]
key = "'"
name = "Probe root"
type = "shell"
script = "touch '{dir}/fired-root'"
mode = "silent"

[[palette.entries]]
key = ";"
name = "Probe palette"
type = "subpalette"

[[palette.entries.entries]]
key = "'"
name = "Probe nested"
type = "shell"
script = "touch '{dir}/fired-nested'"
mode = "silent"
"#
    )
}

fn post(step: Step) {
    let key_down = step.kind != Kind::Up;
    let Some(event) = CGEvent::new_keyboard_event(None, step.keycode, key_down) else {
        return;
    };
    if step.kind == Kind::Flags {
        CGEvent::set_type(Some(&event), CGEventType::FlagsChanged);
    }
    if step.kind == Kind::Repeat {
        CGEvent::set_integer_value_field(Some(&event), CGEventField::KeyboardEventAutorepeat, 1);
    }
    CGEvent::set_flags(Some(&event), CGEventFlags(step.flags | NON_COALESCED));
    CGEvent::set_integer_value_field(Some(&event), CGEventField::EventSourceUserData, MAGIC);
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
}

unsafe extern "C-unwind" fn observe(
    _proxy: CGEventTapProxy,
    event_type: CGEventType,
    event: NonNull<CGEvent>,
    _user_info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: Core Graphics passes a valid event for the callback's duration.
    let event_ref = unsafe { event.as_ref() };
    let tagged =
        CGEvent::integer_value_field(Some(event_ref), CGEventField::EventSourceUserData) == MAGIC;
    let kind = match event_type {
        CGEventType::FlagsChanged => Some(Kind::Flags),
        CGEventType::KeyUp => Some(Kind::Up),
        CGEventType::KeyDown => {
            let repeat = CGEvent::integer_value_field(
                Some(event_ref),
                CGEventField::KeyboardEventAutorepeat,
            );
            Some(if repeat != 0 {
                Kind::Repeat
            } else {
                Kind::Down
            })
        }
        _ => None,
    };
    if let (true, Some(kind)) = (tagged, kind) {
        let raw = CGEvent::integer_value_field(Some(event_ref), CGEventField::KeyboardEventKeycode);
        let keycode = u16::try_from(raw).unwrap_or(u16::MAX);
        if let Ok(mut seen) = SEEN.lock() {
            seen.push(Seen { kind, keycode });
        }
    }
    event.as_ptr()
}

/// Installs the downstream listener on its own thread.
fn start_observer() -> Result<(), String> {
    let (ready, started) = mpsc::channel();
    thread::spawn(move || {
        let mask: CGEventMask = (1 << CGEventType::KeyDown.0)
            | (1 << CGEventType::KeyUp.0)
            | (1 << CGEventType::FlagsChanged.0);
        // SAFETY: `observe` matches `CGEventTapCallBack` and uses no
        // user-info pointer.
        let port = unsafe {
            CGEvent::tap_create(
                CGEventTapLocation::SessionEventTap,
                CGEventTapPlacement::TailAppendEventTap,
                CGEventTapOptions::ListenOnly,
                mask,
                Some(observe),
                std::ptr::null_mut(),
            )
        };
        let Some(port) = port else {
            let _ = ready.send(Err(
                "could not create the observer tap (Accessibility permission?)".to_owned(),
            ));
            return;
        };
        let source = CFMachPort::new_run_loop_source(None, Some(&port), 0);
        let (Some(source), Some(run_loop)) = (source, CFRunLoop::current()) else {
            let _ = ready.send(Err("could not schedule the observer tap".to_owned()));
            return;
        };
        // SAFETY: reading an immutable Core Foundation constant.
        run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
        CGEvent::tap_enable(&port, true);
        let _ = ready.send(Ok(()));
        CFRunLoop::run();
    });
    started
        .recv_timeout(Duration::from_secs(5))
        .map_err(|error| error.to_string())?
}

fn wait_for(path: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

struct RunCaseRequest<'a> {
    case: &'a Case,
    dir: &'a Path,
}

fn run_case(req: RunCaseRequest<'_>) -> Result<(), String> {
    let RunCaseRequest { case, dir } = req;
    let markers = ["fired-root", "fired-nested"];
    for marker in markers {
        let _ = std::fs::remove_file(dir.join(marker));
    }
    if let Ok(mut seen) = SEEN.lock() {
        seen.clear();
    }
    for step in &case.steps {
        post(*step);
        thread::sleep(Duration::from_millis(12));
    }
    thread::sleep(Duration::from_millis(150));

    let expected: Vec<Seen> = case
        .passes
        .iter()
        .map(|index| case.steps[*index])
        .map(|step| Seen {
            kind: step.kind,
            keycode: step.keycode,
        })
        .collect();
    let seen = SEEN.lock().map(|seen| seen.clone()).unwrap_or_default();
    if seen != expected {
        return Err(format!(
            "downstream saw\n      {seen:?}\n    expected\n      {expected:?}"
        ));
    }
    match case.fires {
        Some(marker) if !wait_for(&dir.join(marker)) => {
            return Err(format!("target did not run ({marker} was not created)"));
        }
        _ => {}
    }
    // Nothing else may have fired.
    thread::sleep(Duration::from_millis(250));
    for marker in markers {
        if Some(marker) != case.fires && dir.join(marker).exists() {
            return Err(format!("{marker} ran but should not have"));
        }
    }
    Ok(())
}

/// Presses Right ⌘ + one key, as a person would. Handy for exercising a
/// single shortcut of whatever palette RightMand currently has loaded.
fn press_chord(keycode: u16) {
    let steps = [
        flags!(KEY_RIGHT_COMMAND, RIGHT),
        down!(keycode, RIGHT),
        up!(keycode, RIGHT),
        flags!(KEY_RIGHT_COMMAND, 0),
    ];
    for step in steps {
        post(step);
        thread::sleep(Duration::from_millis(15));
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (write_config, dir) = match args.as_slice() {
        [flag, dir] if flag == "--write-config" => (true, PathBuf::from(dir)),
        [flag, keycode] if flag == "--chord" => {
            return match keycode.parse::<u16>() {
                Ok(keycode) => {
                    press_chord(keycode);
                    ExitCode::SUCCESS
                }
                Err(_) => {
                    eprintln!("--chord takes a virtual keycode, e.g. 39 for the ' key");
                    ExitCode::from(2)
                }
            };
        }
        [dir] => (false, PathBuf::from(dir)),
        _ => {
            eprintln!(
                "usage: tap_probe [--write-config] <dir>\n       \
                 tap_probe --chord <keycode>   press Right ⌘ + one key\n\
                 (see the file header)"
            );
            return ExitCode::from(2);
        }
    };
    if write_config {
        let path = dir.join("config.toml");
        return match std::fs::write(&path, config(&dir)) {
            Ok(()) => {
                println!("wrote {}", path.display());
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("could not write {}: {error}", path.display());
                ExitCode::FAILURE
            }
        };
    }

    if let Err(message) = start_observer() {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }
    // Stop at the first failure: the later cases send ⌘⌫ and Escape, which
    // are only harmless while RightMand demonstrably swallows them.
    for case in cases() {
        let outcome = run_case(RunCaseRequest {
            case: &case,
            dir: &dir,
        });
        match outcome {
            Ok(()) => println!("ok    {}", case.name),
            Err(message) => {
                println!("FAIL  {}\n    {message}", case.name);
                println!("\nstopped at the first failure; is RightMand running with this config?");
                return ExitCode::FAILURE;
            }
        }
    }
    println!("\nall cases passed");
    ExitCode::SUCCESS
}
