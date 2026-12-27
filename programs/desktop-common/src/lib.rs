#![no_std]

//! Shared path, file-list and drawing helpers for desktop applications.

pub mod browser;
pub mod display;
pub mod frame;
pub mod listing;
pub mod widgets;

pub use browser::{
    chosen_path, dialog_folder, entries, join, needs_extension, parent, split, Path, PATH_CAPACITY,
};
pub use display::{draw_text, paint_button, rounded, shorten_path, shortened, Look};
pub use frame::write_frame;
pub use listing::{Entries, Entry, MAX_ENTRIES, MAX_ENTRY_NAME};
pub use widgets::{Button, ComboBox, OnOff, RadioButton, TextField, COMBO_MAX_VISIBLE_ROWS};
