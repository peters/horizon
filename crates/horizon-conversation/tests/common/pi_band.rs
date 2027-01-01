//! A row as Pi draws it in a message of the person or in a tool call.
//!
//! Include this file with `#[path]`: only some tests need it.

/// The palette color of a message of the person.
pub const PERSON: u8 = 236;

/// One full-width background band. A message or a tool call is at least two
/// bands of one color, and one of them is empty.
pub fn band(color: u8, text: &str) -> String {
    format!("\x1b[48;5;{color}m {text}{:30}\x1b[0m", "")
}
