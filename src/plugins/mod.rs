//! Plugins: what rusk can do beside its own commands (see PLUGINS.md).
//!
//! The rest of rusk asks "the plugins" and does not know which there are.
//! One that is built in is a Cargo feature and a module here.

#[cfg(feature = "keywords")]
pub mod keywords;

use std::ops::Range;

use crate::config::ColorValue;

/// What a plugin may add. Every method has an answer for a plugin that has
/// nothing to say to it.
pub trait Plugin {
    /// The word at the start of `text` (a task's, as it is shown: see
    /// [`crate::printable`]) to paint, as a byte range of it, and the color.
    fn head(&self, text: &str) -> Option<(Range<usize>, ColorValue)> {
        let _ = text;
        None
    }
}

/// The plugins built into this rusk.
const BUILT_IN: &[&dyn Plugin] = &[
    #[cfg(feature = "keywords")]
    &keywords::Keywords,
];

/// What the plugins paint at the start of `text`: the first that has
/// something to paint there has its way.
pub fn head(text: &str) -> Option<(Range<usize>, ColorValue)> {
    BUILT_IN.iter().find_map(|plugin| plugin.head(text))
}
