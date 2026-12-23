//! What a server and a worker say to each other, version 1.
//!
//! [`FromServer`] and [`FromWorker`] are all frames of each direction. `docs/protocol.md` says what
//! each one means and why it is so.

use std::fmt;
use std::num::{NonZeroU16, NonZeroU64};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::frame::{self, Frame, Malformed, TooLong};
use crate::hello::{self, Hello, Versions};
use crate::rpc::{self, Message, Reason, Refused};
use crate::text::{Environment, Text};

/// The versions of this build, for the link between a server and a worker. Other links count
/// their own.
pub const VERSIONS: Versions = Versions::new(1, 1);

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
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

/// What a server says without an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Told {
    /// The server is done with everything of a program before this place. It opens the window of
    /// [`Ask::Watch`] again.
    Taken { program: ProgramId, at: Place },
    /// From a newer server, or it makes no sense. Skip it.
    #[serde(other)]
    Unknown,
}

/// A frame from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromServer<'a> {
    Hello(Hello),
    Request(Request),
    /// A message without a number. It never gets an answer.
    Told(Told),
    Input(Input<'a>),
    /// Keep this picture, and drop the output before it.
    State(State<'a>),
    /// A kind that this version does not know. Refuse it with [`Reason::UnknownMessage`].
    Unknown {
        kind: u8,
    },
}

/// A message with exactly one answer, which repeats the number: an [`Answer`], or [`Refused`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Chosen by the server. No two requests without an answer have the same.
    pub id: u64,
    pub ask: Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Ask {
    /// Starts a program in a new terminal of this size. Answer: [`Started`].
    Start {
        #[serde(flatten)]
        start: Start,
        size: Size,
    },
    /// Starts a program without a terminal, such as Neovim. Its own message, because an old
    /// worker would skip a field and start it the wrong way. Answer: [`Started`].
    StartPlain {
        #[serde(flatten)]
        start: Start,
    },
    /// Sends the output from this place on, and then all that comes. Answer: [`Done`].
    Watch {
        program: ProgramId,
        from: Place,
        /// So many bytes at most are on their way, counted from the last [`Told::Taken`]. An older
        /// worker skips it, and sends all that the connection takes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<NonZeroU64>,
    },
    /// Answer: [`Done`].
    Resize { program: ProgramId, size: Size },
    /// Answer: [`Done`].
    Signal {
        program: ProgramId,
        to: Target,
        signal: Signal,
    },
    /// Asks which processes a program has. Answer: [`Processes`].
    Inspect { program: ProgramId },
    /// Forgets a program that ended, with its output. Answer: [`Done`].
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
    /// A request is done.
    Answer(Answer<Unread>),
    /// A request is not done.
    Refused(Refused),
    Tell(Tell),
    Output(Output<'a>),
    /// The picture that a server gave before: it stands for all output before its place.
    State(State<'a>),
    /// A kind that this version does not know. Skip it.
    Unknown {
        kind: u8,
    },
}

/// What the worker did: [`Started`], [`Done`], or [`Processes`]. Only the request says which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer<T> {
    /// The number of the request.
    pub id: u64,
    pub result: T,
}

/// A result, before the server looked up what it asked.
#[derive(Clone, PartialEq, Eq)]
pub struct Unread(Value);

impl Answer<Unread> {
    pub fn read<T: DeserializeOwned>(self) -> Result<Answer<T>, Malformed> {
        let id = self.id;
        match rpc::read_value(self.result.0) {
            Ok(result) => Ok(Answer { id, result }),
            Err(malformed) => Err(Malformed {
                id: Some(id),
                ..malformed
            }),
        }
    }
}

/// The program runs, as this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub pid: u32,
}

/// Nothing to say but that it is done. An empty object, so that it can get fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {}

/// What a program has running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Processes {
    /// The process group in the foreground of the terminal. `None`: it has none, or the program
    /// has no terminal.
    pub foreground: Option<u32>,
    /// Whether the terminal collects a line before anybody can read it (`ICANON`). A shell that
    /// edits its line turns that off at its prompt, and on again for what it runs. `None`: the
    /// program ended or has no terminal, or the worker is from before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_mode: Option<bool>,
    /// Every process in the session of the program, also the program itself.
    pub processes: Vec<Process>,
}

/// What the worker says by itself. Nothing answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Tell {
    /// All programs. It comes once, right after the worker's hello.
    Programs {
        /// The server's name for the project, which it gave when it started the worker.
        project: String,
        programs: Vec<Listed>,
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

impl fmt::Debug for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a result")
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
        rpc::encode_call(Some(self.id), &self.ask)
    }
}

impl<T: Serialize> Answer<T> {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        rpc::encode_result(self.id, &self.result)
    }
}

impl Tell {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        rpc::encode_call(None::<u64>, self)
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

impl Told {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        rpc::encode_call(None::<u64>, self)
    }
}

impl<'a> FromServer<'a> {
    pub fn decode(frame: Frame<'a>) -> Result<FromServer<'a>, Malformed> {
        let Frame { kind, content } = frame;
        Ok(match kind {
            hello::KIND => FromServer::Hello(frame::decode_json(content)?),
            rpc::KIND => match rpc::decode(content)? {
                Message::Request { id, call } => FromServer::Request(Request {
                    id,
                    ask: call.read(Some(id))?,
                }),
                Message::Notification(call) => {
                    FromServer::Told(call.read(None::<u64>).unwrap_or(Told::Unknown))
                }
                // Without its number, which is not one of a request of the server.
                Message::Result { .. } | Message::Refused(_) => {
                    return Err(Malformed::new(
                        "a worker asks nothing, so it gets no answer",
                    ));
                }
            },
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
            rpc::KIND => match rpc::decode(content)? {
                Message::Notification(call) => FromWorker::Tell(call.read(None::<u64>)?),
                Message::Result { id, result } => FromWorker::Answer(Answer {
                    id,
                    result: Unread(result),
                }),
                Message::Refused(refused) => FromWorker::Refused(refused),
                // Without its number, which is not one of a request of the server.
                Message::Request { .. } => {
                    return Err(Malformed::new("a worker has no requests"));
                }
            },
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

fn decode_placed(content: &[u8]) -> Result<(ProgramId, Place, &[u8]), Malformed> {
    let mut rest = content;
    let program = ProgramId(u64::from_be_bytes(take(&mut rest)?));
    let place = Place(u64::from_be_bytes(take(&mut rest)?));
    Ok((program, place, rest))
}

impl<'a> State<'a> {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        Ok([&self.encode_start()?, self.bytes].concat())
    }

    /// The frame up to `bytes`, which come right after it. They can be many, so this copies none.
    pub fn encode_start(&self) -> Result<Vec<u8>, TooLong> {
        let Size {
            cols,
            rows,
            cell_width,
            cell_height,
        } = self.size;
        let size = [cols.get(), rows.get(), cell_width, cell_height].map(u16::to_be_bytes);
        let (program, at) = (self.program.0.to_be_bytes(), self.at.0.to_be_bytes());
        let parts = [&program, &at, size.as_flattened()];
        frame::encode_start(STATE, &parts, self.bytes.len())
    }

    fn decode(content: &'a [u8]) -> Result<State<'a>, Malformed> {
        let (program, at, mut rest) = decode_placed(content)?;
        let mut number = || take(&mut rest).map(u16::from_be_bytes);
        let (cols, rows, cell_width, cell_height) = (number()?, number()?, number()?, number()?);
        let cells =
            |n| NonZeroU16::new(n).ok_or_else(|| Malformed::new("a terminal without cells"));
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
    let (taken, after) = (rest.split_first_chunk()).ok_or_else(|| Malformed::new("too short"))?;
    *rest = after;
    Ok(*taken)
}
