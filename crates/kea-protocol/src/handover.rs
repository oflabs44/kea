//! What a worker gives to the binary that takes its place, version 1, and what that one says back.
//!
//! It is a contract of its own: a new binary must read what an older one gives. `docs/protocol.md`
//! ("The hand-over") says in which order it comes, and what happens when it makes no sense.

use serde::{Deserialize, Serialize};

use crate::frame::{Frame, Malformed, TooLong};
use crate::hello::{MachineId, Versions};
use crate::rpc;
use crate::text::Text;
use crate::worker::{
    self, FromServer, FromWorker, Input, Output, Place, ProgramId, Size, State, Time,
};

/// The versions of this build, only for the hand-over.
pub const VERSIONS: Versions = Versions::new(1, 1);

/// One frame, of either side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handed<'a> {
    Tell(Tell),
    /// The state that a server gave for the program.
    State(State<'a>),
    Output(Output<'a>),
    /// Input that the program did not take yet. `answers` says nothing here.
    Input(Input<'a>),
    /// A kind that this version does not know. Skip it.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Tell {
    /// The first one.
    Worker(Worker),
    /// Before everything else about this program.
    Program(Program),
    /// The output from this place on is for a terminal of this size.
    Size {
        program: ProgramId,
        at: Place,
        size: Size,
    },
    /// The new binary has everything now.
    Whole {},
    /// The new binary could go on from here: each program, and the end of its output.
    Ready { programs: Vec<(ProgramId, Place)> },
    /// The new binary is the worker now. Without this, it must not touch anything.
    Go {
        /// The process that says it. It ends now, and the new worker collects it.
        copy: u32,
    },
    /// From a newer binary, on either side. Skip it.
    #[serde(other)]
    Unknown,
}

/// The worker itself. A descriptor is a number that is open in the new binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worker {
    /// Of the hand-over, not of the link to a server.
    pub versions: Versions,
    /// The three that the worker was started with.
    pub state: Text,
    pub project: String,
    pub machine: MachineId,
    /// The descriptor of the socket that it listens on.
    pub listener: i32,
    /// The descriptor of the state folder, which has the lock.
    pub lock: i32,
    /// How many files a program may open: the soft and the hard limit.
    pub files: (u64, u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    /// As in the list for a server, but `end` of an ended program is the place where it ended.
    #[serde(flatten)]
    pub listed: worker::Program,
    /// The descriptor of the worker's side of its terminal, or of the pipe with its output.
    pub output: i32,
    /// The descriptor of the program's side of its terminal. `None` for a plain program.
    pub theirs: Option<i32>,
    /// The place where the output that follows starts.
    pub start: Place,
    /// Since when nobody reads its output.
    pub since: Time,
    pub tie: Tie,
}

/// How the worker knows a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tie {
    /// It is the parent. The system keeps the process ID until the worker collects it.
    Child,
    /// It is not, after a way back. The ID can go to another process when the program ended.
    Adopted {
        /// A number that the system gives a process once: on Linux, when the program started, and
        /// on macOS, its unique identifier. `None`: it had already ended at the way back.
        started: Option<u64>,
    },
}

impl Tell {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        rpc::encode_call(None::<u64>, self)
    }
}

impl<'a> Handed<'a> {
    /// The frames have the same form as on the link to a server. Only the messages are others.
    pub fn decode(frame: Frame<'a>) -> Result<Handed<'a>, Malformed> {
        if frame.kind == rpc::KIND {
            return match rpc::decode(frame.content)? {
                rpc::Message::Notification(call) => Ok(Handed::Tell(call.read(None)?)),
                _ => Err(Malformed::new("a hand-over has only notifications")),
            };
        }
        Ok(match FromWorker::decode(frame)? {
            FromWorker::Output(output) => Handed::Output(output),
            FromWorker::State(state) => Handed::State(state),
            _ => match FromServer::decode(frame)? {
                FromServer::Input(input) => Handed::Input(input),
                _ => Handed::Unknown,
            },
        })
    }
}
