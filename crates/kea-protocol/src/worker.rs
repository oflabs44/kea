//! What a server and a worker say to each other, version 1.
//!
//! [`FromServer`] and [`FromWorker`] are all frames of each direction. `docs/protocol.md` says what
//! each one means and why it is so.

use std::fmt;
use std::num::NonZeroU16;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::frame::{self, Frame, Malformed, TooLong};
use crate::hello::{self, Hello, Versions};
use crate::text::{Environment, Text};

/// The versions of this build, for the link between a server and a worker. Other links count
/// their own.
pub const VERSIONS: Versions = Versions::new(1, 1);

const MESSAGE: u8 = 2;
const OUTPUT: u8 = 3;
const INPUT: u8 = 4;
const STATE: u8 = 5;

/// A program of a worker. The server chooses it, above every other one that this worker has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProgramId(pub u64);

/// A place in a program's output: how many bytes came before it, since the program started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Place(pub u64);

/// A time in ms, on the clock of this machine that also counts while it sleeps: `CLOCK_BOOTTIME` on
/// Linux, `CLOCK_MONOTONIC_RAW` on macOS. Not the one of [`std::time::Instant`], which stops then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(pub u64);

/// The size of a terminal in cells, and of a cell in pixels (0: not known).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub cols: NonZeroU16,
    pub rows: NonZeroU16,
    pub cell_width: u16,
    pub cell_height: u16,
}

// ---- From the server ----

/// A frame from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromServer<'a> {
    Hello(Hello),
    Request(Request),
    Input(Input<'a>),
    /// Keep this picture, and drop the output before it.
    State(State<'a>),
    /// A kind that this version does not know. Refuse it with [`Reason::UnknownMessage`].
    Unknown {
        kind: u8,
    },
}

/// A message with exactly one answer, which repeats the number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Chosen by the server. No two requests without an answer have the same.
    pub request: u64,
    #[serde(flatten)]
    pub ask: Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Ask {
    /// Starts a program in a new terminal of this size. Answer: [`Tell::Started`].
    Start {
        #[serde(flatten)]
        start: Start,
        size: Size,
    },
    /// Starts a program without a terminal, such as Neovim. Its own message, because an old
    /// worker would skip a field and start it the wrong way. Answer: [`Tell::Started`].
    StartPlain {
        #[serde(flatten)]
        start: Start,
    },
    /// Sends the output from this place on, and then all that comes. Answer: [`Tell::Done`].
    Watch { program: ProgramId, from: Place },
    /// Answer: [`Tell::Done`].
    Resize { program: ProgramId, size: Size },
    /// Answer: [`Tell::Done`].
    Signal {
        program: ProgramId,
        to: Target,
        signal: Signal,
    },
    /// Asks what runs in a terminal. Answer: [`Tell::Processes`].
    Inspect { program: ProgramId },
    /// Forgets a program that ended, with its output. Answer: [`Tell::Done`].
    Forget { program: ProgramId },
    /// Becomes this binary and keeps the programs. When it works, the connection ends with no
    /// answer. Its fields never change, because it is the way out for two versions that do not fit.
    Become { binary: Text },
    /// A message from a newer server. Refuse it with [`Reason::UnknownMessage`].
    #[serde(other)]
    Unknown,
}

/// Everything that a program gets, except its terminal.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    /// The ID of the new program.
    pub program: ProgramId,
    /// A path, or a name to find on the `PATH` of `env`.
    pub command: Text,
    /// Without the command itself.
    pub args: Vec<Text>,
    /// An absolute path.
    pub folder: Text,
    /// The whole environment: the worker adds nothing.
    pub env: Environment,
}

/// Which processes a signal reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// The process group in the foreground of the terminal.
    Foreground,
    /// Only the process that the worker started.
    Program,
    /// Every process in the session of the program.
    Session,
}

/// By name, because the numbers differ between Linux and macOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Hup,
    Int,
    Quit,
    Term,
    Kill,
    Cont,
}

/// Bytes for a program to read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Input<'a> {
    pub program: ProgramId,
    /// These bytes answer the program's questions before this place in its output. Place 0, which
    /// has nothing before it: a person typed them.
    pub answers: Place,
    pub bytes: &'a [u8],
}

// ---- From the worker ----

/// A frame from the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromWorker<'a> {
    Hello(Hello),
    Tell(Tell),
    Output(Output<'a>),
    /// The picture that a server gave before: it stands for all output before its place.
    State(State<'a>),
    /// A kind that this version does not know. Skip it.
    Unknown {
        kind: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tell", rename_all = "snake_case")]
pub enum Tell {
    /// All programs. It comes once, right after the worker's hello.
    Programs {
        /// The server's name for the project, which it gave when it started the worker.
        project: String,
        programs: Vec<Listed>,
    },

    /// The program runs, as this process.
    Started { request: u64, pid: u32 },
    /// It is done.
    Done { request: u64 },
    /// What runs in the terminal.
    Processes {
        request: u64,
        /// The process group in the foreground, if there is one.
        foreground: Option<u32>,
        /// Every process in the session of the program, also the program itself.
        processes: Vec<Process>,
    },
    /// It is not done.
    Refused {
        /// `None`: the refused frame had no number that could be read.
        request: Option<u64>,
        reason: Reason,
        /// For a person. It never repeats a value from the request.
        why: String,
    },

    /// The output from this place on is for a terminal of this size.
    Size {
        program: ProgramId,
        at: Place,
        size: Size,
    },
    /// The output between these places is lost.
    Cut {
        program: ProgramId,
        from: Place,
        to: Place,
    },
    /// The program ended. Everything that it wrote is before `end`.
    Ended {
        program: ProgramId,
        exit: Exit,
        end: Place,
    },
    /// The program did not get one frame of input, of this many bytes.
    InputDropped {
        program: ProgramId,
        bytes: u64,
        reason: Reason,
    },
    /// A message from a newer worker. Skip it.
    #[serde(other)]
    Unknown,
}

/// One entry in the list of all programs. Each is read by itself, so that one from a newer worker
/// does not hide the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Listed {
    Program(Program),
    /// There is a program, and this version cannot read what the worker says about it.
    Unreadable {
        /// `None`: not even its ID could be read.
        program: Option<ProgramId>,
    },
}

impl<'de> Deserialize<'de> for Listed {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Listed, D::Error> {
        let entry = Value::deserialize(from)?;
        Ok(match Program::deserialize(&entry) {
            Ok(program) => Listed::Program(program),
            Err(_) => Listed::Unreadable {
                program: entry.get("program").and_then(Value::as_u64).map(ProgramId),
            },
        })
    }
}

/// A program that this version can read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub program: ProgramId,
    pub pid: u32,
    /// As in its [`Start`], to show a person what it is when nothing else is known about it.
    pub command: Text,
    pub folder: Text,
    pub kind: Kind,
    pub state: ProgramState,
    /// The end of its output so far.
    pub end: Place,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Terminal {
        size: Size,
        /// The program's questions before this place have their answers.
        answered: Place,
    },
    /// Without a terminal. Its output is what it wrote to stdout and stderr.
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramState {
    Running,
    Ended(Exit),
}

/// How a program ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exit {
    Code(i32),
    /// The number of the signal on this system. Any can end a program, also one that
    /// [`Signal`] does not have.
    Signal(i32),
    /// Nobody could see how: the program ended after an update of its worker failed, when the
    /// worker was no longer its parent.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    /// Its process group.
    pub group: u32,
    /// The short name that the system has for it.
    pub name: Text,
}

/// Why something was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// This version does not know the message, or the kind of frame.
    UnknownMessage,
    /// It knows the message, and a field is missing or wrong.
    Malformed,
    /// The versions do not fit. Only `become` works.
    Version,
    NoSuchProgram,
    /// A program with this ID exists.
    IdInUse,
    /// The program still runs.
    Running,
    /// The program ended.
    Ended,
    /// The program has no terminal.
    NoTerminal,
    /// The output does not go that far.
    NoSuchPlace,
    /// The program's folder cannot be entered.
    Folder,
    /// The command cannot be started.
    Command,
    /// The program does not read its input, and too much waits.
    InputFull,
    /// The new binary failed before anything changed.
    Rehearsal,
    /// The new binary failed to take over, and the old one went on. The worker can no longer see
    /// how its programs end.
    WayBack,
    /// The worker went back from a failed update, and cannot prove that the process ID is still
    /// the one of its program.
    Unproven,
    /// The system said no.
    System,
    /// A reason from a newer worker.
    #[serde(other)]
    Unknown,
}

/// Bytes that a program wrote.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Output<'a> {
    pub program: ProgramId,
    /// The place of the first byte.
    pub at: Place,
    /// When the worker read the first byte, or stopped reading, if the output had to wait.
    pub time: Time,
    pub bytes: &'a [u8],
}

// ---- Both ----

/// A whole terminal after the output before `at`, as terminal output of its own. The server makes
/// it, and the worker keeps it and never reads it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct State<'a> {
    pub program: ProgramId,
    pub at: Place,
    pub size: Size,
    pub bytes: &'a [u8],
}

// Arguments, and what a program reads and writes, can be a password, so `Debug` prints only how
// much it is.

impl fmt::Debug for Start {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Start")
            .field("program", &self.program)
            .field("command", &self.command)
            .field("args", &self.args.len())
            .field("folder", &self.folder)
            .field("env", &self.env)
            .finish()
    }
}

impl fmt::Debug for Input<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Input")
            .field("program", &self.program)
            .field("answers", &self.answers)
            .field("len", &self.bytes.len())
            .finish()
    }
}

impl fmt::Debug for Output<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Output")
            .field("program", &self.program)
            .field("at", &self.at)
            .field("time", &self.time)
            .field("len", &self.bytes.len())
            .finish()
    }
}

impl fmt::Debug for State<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("State")
            .field("program", &self.program)
            .field("at", &self.at)
            .field("size", &self.size)
            .field("len", &self.bytes.len())
            .finish()
    }
}

// ---- Bytes ----

impl Request {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        frame::encode_json(MESSAGE, self)
    }
}

impl Tell {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        frame::encode_json(MESSAGE, self)
    }
}

impl Input<'_> {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        let (program, answers) = (self.program.0.to_be_bytes(), self.answers.0.to_be_bytes());
        frame::encode(INPUT, &[&program, &answers, self.bytes])
    }
}

impl Output<'_> {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        let numbers = [self.program.0, self.at.0, self.time.0].map(u64::to_be_bytes);
        frame::encode(OUTPUT, &[numbers.as_flattened(), self.bytes])
    }
}

impl<'a> FromServer<'a> {
    pub fn decode(frame: Frame<'a>) -> Result<FromServer<'a>, Malformed> {
        let Frame { kind, content } = frame;
        Ok(match kind {
            hello::KIND => FromServer::Hello(frame::decode_json(content)?),
            MESSAGE => FromServer::Request(decode_request(content)?),
            INPUT => {
                let (program, answers, bytes) = decode_placed(content)?;
                FromServer::Input(Input {
                    program,
                    answers,
                    bytes,
                })
            }
            STATE => FromServer::State(State::decode(content)?),
            kind => FromServer::Unknown { kind },
        })
    }
}

impl<'a> FromWorker<'a> {
    pub fn decode(frame: Frame<'a>) -> Result<FromWorker<'a>, Malformed> {
        let Frame { kind, content } = frame;
        Ok(match kind {
            hello::KIND => FromWorker::Hello(frame::decode_json(content)?),
            MESSAGE => FromWorker::Tell(frame::decode_json(content)?),
            OUTPUT => {
                let (program, at, mut rest) = decode_placed(content)?;
                let time = Time(u64::from_be_bytes(take(&mut rest)?));
                FromWorker::Output(Output {
                    program,
                    at,
                    time,
                    bytes: rest,
                })
            }
            STATE => FromWorker::State(State::decode(content)?),
            kind => FromWorker::Unknown { kind },
        })
    }
}

/// A request that makes no sense is refused by its number, so that the server does not wait for
/// its answer.
fn decode_request(content: &[u8]) -> Result<Request, Malformed> {
    #[derive(Deserialize)]
    struct Number {
        request: u64,
    }
    frame::decode_json(content).map_err(|malformed| Malformed {
        request: serde_json::from_slice(content)
            .ok()
            .map(|Number { request }| request),
        ..malformed
    })
}

fn decode_placed(content: &[u8]) -> Result<(ProgramId, Place, &[u8]), Malformed> {
    let mut rest = content;
    let program = ProgramId(u64::from_be_bytes(take(&mut rest)?));
    let place = Place(u64::from_be_bytes(take(&mut rest)?));
    Ok((program, place, rest))
}

impl<'a> State<'a> {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        let Size {
            cols,
            rows,
            cell_width,
            cell_height,
        } = self.size;
        let size = [cols.get(), rows.get(), cell_width, cell_height].map(u16::to_be_bytes);
        let (program, at) = (self.program.0.to_be_bytes(), self.at.0.to_be_bytes());
        frame::encode(STATE, &[&program, &at, size.as_flattened(), self.bytes])
    }

    fn decode(content: &'a [u8]) -> Result<State<'a>, Malformed> {
        let (program, at, mut rest) = decode_placed(content)?;
        let mut number = || take(&mut rest).map(u16::from_be_bytes);
        let (cols, rows, cell_width, cell_height) = (number()?, number()?, number()?, number()?);
        let cells = |n| NonZeroU16::new(n).ok_or_else(|| malformed("a terminal without cells"));
        let size = Size {
            cols: cells(cols)?,
            rows: cells(rows)?,
            cell_width,
            cell_height,
        };
        Ok(State {
            program,
            at,
            size,
            bytes: rest,
        })
    }
}

/// Takes the next `N` bytes from the front of `rest`.
fn take<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], Malformed> {
    let (taken, after) = (rest.split_first_chunk()).ok_or_else(|| malformed("too short"))?;
    *rest = after;
    Ok(*taken)
}

fn malformed(why: &str) -> Malformed {
    Malformed {
        request: None,
        why: why.into(),
    }
}
