//! Physical keycode → ASCII binding key, via the ASCII-capable layout.
//!
//! Bindings are stored as characters (`s`), but the event tap sees physical
//! keycodes. The translation must not depend on the *active* input source:
//! with a Cyrillic or Kana layout selected, keycode 1 produces `ы` or `と`,
//! and `Right ⌘ + S` would stop working. macOS keeps track of the user's
//! most recent ASCII-capable layout for exactly this purpose, so the table is
//! built from that (`TISCopyCurrentASCIICapableKeyboardLayoutInputSource` +
//! `UCKeyTranslate`) — which also makes Dvorak and Colemak users' bindings
//! follow the letters printed on their layout.
//!
//! The table is rebuilt on the main thread whenever the input source changes
//! and read lock-free from the event tap thread.

use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU8, Ordering};

use objc2_core_foundation::{CFData, CFRetained};
use rightmand_core::key::{Key, KeyCode};

use super::ffi;

/// Number of virtual keycodes macOS defines.
const KEYCODE_COUNT: usize = 128;

/// US ANSI positions, used when the layout has no `uchr` data to translate
/// with (possible for a few legacy layouts).
const US_ANSI: [(u16, char); 47] = [
    (0, 'a'),
    (1, 's'),
    (2, 'd'),
    (3, 'f'),
    (4, 'h'),
    (5, 'g'),
    (6, 'z'),
    (7, 'x'),
    (8, 'c'),
    (9, 'v'),
    (11, 'b'),
    (12, 'q'),
    (13, 'w'),
    (14, 'e'),
    (15, 'r'),
    (16, 'y'),
    (17, 't'),
    (18, '1'),
    (19, '2'),
    (20, '3'),
    (21, '4'),
    (22, '6'),
    (23, '5'),
    (24, '='),
    (25, '9'),
    (26, '7'),
    (27, '-'),
    (28, '8'),
    (29, '0'),
    (30, ']'),
    (31, 'o'),
    (32, 'u'),
    (33, '['),
    (34, 'i'),
    (35, 'p'),
    (37, 'l'),
    (38, 'j'),
    (39, '\''),
    (40, 'k'),
    (41, ';'),
    (42, '\\'),
    (43, ','),
    (44, '/'),
    (45, 'n'),
    (46, 'm'),
    (47, '.'),
    (50, '`'),
];

/// Where a freshly loaded table came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeymapSource {
    /// Translated from the user's ASCII-capable layout.
    AsciiCapableLayout,
    /// The layout could not be read; US ANSI positions are in use.
    UsAnsiFallback,
}

/// A lock-free keycode → [`Key`] table shared with the event tap.
#[derive(Debug)]
pub struct Keymap {
    /// One ASCII byte per keycode; `0` means "no binding key".
    table: [AtomicU8; KEYCODE_COUNT],
}

impl Keymap {
    /// A table preloaded with US ANSI positions. Call [`Keymap::reload`] on
    /// the main thread to replace it with the user's real layout.
    pub fn new() -> Keymap {
        let keymap = Keymap {
            table: [const { AtomicU8::new(0) }; KEYCODE_COUNT],
        };
        keymap.store(&us_ansi_table());
        keymap
    }

    /// The binding key a physical key produces, if any.
    ///
    /// Wait-free; safe to call from the event tap callback.
    pub fn resolve(&self, keycode: KeyCode) -> Option<Key> {
        let slot = self.table.get(usize::from(keycode.0))?;
        match slot.load(Ordering::Relaxed) {
            0 => None,
            byte => Key::new(char::from(byte)),
        }
    }

    /// Rebuilds the table from the current ASCII-capable layout.
    ///
    /// Text Input Sources is main-thread-only API, so this must be called on
    /// the main thread.
    pub fn reload(&self) -> KeymapSource {
        match translate_ascii_layout() {
            Some(table) => {
                self.store(&table);
                KeymapSource::AsciiCapableLayout
            }
            None => {
                self.store(&us_ansi_table());
                KeymapSource::UsAnsiFallback
            }
        }
    }

    fn store(&self, table: &[u8; KEYCODE_COUNT]) {
        for (slot, byte) in self.table.iter().zip(table) {
            slot.store(*byte, Ordering::Relaxed);
        }
    }
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap::new()
    }
}

fn us_ansi_table() -> [u8; KEYCODE_COUNT] {
    let mut table = [0u8; KEYCODE_COUNT];
    for (keycode, character) in US_ANSI {
        table[usize::from(keycode)] = character as u8;
    }
    table
}

/// Translates every keycode through the ASCII-capable layout with no
/// modifiers held. Returns `None` when the layout exposes no `uchr` data.
fn translate_ascii_layout() -> Option<[u8; KEYCODE_COUNT]> {
    // SAFETY: plain C call with no arguments; returns null or a +1 reference.
    let source =
        NonNull::new(unsafe { ffi::TISCopyCurrentASCIICapableKeyboardLayoutInputSource() })?;
    // SAFETY: `source` is a valid +1 Core Foundation reference that we now
    // own; `CFRetained` releases it exactly once when dropped.
    let source = unsafe { CFRetained::from_raw(source) };

    // SAFETY: `source` is a live input source and the key is a valid static
    // CFString. The result is null or a CFData borrowed from `source`.
    let data =
        unsafe { ffi::TISGetInputSourceProperty(&source, ffi::kTISPropertyUnicodeKeyLayoutData) };
    // SAFETY: for this property key the value is documented to be a CFData;
    // it stays alive for as long as `source`, which outlives every use below.
    let data: &CFData = unsafe { data.cast::<CFData>().as_ref() }?;
    let layout = data.byte_ptr();
    if layout.is_null() {
        return None;
    }

    // SAFETY: no arguments; reads a low-memory global.
    let keyboard_type = u32::from(unsafe { ffi::LMGetKbdType() });
    let mut table = [0u8; KEYCODE_COUNT];
    let mut mapped = 0usize;
    for (keycode, slot) in table.iter_mut().enumerate() {
        let mut dead_key_state = 0u32;
        let mut length = 0usize;
        let mut buffer = [0u16; 4];
        // SAFETY: `layout` points at the layout's `UCKeyboardLayout` bytes,
        // kept alive by `source`. The out-pointers reference live locals, and
        // `max_string_length` matches the buffer's capacity.
        let status = unsafe {
            ffi::UCKeyTranslate(
                layout.cast(),
                keycode as u16,
                ffi::kUCKeyActionDown,
                0,
                keyboard_type,
                ffi::kUCKeyTranslateNoDeadKeysMask,
                ptr::from_mut(&mut dead_key_state),
                buffer.len(),
                ptr::from_mut(&mut length),
                buffer.as_mut_ptr(),
            )
        };
        if status != 0 || length != 1 {
            continue;
        }
        let Some(key) = char::from_u32(u32::from(buffer[0])).and_then(Key::new) else {
            continue;
        };
        *slot = key.as_char() as u8;
        mapped += 1;
    }
    // A layout that maps almost nothing is not a usable ASCII layout.
    (mapped >= 26).then_some(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: char) -> Option<Key> {
        Key::new(c)
    }

    #[test]
    fn default_table_is_us_ansi() {
        let keymap = Keymap::new();
        assert_eq!(keymap.resolve(KeyCode(1)), key('s'));
        assert_eq!(keymap.resolve(KeyCode(46)), key('m'));
        assert_eq!(keymap.resolve(KeyCode(24)), key('='));
        assert_eq!(keymap.resolve(KeyCode(18)), key('1'));
    }

    #[test]
    fn non_character_keys_resolve_to_nothing() {
        let keymap = Keymap::new();
        for keycode in [36, 48, 49, 51, 53, 54, 55, 123, 127, 128, 300, u16::MAX] {
            assert_eq!(keymap.resolve(KeyCode(keycode)), None, "keycode {keycode}");
        }
    }

    #[test]
    fn fallback_table_has_no_duplicate_keycodes_and_covers_the_alphabet() {
        let mut seen = std::collections::BTreeSet::new();
        for (keycode, _) in US_ANSI {
            assert!(seen.insert(keycode), "keycode {keycode} listed twice");
        }
        let table = us_ansi_table();
        for letter in 'a'..='z' {
            assert!(table.contains(&(letter as u8)), "missing {letter}");
        }
        for digit in '0'..='9' {
            assert!(table.contains(&(digit as u8)), "missing {digit}");
        }
    }

    #[test]
    fn reload_always_leaves_a_usable_table() {
        // Works whether or not the test process can reach Text Input Sources.
        let keymap = Keymap::new();
        let _source = keymap.reload();
        let letters = (0..KEYCODE_COUNT as u16)
            .filter_map(|keycode| keymap.resolve(KeyCode(keycode)))
            .filter(|key| key.as_char().is_ascii_lowercase())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(letters.len(), 26, "every letter must be reachable");
    }
}
