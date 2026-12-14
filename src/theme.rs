//! The few colors nook draws with. They're the terminal's own named
//! colors, so a light or dark theme keeps its look and its contrast.

use ratatui::style::Color;

/// Top-level headings, list markers, the finder's prompt and matches.
pub const ACCENT: Color = Color::Magenta;
pub const HEADING_2: Color = Color::Cyan;
pub const HEADING_3: Color = Color::Blue;
pub const LINK: Color = Color::Blue;
pub const CODE: Color = Color::Yellow;
pub const DONE: Color = Color::Green;
/// Borders, rules, hints and anything that should stay out of the way.
pub const MUTED: Color = Color::DarkGray;
pub const ERROR: Color = Color::Red;
