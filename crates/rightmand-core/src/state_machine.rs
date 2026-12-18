//! The Right-Command state machine.
//!
//! A pure, deterministic, allocation-free function from keyboard events to
//! decisions. It performs no I/O and knows nothing about macOS: the event tap
//! feeds it [`InputEvent`]s and carries out the returned [`Decision`].
//!
//! # Rules
//!
//! 1. **Arming.** A session starts only on a *fresh press* of the physical
//!    Right Command key while the flags satisfy
//!    [`ModifierFlags::is_right_command_only`]. Nothing else can start one.
//! 2. **Stepping aside.** If Left Command or any other modifier is seen while
//!    Right Command is held — before, during or at the same instant — the
//!    session ends and RightMand stays [`Phase::Suppressed`] until Right
//!    Command is physically released. Releasing only the other modifier does
//!    not re-arm.
//! 3. **Root palette.** A bound key is consumed and acts. An *unbound* key
//!    passes through untouched and suppresses the session: the user is using
//!    Right Command as a plain Command key, so RightMand stays out of the way
//!    until it is released.
//! 4. **Subpalettes.** A key bound to a subpalette descends into it; the
//!    session stays alive for as long as Right Command is held, regardless of
//!    whether the previous key has been released (rollover). Inside a
//!    subpalette every key is consumed — an unbound key is rejected rather
//!    than leaked to the frontmost app as an accidental `⌘X`.
//! 5. **Navigation.** Backspace steps up one level (at the root it is an
//!    ordinary unbound key, so `Right ⌘ + ⌫` keeps its native meaning);
//!    Escape cancels.
//! 6. **Pairing.** Every consumed key-down has its auto-repeats and its
//!    key-up consumed too, even if Right Command is released first, so the
//!    frontmost app never sees half a keystroke.
//! 7. **Never consumed.** `flagsChanged` events, and any key-down that does
//!    not satisfy the invariant.

use std::sync::Arc;

use crate::key::{FlagState, Key, KeyCode, KeyCodeSet, ModifierFlags};
use crate::palette::{Binding, EntryId, Lookup, NodeId, PaletteIndex};

/// The kind of keyboard event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    /// A modifier key went down or up (`kCGEventFlagsChanged`).
    FlagsChanged,
    /// A key went down (`kCGEventKeyDown`).
    KeyDown {
        /// `kCGKeyboardEventAutorepeat != 0`.
        autorepeat: bool,
    },
    /// A key went up (`kCGEventKeyUp`).
    KeyUp,
}

/// One keyboard event, as seen by the event tap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEvent {
    /// What happened.
    pub kind: InputKind,
    /// The physical key.
    pub keycode: KeyCode,
    /// The key's character on the ASCII-capable layout, if it has one.
    pub key: Option<Key>,
    /// The event's full modifier flags.
    pub flags: ModifierFlags,
}

/// What the event tap must do with the event itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// Return the event unmodified.
    PassThrough,
    /// Swallow the event (return null from the tap).
    Consume,
}

/// A side effect for the application to carry out, off the tap thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// A session began at the root palette. Start the HUD show-delay timer.
    SessionStarted,
    /// The user navigated; show this palette's HUD immediately. `None` is
    /// the root palette.
    ShowPalette(Option<EntryId>),
    /// Run an entry's action and hide the HUD. The session stays alive so the
    /// key can be pressed again (window cycling).
    Trigger(EntryId),
    /// Open the quick-assign recorder for the frontmost app.
    QuickAssign,
    /// A key with no binding was pressed inside a subpalette.
    Reject,
    /// The session is over: hide the HUD and forget per-session state.
    SessionEnded,
}

/// The (at most two) effects of one event, stored inline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects([Option<Effect>; 2]);

impl Effects {
    /// No effects.
    pub const NONE: Effects = Effects([None, None]);

    /// A single effect.
    pub const fn one(effect: Effect) -> Effects {
        Effects([Some(effect), None])
    }

    /// The effects, in order.
    pub fn iter(&self) -> impl Iterator<Item = Effect> + '_ {
        self.0.iter().flatten().copied()
    }

    /// Whether there are no effects.
    pub fn is_empty(&self) -> bool {
        self.0[0].is_none()
    }

    /// Number of effects.
    pub fn len(&self) -> usize {
        self.0.iter().flatten().count()
    }

    /// Whether `effect` is among them.
    pub fn contains(&self, effect: Effect) -> bool {
        self.iter().any(|candidate| candidate == effect)
    }

    fn push(&mut self, effect: Effect) {
        match self.0.iter_mut().find(|slot| slot.is_none()) {
            Some(slot) => *slot = Some(effect),
            None => debug_assert!(false, "an event produced more than two effects"),
        }
    }
}

/// The state machine's verdict on one event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    /// What to do with the event.
    pub disposition: Disposition,
    /// What to do besides.
    pub effects: Effects,
}

impl Decision {
    /// Pass the event through with no side effects.
    pub const PASS: Decision = Decision {
        disposition: Disposition::PassThrough,
        effects: Effects::NONE,
    };

    /// Swallow the event with no side effects.
    pub const CONSUME: Decision = Decision {
        disposition: Disposition::Consume,
        effects: Effects::NONE,
    };

    /// Pass the event through and carry out one effect.
    pub const fn pass_with(effect: Effect) -> Decision {
        Decision {
            disposition: Disposition::PassThrough,
            effects: Effects::one(effect),
        }
    }

    /// Whether the event must be swallowed.
    pub fn is_consumed(&self) -> bool {
        self.disposition == Disposition::Consume
    }
}

/// Externally visible state, for diagnostics and tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Right Command is not held.
    Idle,
    /// A session is live at this palette (`None` = root).
    Active(Option<EntryId>),
    /// Right Command is held but RightMand has stepped aside until release.
    Suppressed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    Active(NodeId),
    Suppressed,
}

/// The Right-Command finite state machine. See the module docs for the rules.
#[derive(Clone, Debug)]
pub struct StateMachine {
    index: Arc<PaletteIndex>,
    state: State,
    consumed: KeyCodeSet,
    paused: bool,
}

impl StateMachine {
    /// Creates an idle machine over a compiled palette.
    pub fn new(index: Arc<PaletteIndex>) -> StateMachine {
        StateMachine {
            index,
            state: State::Idle,
            consumed: KeyCodeSet::default(),
            paused: false,
        }
    }

    /// Feeds one event through the machine.
    pub fn handle(&mut self, event: InputEvent) -> Decision {
        let flag_state = event.flags.classify();
        let ended = self.sync_with_flags(flag_state);
        let mut decision = match event.kind {
            InputKind::FlagsChanged => self.on_flags_changed(FlagsChange {
                keycode: event.keycode,
                flag_state,
            }),
            InputKind::KeyUp => self.on_key_up(event.keycode),
            InputKind::KeyDown { autorepeat: true } => self.on_autorepeat(event.keycode),
            InputKind::KeyDown { autorepeat: false } => {
                self.on_key_down(KeyPress { event, flag_state })
            }
        };
        // A session that the flags just ended cannot produce anything else
        // for the same event, so this never overflows.
        if let Some(effect) = ended {
            decision.effects.push(effect);
        }
        decision
    }

    /// Swaps in a newly compiled palette. A live session is ended, because
    /// its position may no longer exist.
    pub fn set_index(&mut self, index: Arc<PaletteIndex>) -> Effects {
        self.index = index;
        self.interrupt()
    }

    /// Pauses or resumes RightMand. While paused no session can start;
    /// already-consumed keys still have their key-ups consumed.
    pub fn set_paused(&mut self, paused: bool) -> Effects {
        self.paused = paused;
        if paused {
            self.interrupt()
        } else {
            Effects::NONE
        }
    }

    /// Whether RightMand is paused.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Forgets everything, including which keys were consumed. Called after
    /// the event tap was disabled and events may have been missed.
    pub fn reset(&mut self) -> Effects {
        let effects = self.interrupt();
        self.state = State::Idle;
        self.consumed.clear();
        effects
    }

    /// The current phase.
    pub fn phase(&self) -> Phase {
        match self.state {
            State::Idle => Phase::Idle,
            State::Active(node) => Phase::Active(self.index.entry(node)),
            State::Suppressed => Phase::Suppressed,
        }
    }

    /// Whether any consumed key is still waiting for its key-up.
    pub fn has_pending_key_ups(&self) -> bool {
        !self.consumed.is_empty()
    }

    /// Ends a live session, leaving the machine suppressed until Right
    /// Command is released.
    fn interrupt(&mut self) -> Effects {
        let mut effects = Effects::NONE;
        if let State::Active(_) = self.state {
            self.state = State::Suppressed;
            effects.push(Effect::SessionEnded);
        }
        effects
    }

    /// Brings the state in line with what the flags say is physically held.
    /// Returns the effect of a session the flags just ended.
    fn sync_with_flags(&mut self, flag_state: FlagState) -> Option<Effect> {
        let was_active = matches!(self.state, State::Active(_));
        match flag_state {
            FlagState::Released => self.state = State::Idle,
            FlagState::Contaminated if was_active => self.state = State::Suppressed,
            _ => return None,
        }
        was_active.then_some(Effect::SessionEnded)
    }

    /// Right Command is held but no session was armed for it: step aside
    /// until it is released.
    fn settle_unarmed(&mut self, flag_state: FlagState) {
        if self.state == State::Idle && flag_state != FlagState::Released {
            self.state = State::Suppressed;
        }
    }

    fn on_flags_changed(&mut self, change: FlagsChange) -> Decision {
        let fresh_right_press = self.state == State::Idle
            && change.keycode == KeyCode::RIGHT_COMMAND
            && change.flag_state == FlagState::RightCommandOnly
            && !self.paused;
        if fresh_right_press {
            self.state = State::Active(PaletteIndex::ROOT);
            return Decision::pass_with(Effect::SessionStarted);
        }
        self.settle_unarmed(change.flag_state);
        Decision::PASS
    }

    fn on_key_up(&mut self, keycode: KeyCode) -> Decision {
        if self.consumed.remove(keycode) {
            Decision::CONSUME
        } else {
            Decision::PASS
        }
    }

    fn on_autorepeat(&mut self, keycode: KeyCode) -> Decision {
        if self.consumed.contains(keycode) {
            Decision::CONSUME
        } else {
            Decision::PASS
        }
    }

    fn on_key_down(&mut self, press: KeyPress) -> Decision {
        // A fresh press means any earlier press of this key is over, even if
        // its key-up never reached us.
        self.consumed.remove(press.event.keycode);
        self.settle_unarmed(press.flag_state);
        match self.state {
            State::Active(node) if press.flag_state == FlagState::RightCommandOnly => self
                .on_session_key(SessionKey {
                    node,
                    event: press.event,
                }),
            _ => Decision::PASS,
        }
    }

    /// A fresh key-down inside a live session with clean flags.
    fn on_session_key(&mut self, req: SessionKey) -> Decision {
        let SessionKey { node, event } = req;
        if !KeyCodeSet::can_hold(event.keycode) {
            // Its key-up could not be paired, so it must not be consumed.
            return self.step_aside();
        }
        if event.keycode == KeyCode::ESCAPE {
            self.state = State::Suppressed;
            return self.consume(Consumed {
                keycode: event.keycode,
                effects: Effects::one(Effect::SessionEnded),
            });
        }
        if event.keycode == KeyCode::DELETE {
            if let Some(parent) = self.index.parent(node) {
                self.state = State::Active(parent);
                return self.consume(Consumed {
                    keycode: event.keycode,
                    effects: Effects::one(Effect::ShowPalette(self.index.entry(parent))),
                });
            }
        }

        let binding = event
            .key
            .and_then(|key| self.index.lookup(Lookup { node, key }));
        let effects = match binding {
            Some(Binding::Trigger(entry)) => Effects::one(Effect::Trigger(entry)),
            Some(Binding::Enter(child)) => {
                self.state = State::Active(child);
                Effects::one(Effect::ShowPalette(self.index.entry(child)))
            }
            Some(Binding::QuickAssign) => {
                self.state = State::Suppressed;
                let mut effects = Effects::one(Effect::QuickAssign);
                effects.push(Effect::SessionEnded);
                effects
            }
            None if node == PaletteIndex::ROOT => return self.step_aside(),
            None => Effects::one(Effect::Reject),
        };
        self.consume(Consumed {
            keycode: event.keycode,
            effects,
        })
    }

    /// Ends the session and lets the current event through untouched.
    fn step_aside(&mut self) -> Decision {
        self.state = State::Suppressed;
        Decision::pass_with(Effect::SessionEnded)
    }

    /// Swallows a key-down and remembers to swallow its key-up.
    fn consume(&mut self, consumed: Consumed) -> Decision {
        self.consumed.insert(consumed.keycode);
        Decision {
            disposition: Disposition::Consume,
            effects: consumed.effects,
        }
    }
}

/// A modifier transition, already classified.
#[derive(Clone, Copy, Debug)]
struct FlagsChange {
    keycode: KeyCode,
    flag_state: FlagState,
}

/// A fresh (non-repeat) key-down, already classified.
#[derive(Clone, Copy, Debug)]
struct KeyPress {
    event: InputEvent,
    flag_state: FlagState,
}

/// A key-down being swallowed, with what it caused.
#[derive(Clone, Copy, Debug)]
struct Consumed {
    keycode: KeyCode,
    effects: Effects,
}

/// A fresh key-down arriving at a live session.
#[derive(Clone, Copy, Debug)]
struct SessionKey {
    node: NodeId,
    event: InputEvent,
}
