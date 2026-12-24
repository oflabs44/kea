//! Neovim, for both sides: the server is its client and keeps its picture, and the app will draw
//! from the same picture. Nothing in here reads or writes a socket, and nothing knows of colours
//! or panes.

pub mod feed;
pub mod keys;
pub mod rpc;
pub mod screen;

pub use rmpv::Value;

/// A field of a map that Neovim sent.
pub fn field<'a>(map: &'a Value, name: &str) -> Option<&'a Value> {
    let fields = map.as_map()?;
    let found = fields.iter().find(|(key, _)| key.as_str() == Some(name));
    found.map(|(_, value)| value)
}
