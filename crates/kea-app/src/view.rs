//! The view of a plugin. The window does not draw one yet: the server asks this program to check it.

#[allow(dead_code)]
mod engine;
#[allow(dead_code)]
mod parts;

use kea_term::harmless;

pub use engine::check;

/// A text of a plugin, on one line, that nothing obeys.
fn safe(text: &str) -> String {
    harmless(&text.replace(['\n', '\t'], " "))
}
