//! Source documents are editable; runtime configs contain expanded hotkeys.
mod document;
mod parse;
mod schema;
mod types;
pub use document::ConfigDocument;
pub use parse::DEFAULT_CONFIG;

/// The border color value that follows Windows: the accent color for the focused window, and
/// the inactive frame color for the others.
pub const SYSTEM_COLOR: &str = "system";
pub use schema::*;
pub use types::*;
#[cfg(test)]
mod tests;
