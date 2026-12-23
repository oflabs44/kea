//! The worker: a small process that holds the programs of one project and their output, so that
//! they go on when the server stops, crashes, or is updated. `docs/protocol.md` says what it does.
//!
//! - It never reads what is in the output, and has no terminal engine.
//! - It has one thread, which waits for everything in one place and never for one side: not for a
//!   slow server, and not for a program that does not read.
//! - It must never have a second thread, also not one of a library: an update uses `fork`, and
//!   that copies only the thread that calls it.
//! - A panic would end every program of the project. So nothing here may panic on what comes from
//!   outside, and nothing prints: the one who read it can be gone.

mod connection;
mod log;
mod program;
#[expect(
    unsafe_code,
    reason = "the system's calls: all of them are in this file"
)]
mod sys;
mod worker;

use std::path::PathBuf;

pub use kea_protocol::hello::MachineId;
pub use worker::{run, take_over};

/// What the server says when it starts a worker.
pub struct Config {
    /// The folder of this project's worker. It must exist. The worker listens on `socket` in it,
    /// and replaces what a dead worker left there. A lock on the folder, held as long as the worker
    /// lives, keeps a second worker away.
    pub state: PathBuf,
    /// The server's name for the project.
    pub project: String,
    /// The server that this worker belongs to.
    pub machine: MachineId,
}
