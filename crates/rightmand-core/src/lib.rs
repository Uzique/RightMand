//! # rightmand-core
//!
//! The platform-independent heart of RightMand: everything that can be
//! reasoned about, tested and fuzzed without a Mac.
//!
//! * [`key`] — physical keys, binding keys, and the Right-Command-only
//!   modifier invariant.
//! * [`palette`] — the tree of shortcuts and subpalettes, its validation and
//!   structural edits, and the flattened index the event tap reads.
//! * [`state_machine`] — the deterministic finite state machine that decides,
//!   for every keyboard event, whether it belongs to RightMand.
//! * [`config`] — the versioned TOML/JSON schema with atomic persistence.
//!
//! This crate contains no `unsafe` code and no macOS FFI.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod config;
pub mod key;
pub mod palette;
pub mod state_machine;

pub use config::{Config, ConfigError, ConfigFormat, HudPosition, HudSettings, Settings};
pub use key::{FlagState, Key, KeyCode, ModifierFlags};
pub use palette::{Entry, EntryId, Palette, PaletteIndex, RepressAction, Target};
pub use state_machine::{
    Decision, Disposition, Effect, Effects, InputEvent, InputKind, Phase, StateMachine,
};
