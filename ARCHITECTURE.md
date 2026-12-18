# Architecture

RightMand sits in the path of every keystroke on the machine. The design
follows from that one fact: the code that sees keystrokes must be tiny, fast,
free of side effects and provably unable to interfere with anything that is
not a Right ⌘ chord. Everything else — launching apps, drawing windows,
reading files — happens somewhere it cannot slow typing down.

## Two crates

```
crates/
├── rightmand-core/          no unsafe, no macOS APIs, no I/O in the hot path
│   ├── key.rs               keycodes, binding keys, modifier-flag classification
│   ├── palette.rs           the shortcut tree and its flattened lookup index
│   ├── config.rs            the versioned TOML/JSON document
│   ├── state_machine.rs     keystrokes in, verdicts and effects out
│   └── tests/               scenario, exhaustive and randomised FSM tests
└── rightmand-app/           the macOS shell
    ├── main.rs              NSApplication bootstrap and app delegate
    ├── app.rs               the App object: owns the config, wires everything
    ├── logging.rs           stderr + ~/Library/Logs/RightMand/rightmand.log
    ├── macos/
    │   ├── ffi.rs           every hand-written `extern` declaration
    │   ├── event_tap.rs     the CGEventTap and its thread
    │   ├── keymap.rs        physical keycode → binding key
    │   ├── permissions.rs   Accessibility, Input Monitoring, Secure Input
    │   ├── bookmark.rs      NSURL bookmarks for files that move
    │   ├── apps.rs          frontmost / running / installed applications
    │   ├── launcher.rs      launch, focus, hide, cycle windows, open files/URLs
    │   ├── scripts.rs       shell and AppleScript runners
    │   ├── login_item.rs    SMAppService
    │   └── notify.rs        failure reports (log + notification)
    └── ui/
        ├── menubar.rs       status item and the hidden main menu
        ├── hud.rs           the floating cheat sheet
        ├── editor.rs        editor window: list, inspector, banner, welcome screen
        ├── app_picker.rs    the searchable "choose an application" sheet
        ├── editor_model.rs  the editor's rules, as pure functions
        ├── general.rs       the Settings tab
        ├── recorder.rs      the quick-add panel
        ├── icons.rs         icon lookup and cache
        └── snapshot.rs      debug-only: render views to PNG
```

`rightmand-core` is `#![forbid(unsafe_code)]` and compiles on any platform.
It contains every decision RightMand makes about a keystroke, which is why
those decisions can be tested exhaustively without a keyboard, a window
server or macOS.

`rightmand-app` uses the `objc2` family of crates for AppKit, Foundation,
Core Graphics, Core Foundation, Quartz Core, ServiceManagement and
UserNotifications. The handful of C functions those crates do not cover
(`AXUIElement…`, `UCKeyTranslate`, the Text Input Sources calls,
`IsSecureEventInputEnabled`) are declared in one file, `macos/ffi.rs`, so the
whole hand-written FFI surface can be read in a minute.

## Threads

```
            keyboard
               │
        ┌──────▼───────┐   rightmand.event-tap thread (user-interactive QoS)
        │ CGEventTap   │   own CFRunLoop; nothing else runs here
        │  callback    │
        │   1. read keycode, flags, autorepeat
        │   2. Keymap::resolve          (lock-free table)
        │   3. StateMachine::handle     (mutex held for microseconds)
        │   4. return event unmodified, or null to swallow it
        └──────┬───────┘
               │ effects, via DispatchQueue::main().exec_async
        ┌──────▼───────┐   main thread
        │ App          │   HUD, launcher, editor, menu bar, config
        └──────┬───────┘
               │ one short-lived thread per script
        ┌──────▼───────┐
        │ rightmand.script │  spawn child, wait, report failure
        └──────────────┘
```

The tap runs on its own thread because a session event tap blocks the
keyboard for as long as its callback runs. On the main thread it would wait
behind every AppKit redraw of the editor.

The callback does not allocate (unless it has an effect to report), log,
touch AppKit, read files or spawn anything. Its verdict is binary: return the
event pointer exactly as received, or return null. RightMand never edits or
synthesises events, so an event that is not consumed is bit-for-bit what
macOS produced.

Only two things are shared between the tap thread and the main thread:

- the `StateMachine`, in a `Mutex`. The main thread locks it to swap in a new
  palette index or toggle pause; the tap locks it for one `handle` call.
- the `Keymap`, a `[AtomicU8; 128]` table read without locking.

### Watchdog

If the callback is ever too slow, or the user's input is otherwise
interrupted, macOS disables the tap and tells it so
(`kCGEventTapDisabledByTimeout` / `ByUserInput`). The callback re-enables the
tap on the spot, resets the state machine — events were missed, so nothing
about held keys can be trusted — and reports the incident to the main thread,
which logs it with the callback timing statistics. The main thread also
re-checks the tap when the Mac wakes and whenever the menu opens.

### Failing safe

Both build profiles use `panic = "abort"`. A bug that panics takes the process
down, the kernel tears the tap down with it, and the keyboard is back to
stock behaviour immediately. There is no state in which RightMand is half
alive and holding keys.

## The state machine

`StateMachine::handle(InputEvent) -> Decision` is a pure function of its
state and input. `Decision` is a disposition (pass through / consume) plus at
most two `Effect`s for the main thread.

States:

- **Idle** — Right ⌘ is up (or RightMand is paused).
- **Active(node)** — Right ⌘ is held alone; `node` is the current palette.
- **Suppressed** — Right ⌘ is held but the layer has been abandoned; every
  event passes through until Right ⌘ is released.

Rules:

1. A session starts only on a fresh `flagsChanged` for keycode 54 whose flags
   show Right ⌘ and no disqualifying modifier.
2. Any contamination (Left ⌘, Control, Option, Shift or Fn, by device bit or
   by generic bit) while Right ⌘ is held suppresses the session until Right ⌘
   is physically released. Releasing only the other modifier does not re-arm.
3. At the root, a bound key is consumed and acts; an unbound key passes
   through and suppresses the session.
4. In a subpalette every key is consumed; an unbound one yields `Reject`.
5. Backspace steps up a level (at the root it is an ordinary unbound key).
   Escape cancels and is consumed.
6. Every consumed key-down has its auto-repeats and its key-up consumed too,
   even if Right ⌘ has been released in between. A set of consumed keycodes
   (a 256-bit bitmap) pairs them. This is what prevents "phantom" key-ups and
   stuck repeats from leaking into the frontmost app.
7. `flagsChanged` events are never consumed. Applications always see a
   consistent modifier state, and a lone Right ⌘ tap is just that.

`ModifierFlags::classify` is the single place that decides whether a set of
flags means "Right ⌘ alone". It tests the device-dependent bits
(`NX_DEVICERCMDKEYMASK = 0x10`, `NX_DEVICELCMDKEYMASK = 0x08`, and their
Control/Option/Shift siblings) that distinguish left from right, alongside the
device-independent masks. Caps Lock and the numeric-pad flag are ignored:
macOS sets the latter on arrow keys by itself.

### How it is tested

- **Scenario tests** for each rule, written against a simulated keyboard.
- **Bounded exhaustive search**: every sequence of key toggles up to a fixed
  depth over a set of interesting keys, hundreds of thousands of events.
- **Randomised soak**: fixed-seed random typing, 640,000 toggles.

All three run under an *auditor* that checks invariants after every event —
for example: a `flagsChanged` is never consumed; nothing is consumed unless
Right ⌘ went down alone first; every consumed key-down's key-up is consumed;
sessions start and end in matched pairs; no fresh key-down is ever consumed
while Left ⌘ is held.

## Keys and layouts

Bindings are stored as characters (`s`), but the tap sees physical keycodes.
The translation must not depend on the active input source: with a Cyrillic
layout selected, the `S` key produces `ы`. `Keymap` builds its table from
`TISCopyCurrentASCIICapableKeyboardLayoutInputSource` and `UCKeyTranslate`,
i.e. from the user's Latin layout, and rebuilds it on the system's
input-source-changed notification. If a layout has no `uchr` data the US ANSI
positions are used.

## Palette and index

The config holds the palette as a tree of `Entry` values. The tap never sees
that tree. Whenever the config changes, `PaletteIndex::build` flattens it
into an immutable table of `(node, key) → Trigger | Enter | QuickAssign`,
with disabled entries, keyless entries and shadowed duplicates already
removed, and the `Arc<PaletteIndex>` is swapped into the state machine. A
lookup in the hot path is a short linear scan of one palette level's bindings
and never allocates.

Entries carry a runtime-only `EntryId`, never serialised, so the editor, the
HUD and the state machine can refer to "this entry" across edits without
indexes going stale.

## Configuration

One versioned document, TOML by default, JSON for import and export. The
version is probed before the full parse so a newer file produces a clear
error rather than a confusing one. Saving writes a temporary file in the same
directory, `fsync`s it and renames it over the original. A file that fails to
parse at start-up is moved aside, never overwritten.

`App` owns the single `Config` in a `RefCell`. `App::read` and `App::edit`
take closures, so no borrow can outlive a call; `edit` then saves and rebuilds
the index. The editor has no model of its own — its outline view asks the
config for rows by `EntryId` — so there is nothing to keep in sync.

## Launching

`Launcher::open_app` looks for a running instance (by bundle identifier, or
by bundle path when there is none):

- **not running** — resolve the bundle (stored path via its bookmark, then
  Launch Services by bundle identifier) and open it;
- **running, not frontmost** — unhide if needed and activate *without*
  `ActivateAllWindows`, so only the most recent window comes forward. If the
  app has no window to show (checked through Accessibility), open the bundle
  again instead, which is what a Dock click does;
- **frontmost** — apply the re-press action.

Window cycling snapshots the app's non-minimised `AXWindows` (front to back)
on the first re-press of a hold and raises the next one on each further
press, wrapping around. The snapshot is dropped when Right ⌘ is released, so
the next hold starts from the then-current order. Accessibility calls are
capped by a 250 ms messaging timeout.

`BookmarkedPath` pairs a readable path with a base64 minimal bookmark. The
bookmark is tried first; if it resolves somewhere else, or macOS reports it
stale, the corrected location is written back to the config.

## HUD

A borderless, non-activating `NSPanel` at status-window level that joins all
Spaces, appears over full-screen apps, ignores the mouse and can never become
key — showing it cannot move focus. Its content is described by a pure
`HudModel` (breadcrumb plus rows), built from the config with the same
shadowing rules as the index, so the HUD lists exactly the keys that will
fire.

Timing: `SessionStarted` schedules the HUD after the configured delay;
`Trigger` and `SessionEnded` cancel it. A chord faster than the delay
therefore never shows anything. Navigating while the HUD is up updates it at
once.

## What is deliberately absent

- No networking, telemetry, update checks or licence checks.
- No event synthesis: RightMand never posts keyboard events.
- No global state touched from the tap thread beyond the two items above.
- No background timers while RightMand is working. The only repeating timers
  are a 2 s poll that exists while Accessibility is *missing*, and a status
  refresh that exists while the editor window is open.
