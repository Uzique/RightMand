//! Physical keys, binding keys, and the modifier-flag invariant.
//!
//! Three distinct concepts live here and must never be confused:
//!
//! * [`KeyCode`] — a *physical* key position (a macOS virtual keycode). It is
//!   what the event tap sees and what the state machine uses to pair a
//!   consumed `keyDown` with its `keyUp`.
//! * [`Key`] — a *binding* key: the ASCII character a physical key produces on
//!   the user's ASCII-capable keyboard layout. It is what the config stores,
//!   so `s` means "the key labelled S" on QWERTY, Dvorak and Colemak alike,
//!   and keeps working while a non-Latin input source is active.
//! * [`ModifierFlags`] — the raw `CGEventFlags` word, including the
//!   device-dependent bits that tell the left and right modifier keys apart.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A physical key position: a macOS virtual keycode (`kVK_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyCode(pub u16);

impl KeyCode {
    /// `kVK_Delete` — the Backspace key.
    pub const DELETE: KeyCode = KeyCode(51);
    /// `kVK_Escape`.
    pub const ESCAPE: KeyCode = KeyCode(53);
    /// `kVK_RightCommand`.
    pub const RIGHT_COMMAND: KeyCode = KeyCode(54);
    /// `kVK_Command` — the *left* Command key.
    pub const LEFT_COMMAND: KeyCode = KeyCode(55);
}

/// A binding key: one printable, non-space ASCII character, letters stored
/// lowercase.
///
/// The invariant is structural — a `Key` holding anything else cannot be
/// constructed — so every lookup is a plain byte comparison.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(u8);

impl Key {
    /// Builds a key from a character, normalising letters to lowercase.
    ///
    /// Returns `None` for anything that is not printable non-space ASCII.
    pub fn new(c: char) -> Option<Key> {
        if c.is_ascii_graphic() {
            Some(Key(c.to_ascii_lowercase() as u8))
        } else {
            None
        }
    }

    /// Parses a one-character string such as `"s"` or `"S"`.
    pub fn parse(text: &str) -> Option<Key> {
        let mut chars = text.chars();
        let first = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        Key::new(first)
    }

    /// The normalised (lowercase) character.
    pub fn as_char(self) -> char {
        self.0 as char
    }

    /// The character as shown on a keycap: letters uppercase.
    pub fn keycap(self) -> char {
        (self.0 as char).to_ascii_uppercase()
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({:?})", self.as_char())
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.keycap())
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut buf = [0u8; 4];
        serializer.serialize_str(self.as_char().encode_utf8(&mut buf))
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Key, D::Error> {
        let text = String::deserialize(deserializer)?;
        Key::parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "invalid shortcut key {text:?}: expected one printable ASCII character"
            ))
        })
    }
}

/// How a flags word relates to the Right-Command-only invariant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagState {
    /// Right Command is not held at all.
    Released,
    /// Right Command is held and *nothing else* is: the only state in which
    /// RightMand may act.
    RightCommandOnly,
    /// Right Command is held together with Left Command or any other
    /// modifier. RightMand must step aside.
    Contaminated,
}

/// The raw `CGEventFlags` word of an event.
///
/// Device-independent bits (`kCGEventFlagMask*`) say *that* a modifier is
/// down; device-dependent bits (`NX_DEVICE*KEYMASK`) say *which* physical key
/// it is. RightMand only ever trusts the device-dependent Command bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ModifierFlags(pub u64);

impl ModifierFlags {
    /// `NX_DEVICELCTLKEYMASK`
    pub const DEVICE_LEFT_CONTROL: u64 = 0x0000_0001;
    /// `NX_DEVICELSHIFTKEYMASK`
    pub const DEVICE_LEFT_SHIFT: u64 = 0x0000_0002;
    /// `NX_DEVICERSHIFTKEYMASK`
    pub const DEVICE_RIGHT_SHIFT: u64 = 0x0000_0004;
    /// `NX_DEVICELCMDKEYMASK` — physical Left Command (`kVK_Command`, 55).
    pub const DEVICE_LEFT_COMMAND: u64 = 0x0000_0008;
    /// `NX_DEVICERCMDKEYMASK` — physical Right Command (`kVK_RightCommand`, 54).
    pub const DEVICE_RIGHT_COMMAND: u64 = 0x0000_0010;
    /// `NX_DEVICELALTKEYMASK`
    pub const DEVICE_LEFT_OPTION: u64 = 0x0000_0020;
    /// `NX_DEVICERALTKEYMASK`
    pub const DEVICE_RIGHT_OPTION: u64 = 0x0000_0040;
    /// `NX_DEVICERCTLKEYMASK`
    pub const DEVICE_RIGHT_CONTROL: u64 = 0x0000_2000;

    /// `kCGEventFlagMaskAlphaShift` (Caps Lock). Deliberately *not* part of
    /// the invariant: Caps Lock is a toggle, not a held modifier.
    pub const CAPS_LOCK: u64 = 0x0001_0000;
    /// `kCGEventFlagMaskShift`
    pub const SHIFT: u64 = 0x0002_0000;
    /// `kCGEventFlagMaskControl`
    pub const CONTROL: u64 = 0x0004_0000;
    /// `kCGEventFlagMaskAlternate`
    pub const OPTION: u64 = 0x0008_0000;
    /// `kCGEventFlagMaskCommand`
    pub const COMMAND: u64 = 0x0010_0000;
    /// `kCGEventFlagMaskNumericPad`. Not part of the invariant: it marks
    /// keypad keys, it is not a modifier the user holds.
    pub const NUMERIC_PAD: u64 = 0x0020_0000;
    /// `kCGEventFlagMaskSecondaryFn`. Set while Fn/Globe is held — and also
    /// synthesised by macOS on arrow, navigation and function keys, which is
    /// exactly what makes `Right ⌘ + ←` fall through to the system untouched.
    pub const FUNCTION: u64 = 0x0080_0000;

    /// Every bit that disqualifies an event from RightMand processing.
    ///
    /// The specification names Control, Option and Fn. Shift is included as
    /// well: `Right ⌘ + ⇧ + S` is "Save As…", not a RightMand chord, and
    /// treating it as one would break a native shortcut.
    pub const DISQUALIFYING: u64 = Self::DEVICE_LEFT_COMMAND
        | Self::DEVICE_LEFT_CONTROL
        | Self::DEVICE_RIGHT_CONTROL
        | Self::DEVICE_LEFT_OPTION
        | Self::DEVICE_RIGHT_OPTION
        | Self::DEVICE_LEFT_SHIFT
        | Self::DEVICE_RIGHT_SHIFT
        | Self::CONTROL
        | Self::OPTION
        | Self::SHIFT
        | Self::FUNCTION;

    /// Flags with nothing held.
    pub const NONE: ModifierFlags = ModifierFlags(0);

    /// Whether the physical Right Command key is down.
    pub fn right_command_down(self) -> bool {
        self.0 & Self::DEVICE_RIGHT_COMMAND != 0
    }

    /// Whether the physical Left Command key is down.
    pub fn left_command_down(self) -> bool {
        self.0 & Self::DEVICE_LEFT_COMMAND != 0
    }

    /// The hard invariant: Right Command is down, Left Command is not, and no
    /// other modifier is held.
    pub fn is_right_command_only(self) -> bool {
        self.right_command_down() && self.0 & Self::DISQUALIFYING == 0
    }

    /// Classifies the flags against the invariant.
    pub fn classify(self) -> FlagState {
        if !self.right_command_down() {
            FlagState::Released
        } else if self.0 & Self::DISQUALIFYING == 0 {
            FlagState::RightCommandOnly
        } else {
            FlagState::Contaminated
        }
    }
}

impl fmt::Debug for ModifierFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ModifierFlags({:#010x})", self.0)
    }
}

/// A fixed-size set of physical keycodes, used to pair consumed key-downs
/// with their key-ups without allocating inside the event tap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyCodeSet([u64; 4]);

impl KeyCodeSet {
    /// Number of distinct keycodes the set can hold. Real macOS virtual
    /// keycodes are all below 128; the headroom covers exotic HID devices.
    pub const CAPACITY: u16 = 256;

    /// Whether `code` fits in the set at all.
    pub fn can_hold(code: KeyCode) -> bool {
        code.0 < Self::CAPACITY
    }

    /// Adds `code`. Out-of-range codes are ignored.
    pub fn insert(&mut self, code: KeyCode) {
        if let Some((word, bit)) = Self::slot(code) {
            self.0[word] |= bit;
        }
    }

    /// Removes `code`, returning whether it was present.
    pub fn remove(&mut self, code: KeyCode) -> bool {
        match Self::slot(code) {
            Some((word, bit)) => {
                let present = self.0[word] & bit != 0;
                self.0[word] &= !bit;
                present
            }
            None => false,
        }
    }

    /// Whether `code` is present.
    pub fn contains(&self, code: KeyCode) -> bool {
        match Self::slot(code) {
            Some((word, bit)) => self.0[word] & bit != 0,
            None => false,
        }
    }

    /// Whether the set holds no keycodes.
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|word| *word == 0)
    }

    /// Removes every keycode.
    pub fn clear(&mut self) {
        self.0 = [0; 4];
    }

    fn slot(code: KeyCode) -> Option<(usize, u64)> {
        if Self::can_hold(code) {
            Some((usize::from(code.0 / 64), 1u64 << (code.0 % 64)))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: u64 = ModifierFlags::DEVICE_RIGHT_COMMAND | ModifierFlags::COMMAND;
    const L: u64 = ModifierFlags::DEVICE_LEFT_COMMAND | ModifierFlags::COMMAND;

    #[test]
    fn hardware_masks_match_iokit() {
        assert_eq!(ModifierFlags::DEVICE_LEFT_COMMAND, 0x0000_0008);
        assert_eq!(ModifierFlags::DEVICE_RIGHT_COMMAND, 0x0000_0010);
        assert_eq!(KeyCode::LEFT_COMMAND, KeyCode(55));
        assert_eq!(KeyCode::RIGHT_COMMAND, KeyCode(54));
    }

    #[test]
    fn right_command_alone_satisfies_invariant() {
        assert!(ModifierFlags(R).is_right_command_only());
        assert_eq!(ModifierFlags(R).classify(), FlagState::RightCommandOnly);
        // The non-coalesced bit (0x100), Caps Lock and the keypad marker are
        // not held modifiers and must not disqualify.
        let noise = 0x100 | ModifierFlags::CAPS_LOCK | ModifierFlags::NUMERIC_PAD;
        assert!(ModifierFlags(R | noise).is_right_command_only());
    }

    #[test]
    fn left_command_never_satisfies_invariant() {
        assert!(!ModifierFlags(L).is_right_command_only());
        assert_eq!(ModifierFlags(L).classify(), FlagState::Released);
        assert!(!ModifierFlags(L | R).is_right_command_only());
        assert_eq!(ModifierFlags(L | R).classify(), FlagState::Contaminated);
    }

    #[test]
    fn device_independent_command_bit_alone_is_not_right_command() {
        // Synthetic events often carry only kCGEventFlagMaskCommand.
        let flags = ModifierFlags(ModifierFlags::COMMAND);
        assert!(!flags.right_command_down());
        assert_eq!(flags.classify(), FlagState::Released);
    }

    #[test]
    fn every_other_modifier_disqualifies() {
        let others = [
            ModifierFlags::DEVICE_LEFT_CONTROL,
            ModifierFlags::DEVICE_RIGHT_CONTROL,
            ModifierFlags::DEVICE_LEFT_OPTION,
            ModifierFlags::DEVICE_RIGHT_OPTION,
            ModifierFlags::DEVICE_LEFT_SHIFT,
            ModifierFlags::DEVICE_RIGHT_SHIFT,
            ModifierFlags::CONTROL,
            ModifierFlags::OPTION,
            ModifierFlags::SHIFT,
            ModifierFlags::FUNCTION,
        ];
        for bit in others {
            let flags = ModifierFlags(R | bit);
            assert!(
                !flags.is_right_command_only(),
                "bit {bit:#x} must disqualify"
            );
            assert_eq!(flags.classify(), FlagState::Contaminated);
        }
    }

    #[test]
    fn key_normalises_and_rejects() {
        assert_eq!(Key::new('S'), Key::new('s'));
        assert_eq!(Key::new('s').unwrap().as_char(), 's');
        assert_eq!(Key::new('s').unwrap().keycap(), 'S');
        assert_eq!(Key::new('1').unwrap().to_string(), "1");
        assert_eq!(Key::new(' '), None);
        assert_eq!(Key::new('\n'), None);
        assert_eq!(Key::new('é'), None);
        assert_eq!(Key::parse("ab"), None);
        assert_eq!(Key::parse(""), None);
        assert_eq!(Key::parse(";"), Key::new(';'));
    }

    #[test]
    fn key_serde_round_trip() {
        let key = Key::new('M').unwrap();
        let json = serde_json::to_string(&key).unwrap();
        assert_eq!(json, "\"m\"");
        assert_eq!(serde_json::from_str::<Key>("\"M\"").unwrap(), key);
        assert!(serde_json::from_str::<Key>("\"mm\"").is_err());
        assert!(serde_json::from_str::<Key>("\" \"").is_err());
    }

    #[test]
    fn keycode_set_tracks_membership() {
        let mut set = KeyCodeSet::default();
        assert!(set.is_empty());
        set.insert(KeyCode(0));
        set.insert(KeyCode(63));
        set.insert(KeyCode(64));
        set.insert(KeyCode(255));
        set.insert(KeyCode(256)); // out of range: ignored
        assert!(set.contains(KeyCode(0)));
        assert!(set.contains(KeyCode(63)));
        assert!(set.contains(KeyCode(64)));
        assert!(set.contains(KeyCode(255)));
        assert!(!set.contains(KeyCode(256)));
        assert!(!set.contains(KeyCode(1)));
        assert!(set.remove(KeyCode(63)));
        assert!(!set.remove(KeyCode(63)));
        assert!(!set.remove(KeyCode(1000)));
        set.clear();
        assert!(set.is_empty());
    }
}
