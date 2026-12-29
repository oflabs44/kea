//! The protocol between a Kea server and everything that connects to it: the app, the command
//! line, other servers, and the workers. `docs/protocol.md` is the reference, without Rust.
//!
//! It holds the messages, their framing, the versions, and the names of states. It does no work of
//! its own: it opens no socket and starts no program.
//!
//! It must never depend on:
//!
//! - another Kea crate, because every other one may depend on this one;
//! - an async runtime, also not through another crate, because the worker uses it and stays small;
//! - Rune, which only the app may use.
//!
//! `crates/kea/tests/dependency_rules.rs` checks this. The bytes on the wire must also make sense
//! without Rust, so that a client in another language stays possible.

pub mod agent;
pub mod client;
pub mod conversation;
pub mod frame;
pub mod handover;
pub mod hello;
pub mod rpc;
pub mod state;
pub mod text;
pub mod worker;
