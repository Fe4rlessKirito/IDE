//! Rope-backed editing core, independent of any UI toolkit.
//!
//! The GUI/TUI only read `TextBuffer` and call edit methods; all indexing is in
//! Unicode scalar values (chars), which the renderer maps to glyph positions.

pub mod buffer;
pub mod cursor;
pub mod multicursor;

pub use buffer::{Edit, TextBuffer};
pub use cursor::{Cursor, Selection};
pub use multicursor::MultiCursor;
