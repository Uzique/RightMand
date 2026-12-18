//! Everything that talks to macOS below the UI layer: the event tap, the
//! keyboard layout, permissions, file references, launching and scripts.

pub mod apps;
pub mod bookmark;
pub mod event_tap;
mod ffi;
pub mod keymap;
pub mod launcher;
pub mod login_item;
pub mod notify;
pub mod permissions;
pub mod scripts;
