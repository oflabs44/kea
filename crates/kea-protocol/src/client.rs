//! What a client and a server say to each other, version 1.
//!
//! [`FromClient`] and [`FromServer`] are all frames of each direction. `docs/protocol.md` says what
//! each one means and why it is so.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::frame::{self, Frame, Malformed, TooLong};
use crate::hello::{self, MachineId, Versions};
use crate::rpc::{self, Message, Refused};
use crate::state::{Position, Project, ProjectId, Worker};

/// The versions of this build, for the link between a client and a server. Other links count
/// their own.
pub const VERSIONS: Versions = Versions::new(1, 1);

/// The longest text that can be the ID of a request, in bytes.
const MAX_ID: usize = 128;

/// The ID of a request, chosen by the client. The answer repeats it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(u64),
    Text(String),
}

impl rpc::Id for RequestId {
    const RULE: &str = "`id` is not a whole number from 0 on or a string of at most 128 bytes";

    fn read(id: &Value) -> Option<RequestId> {
        match id {
            Value::String(id) if id.len() <= MAX_ID => Some(RequestId::Text(id.clone())),
            _ => id.as_u64().map(RequestId::Number),
        }
    }
}

// ---- From the client ----

/// A frame from the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromClient {
    Hello(Hello),
    Request {
        id: RequestId,
        ask: Ask,
    },
    /// A message without an ID. This version knows none: skip it, and never answer.
    Notification,
    /// A kind that this version does not know.
    Unknown {
        kind: u8,
    },
}

/// The first frame of a client. The server answers with a [`hello::Hello`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub versions: Versions,
    #[serde(flatten)]
    pub role: Role,
    /// The version of the program, only to show it.
    pub build: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Role {
    App,
    CommandLine,
    /// The server of another machine.
    Server {
        machine: MachineId,
    },
    /// A role from a newer client. It gets a hello like any other, or it could not find out who
    /// is too old.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Ask {
    /// Answer: [`Commands`].
    #[serde(rename = "commands.list")]
    ListCommands {},
    /// Answer: [`Command`].
    #[serde(rename = "commands.describe")]
    DescribeCommand { command: String },
    /// Answer: [`Called`].
    #[serde(rename = "commands.call")]
    CallCommand {
        command: String,
        #[serde(default)]
        args: Map<String, Value>,
    },
    /// Answer: [`crate::state::State`].
    #[serde(rename = "state.get")]
    GetState {},
    /// Sends an [`Event::Changed`] now, and then after each change. Answer:
    /// [`crate::worker::Done`].
    #[serde(rename = "events.subscribe")]
    Subscribe {
        /// What the client saw last. Without it, it gets everything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Position>,
    },
    /// A method from a newer client.
    #[serde(other)]
    Unknown,
}

// ---- From the server ----

/// A frame from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromServer {
    Hello(hello::Hello),
    /// A request is done. Only the request says what is in it.
    Answer {
        id: RequestId,
        result: Value,
    },
    Refused(Refused<RequestId>),
    Event(Event),
    /// A kind that this version does not know. Skip it.
    Unknown {
        kind: u8,
    },
}

/// What the server says by itself, to a client that subscribed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Event {
    #[serde(rename = "events.changed")]
    Changed(Changed),
    /// From a newer server. Skip it.
    #[serde(other)]
    Unknown,
}

/// What the state is now, for a client that has an older one. It says what is, not each step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    #[serde(flatten)]
    pub position: Position,
    /// Every project that exists, in order. Forget the others.
    pub projects: Vec<ProjectId>,
    /// The projects that are new or different, whole.
    pub changed: Vec<Project>,
    /// Every worker, always all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<Worker>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commands {
    pub commands: Vec<Command>,
}

/// A command did what it says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Called {
    /// The state after it.
    pub revision: u64,
    /// Whether that state is on disk. When not, the server tries again by itself.
    pub saved: bool,
    /// The fields that its description names.
    pub result: Map<String, Value>,
    /// What a person should know, and what changes nothing of the result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
}

// ---- Commands ----

/// The description of a command. The command line is made from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// `group.verb`, such as `pane.split`.
    pub name: String,
    /// A second name for a person who types, such as `split`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
    pub about: String,
    pub args: Vec<Field>,
    pub result: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub about: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub optional: bool,
}

/// What a value can be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    /// An absolute path on the machine of the server.
    Path,
    /// The ID of a project, or in an argument also its name.
    Project,
    /// The ID of a tab.
    Tab,
    /// The ID of a pane, or in an argument also what a program has in `KEA_PANE`.
    Pane,
    /// A number above 0 and up to 100, in steps of 0.01.
    Percent,
    /// A whole number from 0 on.
    Number,
    /// True or false. A person types only its name, for true.
    Flag,
    /// One of these texts.
    Choice(Vec<String>),
    /// A project of the state, with its tabs and panes.
    WholeProject,
    /// A worker of the state.
    WholeWorker,
    /// A command and its arguments: a list of texts that need not be UTF-8.
    Program,
    /// The environment of a program: pairs of name and value. A command line gives its own.
    Environment,
    /// A process that the system has: `pid`, `group`, `name`.
    Process,
    /// Rows of a terminal: a list of texts. For a person, they are the whole result.
    Rows,
    List(Box<Kind>),
    /// A type from a newer server, as it came. Only what has this type cannot be used.
    #[serde(untagged)]
    Unknown(Value),
}

// ---- Bytes ----

impl Hello {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        frame::encode_json(hello::KIND, self)
    }
}

impl Ask {
    pub fn encode(&self, id: &RequestId) -> Result<Vec<u8>, TooLong> {
        rpc::encode_call(Some(id.clone()), self)
    }
}

impl Event {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        rpc::encode_call(None::<RequestId>, self)
    }
}

/// The answer to a request that is done.
pub fn encode_answer(id: &RequestId, result: &impl Serialize) -> Result<Vec<u8>, TooLong> {
    rpc::encode_result(id.clone(), result)
}

/// Reads the result of an answer, when it is known what was asked.
pub fn read_result<T: DeserializeOwned>(result: Value) -> Result<T, Malformed> {
    rpc::read_value(result)
}

fn read_hello<T: DeserializeOwned>(content: &[u8]) -> Result<T, Malformed<RequestId>> {
    frame::decode_json(content).map_err(|malformed| malformed.with_id(None))
}

impl FromClient {
    pub fn decode(frame: Frame) -> Result<FromClient, Malformed<RequestId>> {
        let Frame { kind, content } = frame;
        Ok(match kind {
            hello::KIND => FromClient::Hello(read_hello(content)?),
            rpc::KIND => match rpc::decode(content)? {
                Message::Request { id, call } => FromClient::Request {
                    ask: call.read(Some(id.clone()))?,
                    id,
                },
                Message::Notification(_) => FromClient::Notification,
                // Without its ID, which is not one of a request of the client.
                Message::Result { .. } | Message::Refused(_) => {
                    let malformed = Malformed::new("a server asks nothing, so it gets no answer");
                    return Err(malformed.with_id(None));
                }
            },
            kind => FromClient::Unknown { kind },
        })
    }
}

impl FromServer {
    pub fn decode(frame: Frame) -> Result<FromServer, Malformed<RequestId>> {
        let Frame { kind, content } = frame;
        Ok(match kind {
            hello::KIND => FromServer::Hello(read_hello(content)?),
            rpc::KIND => match rpc::decode(content)? {
                Message::Notification(call) => FromServer::Event(call.read(None::<RequestId>)?),
                Message::Result { id, result } => FromServer::Answer { id, result },
                Message::Refused(refused) => FromServer::Refused(refused),
                // Without its ID, which is not one of a request of the client.
                Message::Request { .. } => {
                    let malformed = Malformed::new("a server has no requests");
                    return Err(malformed.with_id(None));
                }
            },
            kind => FromServer::Unknown { kind },
        })
    }
}
