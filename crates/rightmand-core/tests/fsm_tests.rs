//! Edge-case suite for the Right-Command state machine.
//!
//! Three layers:
//!
//! 1. **Scenario tests** — one named test per rule and per awkward corner.
//! 2. **Bounded exhaustive check** — every sequence of physical key
//!    transitions up to a fixed depth over a small keyboard, audited against
//!    the invariants after each event.
//! 3. **Randomised soak** — long deterministic pseudo-random walks over a
//!    larger keyboard, audited the same way.

use std::collections::BTreeMap;
use std::sync::Arc;

use rightmand_core::key::{Key, KeyCode, ModifierFlags};
use rightmand_core::palette::{
    AppRef, AppTarget, BookmarkedPath, Entry, EntryId, NewEntryRequest, Palette, SetEnabledRequest,
    SubpaletteTarget, Target,
};
use rightmand_core::state_machine::{
    Decision, Disposition, Effect, InputEvent, InputKind, Phase, StateMachine,
};
use rightmand_core::Config;

// ---------------------------------------------------------------------------
// A simulated keyboard
// ---------------------------------------------------------------------------

/// The non-coalesced marker real hardware events carry; never a modifier.
const BASE: u64 = 0x100;

/// A modifier key: its keycode and every flag bit it sets while held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Modifier {
    keycode: KeyCode,
    bits: u64,
}

const RIGHT_CMD: Modifier = Modifier {
    keycode: KeyCode::RIGHT_COMMAND,
    bits: ModifierFlags::DEVICE_RIGHT_COMMAND | ModifierFlags::COMMAND,
};
const LEFT_CMD: Modifier = Modifier {
    keycode: KeyCode::LEFT_COMMAND,
    bits: ModifierFlags::DEVICE_LEFT_COMMAND | ModifierFlags::COMMAND,
};
const LEFT_SHIFT: Modifier = Modifier {
    keycode: KeyCode(56),
    bits: ModifierFlags::DEVICE_LEFT_SHIFT | ModifierFlags::SHIFT,
};
const RIGHT_SHIFT: Modifier = Modifier {
    keycode: KeyCode(60),
    bits: ModifierFlags::DEVICE_RIGHT_SHIFT | ModifierFlags::SHIFT,
};
const LEFT_CONTROL: Modifier = Modifier {
    keycode: KeyCode(59),
    bits: ModifierFlags::DEVICE_LEFT_CONTROL | ModifierFlags::CONTROL,
};
const RIGHT_CONTROL: Modifier = Modifier {
    keycode: KeyCode(62),
    bits: ModifierFlags::DEVICE_RIGHT_CONTROL | ModifierFlags::CONTROL,
};
const LEFT_OPTION: Modifier = Modifier {
    keycode: KeyCode(58),
    bits: ModifierFlags::DEVICE_LEFT_OPTION | ModifierFlags::OPTION,
};
const RIGHT_OPTION: Modifier = Modifier {
    keycode: KeyCode(61),
    bits: ModifierFlags::DEVICE_RIGHT_OPTION | ModifierFlags::OPTION,
};
const FN: Modifier = Modifier {
    keycode: KeyCode(63),
    bits: ModifierFlags::FUNCTION,
};
const CAPS_LOCK: Modifier = Modifier {
    keycode: KeyCode(57),
    bits: ModifierFlags::CAPS_LOCK,
};

/// A non-modifier key: its keycode, its ASCII character (if any), and flag
/// bits macOS synthesises on its own events (arrow keys carry Fn + NumPad).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlainKey {
    keycode: KeyCode,
    character: Option<char>,
    synthetic_bits: u64,
}

const fn letter(req: (u16, char)) -> PlainKey {
    PlainKey {
        keycode: KeyCode(req.0),
        character: Some(req.1),
        synthetic_bits: 0,
    }
}

const fn special(keycode: KeyCode) -> PlainKey {
    PlainKey {
        keycode,
        character: None,
        synthetic_bits: 0,
    }
}

// US ANSI positions.
const S: PlainKey = letter((1, 's'));
const D: PlainKey = letter((2, 'd'));
const G: PlainKey = letter((5, 'g'));
const Z: PlainKey = letter((6, 'z'));
const X: PlainKey = letter((7, 'x'));
const C: PlainKey = letter((8, 'c'));
const W: PlainKey = letter((13, 'w'));
const M: PlainKey = letter((46, 'm'));
const EQUALS: PlainKey = letter((24, '='));
const TAB: PlainKey = special(KeyCode(48));
const ESCAPE: PlainKey = special(KeyCode::ESCAPE);
const BACKSPACE: PlainKey = special(KeyCode::DELETE);
const LEFT_ARROW: PlainKey = PlainKey {
    keycode: KeyCode(123),
    character: None,
    synthetic_bits: ModifierFlags::FUNCTION | ModifierFlags::NUMERIC_PAD,
};
/// A keycode beyond the range the consumed-key set can track.
const EXOTIC: PlainKey = PlainKey {
    keycode: KeyCode(300),
    character: Some('s'),
    synthetic_bits: 0,
};

/// Entry ids of the fixture palette:
///
/// ```text
/// root: S Safari · M Messaging · G Ghost (disabled) · = quick-assign
///   Messaging: S Slack · M Messages · W WhatsApp · D Deep
///     Deep: Z Zed
/// ```
#[derive(Clone, Copy, Debug)]
struct Fixture {
    safari: EntryId,
    messaging: EntryId,
    slack: EntryId,
    messages: EntryId,
    whatsapp: EntryId,
    deep: EntryId,
    zed: EntryId,
}

fn app(req: (char, &str)) -> Entry {
    Entry::new(NewEntryRequest {
        key: Key::new(req.0),
        name: req.1.to_owned(),
        target: Target::App(AppTarget {
            app: AppRef {
                bundle_id: None,
                location: BookmarkedPath::from_path(format!("/Applications/{}.app", req.1)),
            },
            repress: None,
        }),
    })
}

fn sub(req: (char, &str, Vec<Entry>)) -> Entry {
    Entry::new(NewEntryRequest {
        key: Key::new(req.0),
        name: req.1.to_owned(),
        target: Target::Subpalette(SubpaletteTarget { entries: req.2 }),
    })
}

fn fixture_config() -> (Config, Fixture) {
    let safari = app(('s', "Safari"));
    let slack = app(('s', "Slack"));
    let messages = app(('m', "Messages"));
    let whatsapp = app(('w', "WhatsApp"));
    let zed = app(('z', "Zed"));
    let ghost = app(('g', "Ghost"));
    let fixture_ids = (
        safari.id,
        slack.id,
        messages.id,
        whatsapp.id,
        zed.id,
        ghost.id,
    );
    let deep = sub(('d', "Deep", vec![zed]));
    let deep_id = deep.id;
    let messaging = sub(('m', "Messaging", vec![slack, messages, whatsapp, deep]));
    let messaging_id = messaging.id;

    let mut config = Config {
        palette: Palette {
            entries: vec![safari, messaging, ghost],
        },
        ..Config::default()
    };
    config.palette.set_enabled(SetEnabledRequest {
        id: fixture_ids.5,
        enabled: false,
    });
    config.settings.quick_assign_key = Key::new('=');
    let fixture = Fixture {
        safari: fixture_ids.0,
        messaging: messaging_id,
        slack: fixture_ids.1,
        messages: fixture_ids.2,
        whatsapp: fixture_ids.3,
        deep: deep_id,
        zed: fixture_ids.4,
    };
    (config, fixture)
}

/// A state machine wired to a simulated keyboard that keeps the event flags
/// physically consistent, plus an auditor that checks the invariants on every
/// single event.
#[derive(Clone)]
struct Rig {
    machine: StateMachine,
    ids: Fixture,
    held_modifiers: Vec<Modifier>,
    auditor: Auditor,
}

impl Rig {
    fn new() -> Rig {
        let (config, ids) = fixture_config();
        Rig {
            machine: StateMachine::new(Arc::new(config.build_index())),
            ids,
            held_modifiers: Vec::new(),
            auditor: Auditor::default(),
        }
    }

    fn flags(&self) -> u64 {
        self.held_modifiers
            .iter()
            .fold(BASE, |flags, modifier| flags | modifier.bits)
    }

    fn is_held(&self, modifier: Modifier) -> bool {
        self.held_modifiers.contains(&modifier)
    }

    /// Presses a modifier key.
    fn hold(&mut self, modifier: Modifier) -> Decision {
        assert!(!self.is_held(modifier), "{modifier:?} is already held");
        self.held_modifiers.push(modifier);
        self.send_flags_changed(modifier.keycode)
    }

    /// Releases a modifier key.
    fn release(&mut self, modifier: Modifier) -> Decision {
        assert!(self.is_held(modifier), "{modifier:?} is not held");
        self.held_modifiers.retain(|held| *held != modifier);
        self.send_flags_changed(modifier.keycode)
    }

    fn send_flags_changed(&mut self, keycode: KeyCode) -> Decision {
        self.send(InputEvent {
            kind: InputKind::FlagsChanged,
            keycode,
            key: None,
            flags: ModifierFlags(self.flags()),
        })
    }

    /// A fresh key-down.
    fn down(&mut self, key: PlainKey) -> Decision {
        self.send_key(KeyEvent {
            key,
            kind: InputKind::KeyDown { autorepeat: false },
        })
    }

    /// An auto-repeat key-down.
    fn repeat(&mut self, key: PlainKey) -> Decision {
        self.send_key(KeyEvent {
            key,
            kind: InputKind::KeyDown { autorepeat: true },
        })
    }

    /// A key-up.
    fn up(&mut self, key: PlainKey) -> Decision {
        self.send_key(KeyEvent {
            key,
            kind: InputKind::KeyUp,
        })
    }

    /// Down immediately followed by up; returns the key-down decision.
    fn tap(&mut self, key: PlainKey) -> Decision {
        let decision = self.down(key);
        let up = self.up(key);
        assert_eq!(
            up.disposition, decision.disposition,
            "key-up of {key:?} must be treated like its key-down"
        );
        decision
    }

    fn send_key(&mut self, event: KeyEvent) -> Decision {
        self.send(InputEvent {
            kind: event.kind,
            keycode: event.key.keycode,
            key: event.key.character.and_then(Key::new),
            flags: ModifierFlags(self.flags() | event.key.synthetic_bits),
        })
    }

    fn send(&mut self, event: InputEvent) -> Decision {
        let decision = self.machine.handle(event);
        self.auditor.audit(Audited {
            event,
            decision,
            phase: self.machine.phase(),
        });
        decision
    }

    fn phase(&self) -> Phase {
        self.machine.phase()
    }
}

#[derive(Clone, Copy)]
struct KeyEvent {
    key: PlainKey,
    kind: InputKind,
}

fn effects(decision: Decision) -> Vec<Effect> {
    decision.effects.iter().collect()
}

fn assert_passes(decision: Decision) {
    assert_eq!(decision.disposition, Disposition::PassThrough);
    assert!(decision.effects.is_empty(), "{decision:?}");
}

fn assert_consumed_with(req: (Decision, &[Effect])) {
    assert_eq!(req.0.disposition, Disposition::Consume, "{:?}", req.0);
    assert_eq!(effects(req.0), req.1);
}

fn assert_passes_with(req: (Decision, &[Effect])) {
    assert_eq!(req.0.disposition, Disposition::PassThrough, "{:?}", req.0);
    assert_eq!(effects(req.0), req.1);
}

// ---------------------------------------------------------------------------
// The invariants, checked after every event of every test
// ---------------------------------------------------------------------------

struct Audited {
    event: InputEvent,
    decision: Decision,
    phase: Phase,
}

#[derive(Clone, Default)]
struct Auditor {
    /// Fresh key-down verdict per currently held keycode.
    held: BTreeMap<u16, Disposition>,
    /// Right ⌘ has been seen together with another modifier (or a session was
    /// otherwise ended) and has not been released since.
    stepped_aside: bool,
    session_live: bool,
    events: u64,
}

impl Auditor {
    fn audit(&mut self, audited: Audited) {
        let Audited {
            event,
            decision,
            phase,
        } = audited;
        self.events += 1;
        let flags = event.flags;
        let context = format!("event #{}: {event:?} -> {decision:?}", self.events);

        // Rule 7: modifier transitions are never swallowed.
        if event.kind == InputKind::FlagsChanged {
            assert!(!decision.is_consumed(), "flagsChanged consumed. {context}");
        }

        // Once Right ⌘ is physically up the machine must be idle.
        if !flags.right_command_down() {
            assert_eq!(phase, Phase::Idle, "not idle with Right ⌘ up. {context}");
            self.stepped_aside = false;
        } else {
            assert_ne!(phase, Phase::Idle, "idle with Right ⌘ down. {context}");
        }
        if flags.right_command_down() && !flags.is_right_command_only() {
            self.stepped_aside = true;
        }

        match event.kind {
            InputKind::KeyDown { autorepeat: false } => {
                if decision.is_consumed() {
                    // The hard invariant.
                    assert!(
                        flags.is_right_command_only(),
                        "consumed a key-down without Right-⌘-only flags. {context}"
                    );
                    assert!(
                        !flags.left_command_down(),
                        "consumed a key-down with Left ⌘ held. {context}"
                    );
                    assert!(
                        !self.stepped_aside,
                        "consumed a key-down after stepping aside. {context}"
                    );
                    assert!(self.session_live, "consumed outside a session. {context}");
                }
                self.held.insert(event.keycode.0, decision.disposition);
            }
            InputKind::KeyDown { autorepeat: true } => {
                let original = self.held.get(&event.keycode.0).copied();
                if let Some(original) = original {
                    assert_eq!(
                        decision.disposition, original,
                        "auto-repeat treated differently from its key-down. {context}"
                    );
                }
            }
            InputKind::KeyUp => {
                let original = self.held.remove(&event.keycode.0);
                if let Some(original) = original {
                    assert_eq!(
                        decision.disposition, original,
                        "key-up treated differently from its key-down. {context}"
                    );
                }
            }
            InputKind::FlagsChanged => {}
        }

        for effect in decision.effects.iter() {
            match effect {
                Effect::SessionStarted => {
                    assert!(!self.session_live, "session started twice. {context}");
                    assert_eq!(event.kind, InputKind::FlagsChanged, "{context}");
                    assert_eq!(event.keycode, KeyCode::RIGHT_COMMAND, "{context}");
                    assert!(flags.is_right_command_only(), "{context}");
                    assert!(!self.stepped_aside, "re-armed without release. {context}");
                    self.session_live = true;
                }
                Effect::SessionEnded => {
                    assert!(self.session_live, "session ended twice. {context}");
                    self.session_live = false;
                    if flags.right_command_down() {
                        self.stepped_aside = true;
                    }
                }
                Effect::Trigger(_)
                | Effect::ShowPalette(_)
                | Effect::QuickAssign
                | Effect::Reject => {
                    assert!(decision.is_consumed(), "acted without consuming. {context}");
                    assert!(
                        matches!(event.kind, InputKind::KeyDown { autorepeat: false }),
                        "acted on something other than a fresh key-down. {context}"
                    );
                    assert!(flags.is_right_command_only(), "{context}");
                }
            }
        }
        assert_eq!(
            self.session_live,
            matches!(phase, Phase::Active(_)),
            "session bookkeeping out of step with phase. {context}"
        );
    }
}

// ---------------------------------------------------------------------------
// Scenarios: tapping and direct launch
// ---------------------------------------------------------------------------

#[test]
fn tapping_right_command_alone_leaks_nothing() {
    let mut rig = Rig::new();
    assert_passes_with((rig.hold(RIGHT_CMD), &[Effect::SessionStarted]));
    assert_eq!(rig.phase(), Phase::Active(None));
    assert_passes_with((rig.release(RIGHT_CMD), &[Effect::SessionEnded]));
    assert_eq!(rig.phase(), Phase::Idle);
    assert!(!rig.machine.has_pending_key_ups());
    // Ordinary typing afterwards is untouched.
    assert_passes(rig.tap(S));
}

#[test]
fn direct_launch_consumes_key_down_and_key_up() {
    let mut rig = Rig::new();
    let safari = rig.ids.safari;
    rig.hold(RIGHT_CMD);
    assert_consumed_with((rig.down(S), &[Effect::Trigger(safari)]));
    assert!(rig.machine.has_pending_key_ups());
    assert_consumed_with((rig.up(S), &[]));
    assert!(!rig.machine.has_pending_key_ups());
    assert_passes_with((rig.release(RIGHT_CMD), &[Effect::SessionEnded]));
}

#[test]
fn key_up_is_consumed_even_after_right_command_is_released_first() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert!(rig.down(S).is_consumed());
    rig.release(RIGHT_CMD);
    assert_eq!(rig.phase(), Phase::Idle);
    assert_consumed_with((rig.up(S), &[]));
    // The very next press of the same key is ordinary typing.
    assert_passes(rig.tap(S));
}

#[test]
fn pressing_a_bound_key_again_retriggers_within_one_hold() {
    let mut rig = Rig::new();
    let safari = rig.ids.safari;
    rig.hold(RIGHT_CMD);
    for _ in 0..4 {
        assert_consumed_with((rig.tap(S), &[Effect::Trigger(safari)]));
    }
    assert_eq!(rig.phase(), Phase::Active(None));
}

#[test]
fn bindings_follow_the_character_not_the_physical_position() {
    // On another layout "s" lives on a different physical key. The machine
    // only cares about the resolved character.
    let mut rig = Rig::new();
    let safari = rig.ids.safari;
    let s_elsewhere = letter((41, 's'));
    let position_of_qwerty_s = letter((1, 'o'));
    rig.hold(RIGHT_CMD);
    assert_consumed_with((rig.tap(s_elsewhere), &[Effect::Trigger(safari)]));
    assert_passes_with((rig.down(position_of_qwerty_s), &[Effect::SessionEnded]));
}

// ---------------------------------------------------------------------------
// Scenarios: Left Command isolation
// ---------------------------------------------------------------------------

#[test]
fn left_command_shortcuts_are_never_touched() {
    let mut rig = Rig::new();
    assert_passes(rig.hold(LEFT_CMD));
    assert_eq!(rig.phase(), Phase::Idle);
    for key in [S, M, C, X, W, TAB, ESCAPE, BACKSPACE, EQUALS] {
        assert_passes(rig.down(key));
        assert_passes(rig.repeat(key));
        assert_passes(rig.up(key));
    }
    assert_passes(rig.release(LEFT_CMD));
}

#[test]
fn left_command_held_first_blocks_right_command() {
    let mut rig = Rig::new();
    rig.hold(LEFT_CMD);
    assert_passes(rig.hold(RIGHT_CMD));
    assert_eq!(rig.phase(), Phase::Suppressed);
    assert_passes(rig.tap(S));
    assert_passes(rig.tap(M));
}

#[test]
fn releasing_left_command_does_not_re_arm_a_held_right_command() {
    let mut rig = Rig::new();
    rig.hold(LEFT_CMD);
    rig.hold(RIGHT_CMD);
    assert_passes(rig.release(LEFT_CMD));
    // Flags now look exactly like a clean Right ⌘ hold — but it was never a
    // fresh press, so nothing may trigger.
    assert_eq!(rig.phase(), Phase::Suppressed);
    assert_passes(rig.tap(S));
    assert_passes(rig.release(RIGHT_CMD));
    // A genuinely fresh press works again.
    assert_passes_with((rig.hold(RIGHT_CMD), &[Effect::SessionStarted]));
    assert!(rig.tap(S).is_consumed());
}

#[test]
fn left_command_pressed_during_a_session_cancels_it() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert_passes_with((rig.hold(LEFT_CMD), &[Effect::SessionEnded]));
    assert_eq!(rig.phase(), Phase::Suppressed);
    assert_passes(rig.tap(S));
    rig.release(LEFT_CMD);
    assert_passes(rig.tap(S));
}

#[test]
fn left_command_pressed_inside_a_subpalette_cancels_it() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    rig.tap(M);
    assert_eq!(rig.phase(), Phase::Active(Some(rig.ids.messaging)));
    assert_passes_with((rig.hold(LEFT_CMD), &[Effect::SessionEnded]));
    // "S" would have launched Slack; now it is a plain ⌘S for the front app.
    assert_passes(rig.tap(S));
}

#[test]
fn both_command_keys_in_a_single_event_never_arm() {
    // Simultaneous press: the first flagsChanged already carries both bits.
    let mut rig = Rig::new();
    rig.held_modifiers.push(LEFT_CMD);
    assert_passes(rig.hold(RIGHT_CMD));
    assert_eq!(rig.phase(), Phase::Suppressed);
    assert_passes(rig.tap(S));
}

#[test]
fn left_command_seen_only_on_a_key_down_still_cancels() {
    // The flagsChanged for Left ⌘ was lost; the key-down's own flags are
    // enough to make RightMand step aside.
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    rig.held_modifiers.push(LEFT_CMD);
    assert_passes_with((rig.down(S), &[Effect::SessionEnded]));
    assert_passes(rig.up(S));
}

#[test]
fn pending_key_up_is_still_consumed_while_left_command_is_held() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert!(rig.down(S).is_consumed());
    rig.hold(LEFT_CMD);
    // The frontmost app never saw the key-down, so it must not see the key-up.
    assert_consumed_with((rig.up(S), &[]));
}

// ---------------------------------------------------------------------------
// Scenarios: other modifiers
// ---------------------------------------------------------------------------

#[test]
fn every_other_modifier_blocks_arming() {
    for modifier in [
        LEFT_SHIFT,
        RIGHT_SHIFT,
        LEFT_CONTROL,
        RIGHT_CONTROL,
        LEFT_OPTION,
        RIGHT_OPTION,
        FN,
    ] {
        let mut rig = Rig::new();
        rig.hold(modifier);
        assert_passes(rig.hold(RIGHT_CMD));
        assert_eq!(rig.phase(), Phase::Suppressed, "{modifier:?}");
        assert_passes(rig.tap(S));
        rig.release(modifier);
        assert_passes(rig.tap(S));
    }
}

#[test]
fn every_other_modifier_cancels_a_live_session() {
    for modifier in [
        LEFT_SHIFT,
        RIGHT_SHIFT,
        LEFT_CONTROL,
        RIGHT_CONTROL,
        LEFT_OPTION,
        RIGHT_OPTION,
        FN,
    ] {
        let mut rig = Rig::new();
        rig.hold(RIGHT_CMD);
        rig.tap(M);
        assert_passes_with((rig.hold(modifier), &[Effect::SessionEnded]));
        assert_passes(rig.tap(S));
    }
}

#[test]
fn caps_lock_is_not_a_held_modifier() {
    let mut rig = Rig::new();
    let safari = rig.ids.safari;
    rig.hold(CAPS_LOCK);
    assert_passes_with((rig.hold(RIGHT_CMD), &[Effect::SessionStarted]));
    assert_consumed_with((rig.tap(S), &[Effect::Trigger(safari)]));
}

#[test]
fn arrow_keys_fall_through_because_macos_marks_them_fn() {
    // Right ⌘ + ← (jump to line start) is typed with the right hand all day.
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert_passes_with((rig.down(LEFT_ARROW), &[Effect::SessionEnded]));
    assert_passes(rig.repeat(LEFT_ARROW));
    assert_passes(rig.up(LEFT_ARROW));
    assert_eq!(rig.phase(), Phase::Suppressed);
    // Still native for the rest of the hold.
    assert_passes(rig.tap(S));
}

// ---------------------------------------------------------------------------
// Scenarios: root palette pass-through
// ---------------------------------------------------------------------------

#[test]
fn unbound_key_at_root_passes_and_hands_right_command_back() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    // Right ⌘ + C is Copy.
    assert_passes_with((rig.down(C), &[Effect::SessionEnded]));
    assert_passes(rig.up(C));
    assert_eq!(rig.phase(), Phase::Suppressed);
    // Until Right ⌘ is released even bound keys are native shortcuts.
    assert_passes(rig.tap(S));
    rig.release(RIGHT_CMD);
    rig.hold(RIGHT_CMD);
    assert!(rig.tap(S).is_consumed());
}

#[test]
fn unmapped_keys_at_root_pass_through() {
    // Right ⌘ + Tab must open the app switcher, and the switcher's own
    // letter shortcuts (Q, H) must then reach it.
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert_passes_with((rig.down(TAB), &[Effect::SessionEnded]));
    assert_passes(rig.up(TAB));
    assert_passes(rig.tap(S));
}

#[test]
fn backspace_at_root_keeps_its_native_meaning() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert_passes_with((rig.down(BACKSPACE), &[Effect::SessionEnded]));
    assert_passes(rig.up(BACKSPACE));
}

#[test]
fn disabled_entries_behave_as_unbound() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert_passes_with((rig.down(G), &[Effect::SessionEnded]));
}

#[test]
fn keys_beyond_the_tracked_range_are_never_consumed() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert_passes_with((rig.down(EXOTIC), &[Effect::SessionEnded]));
    assert_passes(rig.up(EXOTIC));

    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    rig.tap(M);
    assert_passes_with((rig.down(EXOTIC), &[Effect::SessionEnded]));
    assert_passes(rig.up(EXOTIC));
}

// ---------------------------------------------------------------------------
// Scenarios: subpalettes, rollover, navigation
// ---------------------------------------------------------------------------

#[test]
fn subpalette_with_first_key_released_before_second() {
    let mut rig = Rig::new();
    let Fixture {
        messaging, slack, ..
    } = rig.ids;
    rig.hold(RIGHT_CMD);
    assert_consumed_with((rig.down(M), &[Effect::ShowPalette(Some(messaging))]));
    assert_consumed_with((rig.up(M), &[]));
    assert_eq!(rig.phase(), Phase::Active(Some(messaging)));
    assert_consumed_with((rig.down(S), &[Effect::Trigger(slack)]));
    assert_consumed_with((rig.up(S), &[]));
    assert_passes_with((rig.release(RIGHT_CMD), &[Effect::SessionEnded]));
}

#[test]
fn subpalette_with_key_rollover() {
    let mut rig = Rig::new();
    let Fixture {
        messaging, slack, ..
    } = rig.ids;
    rig.hold(RIGHT_CMD);
    assert_consumed_with((rig.down(M), &[Effect::ShowPalette(Some(messaging))]));
    // M is still physically down when S arrives.
    assert_consumed_with((rig.down(S), &[Effect::Trigger(slack)]));
    assert_consumed_with((rig.up(M), &[]));
    assert_consumed_with((rig.up(S), &[]));
    assert!(!rig.machine.has_pending_key_ups());
}

#[test]
fn rollover_with_everything_released_in_the_worst_order() {
    let mut rig = Rig::new();
    let slack = rig.ids.slack;
    rig.hold(RIGHT_CMD);
    rig.down(M);
    assert_consumed_with((rig.down(S), &[Effect::Trigger(slack)]));
    // Right ⌘ first, then the letters in press order.
    assert_passes_with((rig.release(RIGHT_CMD), &[Effect::SessionEnded]));
    assert_consumed_with((rig.repeat(S), &[]));
    assert_consumed_with((rig.up(M), &[]));
    assert_consumed_with((rig.up(S), &[]));
    assert_passes(rig.tap(M));
}

#[test]
fn same_key_means_different_things_at_different_levels() {
    let mut rig = Rig::new();
    let Fixture {
        messaging,
        messages,
        ..
    } = rig.ids;
    rig.hold(RIGHT_CMD);
    // M, M: first enters Messaging, second launches Messages.
    assert_consumed_with((rig.tap(M), &[Effect::ShowPalette(Some(messaging))]));
    assert_consumed_with((rig.tap(M), &[Effect::Trigger(messages)]));
}

#[test]
fn arbitrary_depth_descent() {
    let mut rig = Rig::new();
    let Fixture {
        messaging,
        deep,
        zed,
        ..
    } = rig.ids;
    rig.hold(RIGHT_CMD);
    assert_consumed_with((rig.down(M), &[Effect::ShowPalette(Some(messaging))]));
    assert_consumed_with((rig.down(D), &[Effect::ShowPalette(Some(deep))]));
    assert_consumed_with((rig.down(Z), &[Effect::Trigger(zed)]));
    assert_eq!(rig.phase(), Phase::Active(Some(deep)));
    for key in [M, D, Z] {
        assert_consumed_with((rig.up(key), &[]));
    }
}

#[test]
fn session_stays_in_the_subpalette_after_a_launch() {
    // So Right ⌘, M, then W, W, W cycles WhatsApp windows.
    let mut rig = Rig::new();
    let Fixture {
        messaging,
        whatsapp,
        ..
    } = rig.ids;
    rig.hold(RIGHT_CMD);
    rig.tap(M);
    for _ in 0..3 {
        assert_consumed_with((rig.tap(W), &[Effect::Trigger(whatsapp)]));
        assert_eq!(rig.phase(), Phase::Active(Some(messaging)));
    }
}

#[test]
fn unbound_key_inside_a_subpalette_is_swallowed_not_leaked() {
    let mut rig = Rig::new();
    let messaging = rig.ids.messaging;
    rig.hold(RIGHT_CMD);
    rig.tap(M);
    // X here must not reach the frontmost app as ⌘X (Cut).
    assert_consumed_with((rig.down(X), &[Effect::Reject]));
    assert_consumed_with((rig.repeat(X), &[]));
    assert_consumed_with((rig.up(X), &[]));
    assert_eq!(rig.phase(), Phase::Active(Some(messaging)));
    // The palette is still usable.
    assert!(rig.tap(S).effects.contains(Effect::Trigger(rig.ids.slack)));
}

#[test]
fn unmapped_key_inside_a_subpalette_is_swallowed() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    rig.tap(M);
    assert_consumed_with((rig.tap(TAB), &[Effect::Reject]));
    assert_consumed_with((rig.tap(EQUALS), &[Effect::Reject]));
}

#[test]
fn backspace_steps_up_one_level_at_a_time() {
    let mut rig = Rig::new();
    let Fixture {
        messaging, safari, ..
    } = rig.ids;
    rig.hold(RIGHT_CMD);
    rig.tap(M);
    rig.tap(D);
    assert_consumed_with((rig.tap(BACKSPACE), &[Effect::ShowPalette(Some(messaging))]));
    assert_eq!(rig.phase(), Phase::Active(Some(messaging)));
    assert_consumed_with((rig.tap(BACKSPACE), &[Effect::ShowPalette(None)]));
    assert_eq!(rig.phase(), Phase::Active(None));
    // Back at the root, root bindings apply again.
    assert_consumed_with((rig.tap(S), &[Effect::Trigger(safari)]));
}

#[test]
fn escape_cancels_and_is_swallowed() {
    for depth in 0..=2 {
        let mut rig = Rig::new();
        rig.hold(RIGHT_CMD);
        for key in [M, D].into_iter().take(depth) {
            rig.tap(key);
        }
        assert_consumed_with((rig.down(ESCAPE), &[Effect::SessionEnded]));
        assert_consumed_with((rig.up(ESCAPE), &[]));
        assert_eq!(rig.phase(), Phase::Suppressed);
        // Cancelled means cancelled: nothing triggers until a fresh press.
        assert_passes(rig.tap(S));
        assert_passes(rig.release(RIGHT_CMD));
        assert_passes_with((rig.hold(RIGHT_CMD), &[Effect::SessionStarted]));
    }
}

#[test]
fn releasing_right_command_inside_a_subpalette_cancels_cleanly() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    rig.tap(M);
    assert_passes_with((rig.release(RIGHT_CMD), &[Effect::SessionEnded]));
    assert_eq!(rig.phase(), Phase::Idle);
    // The next session starts at the root, not where the last one ended.
    rig.hold(RIGHT_CMD);
    assert_consumed_with((rig.tap(S), &[Effect::Trigger(rig.ids.safari)]));
}

// ---------------------------------------------------------------------------
// Scenarios: auto-repeat
// ---------------------------------------------------------------------------

#[test]
fn auto_repeat_never_double_launches() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert_eq!(rig.down(S).effects.len(), 1);
    for _ in 0..50 {
        assert_consumed_with((rig.repeat(S), &[]));
    }
    assert_consumed_with((rig.up(S), &[]));
}

#[test]
fn auto_repeat_never_re_enters_a_subpalette() {
    let mut rig = Rig::new();
    let messaging = rig.ids.messaging;
    rig.hold(RIGHT_CMD);
    rig.down(M);
    // Without the guard a held M would enter Messaging and then launch
    // Messages on the first repeat.
    for _ in 0..50 {
        assert_consumed_with((rig.repeat(M), &[]));
    }
    assert_eq!(rig.phase(), Phase::Active(Some(messaging)));
}

#[test]
fn auto_repeat_keeps_being_swallowed_after_right_command_is_released() {
    // Otherwise the freshly focused app would receive "sssss".
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    rig.down(S);
    rig.release(RIGHT_CMD);
    for _ in 0..10 {
        assert_consumed_with((rig.repeat(S), &[]));
    }
    assert_consumed_with((rig.up(S), &[]));
    assert_passes(rig.down(S));
    assert_passes(rig.repeat(S));
    assert_passes(rig.up(S));
}

#[test]
fn key_held_before_right_command_is_left_alone() {
    let mut rig = Rig::new();
    assert_passes(rig.down(S));
    assert_passes_with((rig.hold(RIGHT_CMD), &[Effect::SessionStarted]));
    // Its repeats now carry the Right ⌘ flag but were never ours.
    assert_passes(rig.repeat(S));
    assert_passes(rig.repeat(S));
    assert_passes(rig.up(S));
    assert_eq!(
        rig.phase(),
        Phase::Active(None),
        "a repeat is not a key press"
    );
    // A real press afterwards still works.
    assert!(rig.tap(S).is_consumed());
}

#[test]
fn passed_through_key_repeats_pass_through() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert!(!rig.down(C).is_consumed());
    assert_passes(rig.repeat(C));
    assert_passes(rig.up(C));
}

// ---------------------------------------------------------------------------
// Scenarios: quick-assign, pause, live reconfiguration, recovery
// ---------------------------------------------------------------------------

#[test]
fn quick_assign_key_fires_once_and_ends_the_session() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert_consumed_with((
        rig.down(EQUALS),
        &[Effect::QuickAssign, Effect::SessionEnded],
    ));
    assert_consumed_with((rig.up(EQUALS), &[]));
    assert_eq!(rig.phase(), Phase::Suppressed);
    // The recorder panel now owns the keyboard; nothing else may trigger.
    assert_passes(rig.tap(S));
}

#[test]
fn paused_machine_never_arms() {
    let mut rig = Rig::new();
    assert!(rig.machine.set_paused(true).is_empty());
    assert!(rig.machine.is_paused());
    assert_passes(rig.hold(RIGHT_CMD));
    assert_eq!(rig.phase(), Phase::Suppressed);
    assert_passes(rig.tap(S));
    assert_passes(rig.tap(M));
    assert_passes(rig.release(RIGHT_CMD));
}

#[test]
fn resuming_mid_hold_waits_for_a_fresh_press() {
    let mut rig = Rig::new();
    rig.machine.set_paused(true);
    rig.hold(RIGHT_CMD);
    assert!(rig.machine.set_paused(false).is_empty());
    assert_passes(rig.tap(S));
    rig.release(RIGHT_CMD);
    assert_passes_with((rig.hold(RIGHT_CMD), &[Effect::SessionStarted]));
    assert!(rig.tap(S).is_consumed());
}

#[test]
fn pausing_mid_session_ends_it_but_still_pairs_key_ups() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert!(rig.down(S).is_consumed());
    let ended = rig.machine.set_paused(true);
    assert_eq!(ended.iter().collect::<Vec<_>>(), [Effect::SessionEnded]);
    rig.auditor.session_live = false;
    rig.auditor.stepped_aside = true;
    assert_eq!(rig.phase(), Phase::Suppressed);
    assert_consumed_with((rig.up(S), &[]));
    assert_passes(rig.tap(S));
}

#[test]
fn swapping_the_index_mid_session_ends_it_and_applies_afterwards() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    rig.tap(M);

    // The user just rebound: X now launches something at the root, S is gone.
    let replacement = app(('x', "Xcode"));
    let xcode = replacement.id;
    let mut config = Config::default();
    config.palette.entries.push(replacement);
    let ended = rig.machine.set_index(Arc::new(config.build_index()));
    assert_eq!(ended.iter().collect::<Vec<_>>(), [Effect::SessionEnded]);
    rig.auditor.session_live = false;
    rig.auditor.stepped_aside = true;

    assert_eq!(rig.phase(), Phase::Suppressed);
    assert_passes(rig.tap(X));
    rig.release(RIGHT_CMD);
    rig.hold(RIGHT_CMD);
    assert_consumed_with((rig.tap(X), &[Effect::Trigger(xcode)]));
    rig.release(RIGHT_CMD);
    rig.hold(RIGHT_CMD);
    assert_passes_with((rig.down(S), &[Effect::SessionEnded]));
}

#[test]
fn swapping_the_index_while_idle_is_silent() {
    let mut rig = Rig::new();
    let (config, _) = fixture_config();
    assert!(rig
        .machine
        .set_index(Arc::new(config.build_index()))
        .is_empty());
    assert_eq!(rig.phase(), Phase::Idle);
}

#[test]
fn reset_forgets_session_and_pending_key_ups() {
    // After the tap was disabled, the key-up may never have arrived.
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert!(rig.down(S).is_consumed());
    let ended = rig.machine.reset();
    assert_eq!(ended.iter().collect::<Vec<_>>(), [Effect::SessionEnded]);
    assert!(!rig.machine.has_pending_key_ups());
    assert_eq!(rig.phase(), Phase::Idle);
    assert!(rig.machine.reset().is_empty());
}

#[test]
fn right_command_held_across_a_reset_does_not_re_arm() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    rig.machine.reset();
    rig.auditor = Auditor::default();
    rig.auditor.stepped_aside = true;
    // The tap comes back while Right ⌘ is still down: the first key-down
    // carries the flag, but there was no fresh press.
    assert_passes(rig.down(S));
    assert_eq!(rig.phase(), Phase::Suppressed);
    assert_passes(rig.up(S));
}

#[test]
fn lost_key_up_cannot_poison_later_typing() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    assert!(rig.down(S).is_consumed());
    rig.release(RIGHT_CMD);
    // The key-up for S is lost. The next fresh S press must be plain typing,
    // and so must its key-up.
    rig.auditor.held.clear();
    assert_passes(rig.down(S));
    assert_passes(rig.up(S));
    assert!(!rig.machine.has_pending_key_ups());
}

#[test]
fn lost_right_command_release_is_recovered_from_the_next_event() {
    let mut rig = Rig::new();
    rig.hold(RIGHT_CMD);
    rig.tap(M);
    // The flagsChanged for the release never arrived; the next key-down's
    // flags show Right ⌘ is up.
    rig.held_modifiers.clear();
    assert_passes_with((rig.down(S), &[Effect::SessionEnded]));
    assert_eq!(rig.phase(), Phase::Idle);
    assert_passes(rig.up(S));
}

#[test]
fn lost_right_command_press_never_arms() {
    let mut rig = Rig::new();
    rig.held_modifiers.push(RIGHT_CMD);
    assert_passes(rig.down(S));
    assert_eq!(rig.phase(), Phase::Suppressed);
    assert_passes(rig.up(S));
}

#[test]
fn synthetic_command_flag_without_device_bits_is_ignored() {
    // Events posted by other software often carry only the
    // device-independent Command bit.
    let mut machine = StateMachine::new(Arc::new(fixture_config().0.build_index()));
    let flags = ModifierFlags(ModifierFlags::COMMAND);
    let pressed = machine.handle(InputEvent {
        kind: InputKind::FlagsChanged,
        keycode: KeyCode::RIGHT_COMMAND,
        key: None,
        flags,
    });
    assert_eq!(pressed, Decision::PASS);
    let typed = machine.handle(InputEvent {
        kind: InputKind::KeyDown { autorepeat: false },
        keycode: S.keycode,
        key: Key::new('s'),
        flags,
    });
    assert_eq!(typed, Decision::PASS);
    assert_eq!(machine.phase(), Phase::Idle);
}

#[test]
fn plain_typing_is_untouched() {
    let mut rig = Rig::new();
    for key in [S, M, D, Z, X, C, W, G, TAB, ESCAPE, BACKSPACE, LEFT_ARROW] {
        assert_passes(rig.down(key));
        assert_passes(rig.repeat(key));
        assert_passes(rig.up(key));
    }
    assert_eq!(rig.phase(), Phase::Idle);
}

#[test]
fn empty_palette_makes_right_command_a_plain_command_key() {
    let mut rig = Rig::new();
    rig.machine
        .set_index(Arc::new(Config::default().build_index()));
    assert_passes_with((rig.hold(RIGHT_CMD), &[Effect::SessionStarted]));
    assert_passes_with((rig.down(S), &[Effect::SessionEnded]));
    assert_passes(rig.up(S));
}

// ---------------------------------------------------------------------------
// Bounded exhaustive check
// ---------------------------------------------------------------------------

/// One physical transition: toggling a modifier or a plain key.
#[derive(Clone, Copy, Debug)]
enum Toggle {
    Modifier(Modifier),
    Plain(PlainKey),
    /// An auto-repeat of a plain key (only generated while it is held).
    Repeat(PlainKey),
}

#[derive(Clone)]
struct Explorer {
    rig: Rig,
    held_keys: Vec<PlainKey>,
}

impl Explorer {
    fn new() -> Explorer {
        Explorer {
            rig: Rig::new(),
            held_keys: Vec::new(),
        }
    }

    /// Applies a toggle if it is physically possible; returns whether it was.
    fn apply(&mut self, toggle: Toggle) -> bool {
        match toggle {
            Toggle::Modifier(modifier) => {
                if self.rig.is_held(modifier) {
                    self.rig.release(modifier);
                } else {
                    self.rig.hold(modifier);
                }
                true
            }
            Toggle::Plain(key) => {
                if self.held_keys.contains(&key) {
                    self.held_keys.retain(|held| *held != key);
                    self.rig.up(key);
                } else {
                    self.held_keys.push(key);
                    self.rig.down(key);
                }
                true
            }
            Toggle::Repeat(key) => {
                if self.held_keys.contains(&key) {
                    self.rig.repeat(key);
                    true
                } else {
                    false
                }
            }
        }
    }
}

struct Exploration<'a> {
    explorer: Explorer,
    alphabet: &'a [Toggle],
    remaining: usize,
}

/// Depth-first walk over every physically possible sequence; the [`Auditor`]
/// inside the rig panics on the first invariant violation. Returns the number
/// of events checked.
fn explore(exploration: Exploration<'_>) -> u64 {
    if exploration.remaining == 0 {
        return 0;
    }
    let mut events = 0;
    for toggle in exploration.alphabet {
        let mut next = exploration.explorer.clone();
        if !next.apply(*toggle) {
            continue;
        }
        events += 1 + explore(Exploration {
            explorer: next,
            alphabet: exploration.alphabet,
            remaining: exploration.remaining - 1,
        });
    }
    events
}

#[test]
fn exhaustive_sequences_uphold_every_invariant() {
    let alphabet = [
        Toggle::Modifier(RIGHT_CMD),
        Toggle::Modifier(LEFT_CMD),
        Toggle::Modifier(LEFT_SHIFT),
        Toggle::Plain(S),
        Toggle::Plain(M),
        Toggle::Plain(X),
        Toggle::Plain(ESCAPE),
        Toggle::Plain(BACKSPACE),
        Toggle::Repeat(S),
        Toggle::Repeat(M),
    ];
    let events = explore(Exploration {
        explorer: Explorer::new(),
        alphabet: &alphabet,
        remaining: 6,
    });
    assert!(events > 300_000, "explored only {events} events");
}

#[test]
fn exhaustive_sequences_inside_deep_subpalettes() {
    // Start every walk two levels down so the bounded depth is spent on
    // subpalette behaviour rather than on getting there.
    let mut explorer = Explorer::new();
    explorer.rig.hold(RIGHT_CMD);
    explorer.rig.tap(M);
    explorer.rig.tap(D);
    let alphabet = [
        Toggle::Modifier(RIGHT_CMD),
        Toggle::Modifier(LEFT_CMD),
        Toggle::Modifier(RIGHT_OPTION),
        Toggle::Plain(Z),
        Toggle::Plain(D),
        Toggle::Plain(X),
        Toggle::Plain(TAB),
        Toggle::Plain(ESCAPE),
        Toggle::Plain(BACKSPACE),
        Toggle::Plain(LEFT_ARROW),
        Toggle::Repeat(Z),
    ];
    let events = explore(Exploration {
        explorer,
        alphabet: &alphabet,
        remaining: 5,
    });
    assert!(events > 100_000, "explored only {events} events");
}

// ---------------------------------------------------------------------------
// Randomised soak
// ---------------------------------------------------------------------------

/// xorshift64*: small, deterministic, good enough to shuffle key presses.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[(self.next() % items.len() as u64) as usize]
    }
}

#[test]
fn randomised_soak_upholds_every_invariant() {
    // Right ⌘ appears several times so sessions are frequent.
    let alphabet = [
        Toggle::Modifier(RIGHT_CMD),
        Toggle::Modifier(RIGHT_CMD),
        Toggle::Modifier(RIGHT_CMD),
        Toggle::Modifier(LEFT_CMD),
        Toggle::Modifier(LEFT_SHIFT),
        Toggle::Modifier(RIGHT_SHIFT),
        Toggle::Modifier(LEFT_CONTROL),
        Toggle::Modifier(RIGHT_CONTROL),
        Toggle::Modifier(LEFT_OPTION),
        Toggle::Modifier(RIGHT_OPTION),
        Toggle::Modifier(FN),
        Toggle::Modifier(CAPS_LOCK),
        Toggle::Plain(S),
        Toggle::Plain(S),
        Toggle::Plain(M),
        Toggle::Plain(M),
        Toggle::Plain(D),
        Toggle::Plain(Z),
        Toggle::Plain(W),
        Toggle::Plain(X),
        Toggle::Plain(C),
        Toggle::Plain(G),
        Toggle::Plain(EQUALS),
        Toggle::Plain(TAB),
        Toggle::Plain(ESCAPE),
        Toggle::Plain(BACKSPACE),
        Toggle::Plain(LEFT_ARROW),
        Toggle::Plain(EXOTIC),
        Toggle::Repeat(S),
        Toggle::Repeat(M),
        Toggle::Repeat(X),
        Toggle::Repeat(D),
    ];
    for seed in 1..=16u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut explorer = Explorer::new();
        let mut triggers = 0u32;
        for _ in 0..40_000 {
            let toggle = rng.pick(&alphabet);
            explorer.apply(toggle);
        }
        // Release everything: the machine must come to rest.
        for key in explorer.held_keys.clone() {
            explorer.apply(Toggle::Plain(key));
        }
        for modifier in explorer.rig.held_modifiers.clone() {
            explorer.apply(Toggle::Modifier(modifier));
        }
        assert_eq!(explorer.rig.phase(), Phase::Idle, "seed {seed}");
        assert!(
            !explorer.rig.machine.has_pending_key_ups(),
            "seed {seed}: a consumed key-down never got its key-up consumed"
        );
        // Sanity: the walk actually exercised the launcher.
        explorer.rig.hold(RIGHT_CMD);
        if explorer.rig.tap(S).is_consumed() {
            triggers += 1;
        }
        assert_eq!(triggers, 1, "seed {seed}: machine unusable after soak");
    }
}

#[test]
fn messages_entry_is_reachable_only_through_its_subpalette() {
    // Guards the fixture itself: M at the root is Messaging, never Messages.
    let mut rig = Rig::new();
    let Fixture {
        messaging,
        messages,
        ..
    } = rig.ids;
    rig.hold(RIGHT_CMD);
    let first = rig.tap(M);
    assert!(first.effects.contains(Effect::ShowPalette(Some(messaging))));
    assert!(!first.effects.contains(Effect::Trigger(messages)));
}
