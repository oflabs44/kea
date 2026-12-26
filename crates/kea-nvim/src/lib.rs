//! Neovim, for both sides: the server is its client and keeps its picture, and the app draws from the
//! same picture, which it gets as a stream ([`view`]). Nothing in here reads or writes a socket, and nothing knows of colours
//! or panes.

pub mod card;
pub mod command;
pub mod feed;
pub mod hints;
pub mod input;
pub mod keys;
pub mod menu;
pub mod page;
pub mod rpc;
pub mod screen;
pub mod talk;
pub mod view;

pub use rmpv::Value;

/// A field of a map that Neovim sent.
pub fn field<'a>(map: &'a Value, name: &str) -> Option<&'a Value> {
    let fields = map.as_map()?;
    let found = fields.iter().find(|(key, _)| key.as_str() == Some(name));
    found.map(|(_, value)| value)
}
