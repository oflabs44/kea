//! The envelope of a message: one JSON-RPC 2.0 object (<https://www.jsonrpc.org/specification>).
//!
//! Our own and not a library: the ones for Rust bring a runtime, or HTTP types for the same few
//! lines. `docs/protocol.md` says what Kea takes from the standard, and what it leaves out.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::frame::{self, Malformed, TooLong};

/// The kind of its frame.
pub const KIND: u8 = 2;

const VERSION: &str = "2.0";

/// Why something was refused. The number is the `code` of the error, and never gets another
/// meaning. The standard keeps -32768 to -32000 for itself; Kea's own count up from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The message is not JSON.
    ParseError = -32700,
    /// It is JSON and no request, or a frame that makes no sense.
    InvalidRequest = -32600,
    /// This version does not know the method, or the kind of frame.
    UnknownMessage = -32601,
    /// It knows the method, and a field is missing or wrong.
    InvalidParams = -32602,

    /// The versions do not fit. Only `become` works.
    Version = 1,
    NoSuchProgram = 2,
    /// A program with this ID exists.
    IdInUse = 3,
    /// The program still runs.
    Running = 4,
    /// The program ended.
    Ended = 5,
    /// The program has no terminal.
    NoTerminal = 6,
    /// The output does not go that far.
    NoSuchPlace = 7,
    /// The program's folder cannot be entered.
    Folder = 8,
    /// The command cannot be started.
    Command = 9,
    /// The program does not read its input, and too much waits.
    InputFull = 10,
    /// The new binary failed before anything changed.
    Rehearsal = 11,
    /// The new binary failed to take over, and the old one went on. The worker can no longer see
    /// how its programs end.
    WayBack = 12,
    /// The worker went back from a failed update, and cannot prove that the process ID is still
    /// the one of its program.
    Unproven = 13,
    /// The system said no.
    System = 14,

    // Only on the link to a client. They start at 100, so that the worker link has room.
    /// No command has this name.
    UnknownCommand = 100,
    NoSuchProject = 101,
    NoSuchPane = 102,
    /// Another project has this name, or another pane of the project.
    NameTaken = 103,
    /// The project still has panes.
    NotEmpty = 104,
    /// A pane would be too small, a split too deep, or the server holds too much.
    NoRoom = 105,
    NoSuchTab = 106,
    /// The pane is hidden, and this needs one in a tab.
    Hidden = 107,
    /// The pane is in a tab, and this needs a hidden one.
    NotHidden = 108,
    /// The worker of the project lives, and does not answer.
    NoAnswer = 109,
    /// The project has no worker that can be used, or it did not start, or it went away.
    NoWorker = 110,
    /// The pane belongs to another Kea.
    OtherKea = 111,
    /// The worker has a project, so its panes say what ends.
    InUse = 112,
    NoSuchWorker = 113,
    /// The server was stopped before the command was done.
    Stopped = 114,
    /// The server switched the screen of the terminal off.
    NoScreen = 115,
    /// The pane would show itself.
    OwnPane = 116,
    /// What somebody waited for did not come in the time that they gave.
    TimeLimit = 117,
    /// The editor has text that is not saved, and this would lose it.
    Unsaved = 118,
    /// The pane has no editor.
    NoEditor = 119,
    /// The Neovim of the pane restarts, and shows the pane again after that. Ask for it again.
    Restarting = 120,
    /// The editor restarted, and its setup has an error.
    Setup = 121,
    /// No window of Kea is open, so nobody can see a question.
    NoWindow = 122,
    /// It was answered or taken back, or its pane or the server ended.
    NoSuchQuestion = 123,
    /// No agent runs in the pane that Kea can hand a message to.
    NoLink = 124,
    /// No such plugin, or it does not run, or its command failed.
    Plugin = 125,
    /// Another pane gave the task, and another one does it.
    NotYourTask = 126,
    /// The task is in a state that has no such way.
    TaskState = 127,
    /// The settings of this machine do not allow that to the machine of the caller.
    NotAllowed = 128,
    /// The project is put away, and nothing starts or changes in it until somebody brings it back.
    Archived = 129,

    /// A reason from a newer version. Never sent.
    #[serde(other)]
    Unknown = 0,
}

impl Reason {
    /// Every one that can be sent.
    const ALL: [Reason; 48] = [
        Reason::ParseError,
        Reason::InvalidRequest,
        Reason::UnknownMessage,
        Reason::InvalidParams,
        Reason::Version,
        Reason::NoSuchProgram,
        Reason::IdInUse,
        Reason::Running,
        Reason::Ended,
        Reason::NoTerminal,
        Reason::NoSuchPlace,
        Reason::Folder,
        Reason::Command,
        Reason::InputFull,
        Reason::Rehearsal,
        Reason::WayBack,
        Reason::Unproven,
        Reason::System,
        Reason::UnknownCommand,
        Reason::NoSuchProject,
        Reason::NoSuchPane,
        Reason::NameTaken,
        Reason::NotEmpty,
        Reason::NoRoom,
        Reason::NoSuchTab,
        Reason::Hidden,
        Reason::NotHidden,
        Reason::NoAnswer,
        Reason::NoWorker,
        Reason::OtherKea,
        Reason::InUse,
        Reason::NoSuchWorker,
        Reason::Stopped,
        Reason::NoScreen,
        Reason::OwnPane,
        Reason::TimeLimit,
        Reason::Unsaved,
        Reason::NoEditor,
        Reason::Restarting,
        Reason::Setup,
        Reason::NoWindow,
        Reason::NoSuchQuestion,
        Reason::NoLink,
        Reason::Plugin,
        Reason::NotYourTask,
        Reason::TaskState,
        Reason::NotAllowed,
        Reason::Archived,
    ];

    fn from_code(code: i64) -> Reason {
        (Reason::ALL.into_iter())
            .find(|reason| *reason as i64 == code)
            .unwrap_or(Reason::Unknown)
    }
}

/// What else is known about a [`Reason`]. Optional: a side that does not know it has the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// Of [`Reason::Command`]: this machine does not have the program.
    NotFound,
}

/// What a link takes as the `id` of a request.
pub(crate) trait Id: Clone + Serialize {
    /// What an `id` has to be, for a person.
    const RULE: &str;

    fn read(id: &Value) -> Option<Self>;
}

impl Id for u64 {
    const RULE: &str = "`id` is not a whole number from 0 on";

    fn read(id: &Value) -> Option<u64> {
        id.as_u64()
    }
}

/// The answer to a request that is not done: an `error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused<Id = u64> {
    /// `None`: the refused frame had no number that could be read.
    pub id: Option<Id>,
    pub reason: Reason,
    pub cause: Option<Cause>,
    /// For a person. It never repeats a value from the request.
    pub why: String,
}

impl<Id> From<Malformed<Id>> for Refused<Id> {
    fn from(Malformed { id, reason, why }: Malformed<Id>) -> Refused<Id> {
        Refused {
            id,
            reason,
            cause: None,
            why,
        }
    }
}

#[expect(
    private_bounds,
    reason = "only the links of this crate have a kind of ID"
)]
impl<I: Id> Refused<I> {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        #[derive(Serialize)]
        struct Response<'a, I> {
            jsonrpc: &'static str,
            id: Option<&'a I>,
            error: Error<'a>,
        }
        #[derive(Serialize)]
        struct Error<'a> {
            code: i32,
            message: &'a str,
            data: Data,
        }
        #[derive(Serialize)]
        struct Data {
            reason: Reason,
            #[serde(skip_serializing_if = "Option::is_none")]
            cause: Option<Cause>,
        }
        let error = Error {
            code: self.reason as i32,
            message: &self.why,
            data: Data {
                reason: self.reason,
                cause: self.cause,
            },
        };
        let (jsonrpc, id) = (VERSION, self.id.as_ref());
        frame::encode_json(KIND, &Response { jsonrpc, id, error })
    }
}

/// A request, or without an `id` a notification. `call` gives `method` and `params`.
pub(crate) fn encode_call(id: Option<impl Id>, call: &impl Serialize) -> Result<Vec<u8>, TooLong> {
    #[derive(Serialize)]
    struct Request<'a, I, T> {
        jsonrpc: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<I>,
        #[serde(flatten)]
        call: &'a T,
    }
    let jsonrpc = VERSION;
    frame::encode_json(KIND, &Request { jsonrpc, id, call })
}

/// The answer to a request that is done.
pub(crate) fn encode_result(id: impl Id, result: &impl Serialize) -> Result<Vec<u8>, TooLong> {
    #[derive(Serialize)]
    struct Response<'a, I, T> {
        jsonrpc: &'static str,
        id: I,
        result: &'a T,
    }
    let jsonrpc = VERSION;
    frame::encode_json(
        KIND,
        &Response {
            jsonrpc,
            id,
            result,
        },
    )
}

/// A message whose envelope is right. Nobody looked at its method or result yet.
pub(crate) enum Message<I> {
    Request {
        id: I,
        call: Call,
    },
    /// It never gets an answer, also not an error.
    Notification(Call),
    Result {
        id: I,
        result: Value,
    },
    Refused(Refused<I>),
}

pub(crate) fn decode<I: Id>(content: &[u8]) -> Result<Message<I>, Malformed<I>> {
    let message = frame::decode_json(content).map_err(|malformed| malformed.with_id(None))?;
    let Value::Object(mut message) = message else {
        // An array is a batch, which Kea does not have.
        return Err(Malformed::new("a message is one JSON object").with_id(None));
    };
    let id = message.remove("id");
    let number = id.as_ref().and_then(I::read);
    let invalid = |why: &str| Malformed::new(why).with_id(number.clone());
    if message.get("jsonrpc").is_none_or(|v| v != VERSION) {
        return Err(invalid("`jsonrpc` is not \"2.0\""));
    }
    if let Some(method) = message.remove("method") {
        let Value::String(method) = method else {
            return Err(invalid("`method` is not a string"));
        };
        let params = message.remove("params");
        let call = Call { method, params };
        return match (id, number.clone()) {
            (None, _) => Ok(Message::Notification(call)),
            (_, Some(id)) => Ok(Message::Request { id, call }),
            _ => Err(invalid(I::RULE)),
        };
    }
    match (message.remove("result"), message.remove("error")) {
        (Some(result), None) => match number.clone() {
            Some(id) => Ok(Message::Result { id, result }),
            None => Err(invalid("a result without the number of its request")),
        },
        (None, Some(error)) => {
            #[derive(Deserialize)]
            struct Error {
                code: i64,
                message: String,
            }
            if number.is_none() && id != Some(Value::Null) {
                return Err(invalid("an error without the number of its request"));
            }
            // Also one from a newer version, which is no fault.
            let cause = error.get("data").and_then(|data| data.get("cause"));
            let cause = cause.and_then(|cause| Cause::deserialize(cause).ok());
            let Ok(Error { code, message }) = Error::deserialize(error) else {
                return Err(invalid("an error without a code or a message"));
            };
            Ok(Message::Refused(Refused {
                id: number,
                reason: Reason::from_code(code),
                cause,
                why: message,
            }))
        }
        (Some(_), Some(_)) => Err(invalid("a response with a result and an error")),
        (None, None) => Err(invalid("neither a request nor a response")),
    }
}

/// A method that nobody looked up yet.
pub(crate) struct Call {
    method: String,
    params: Option<Value>,
}

impl Call {
    /// `T` has a variant for each method, all with `params`, and a last one for any other method.
    pub(crate) fn read<T: DeserializeOwned, I: Id>(self, id: Option<I>) -> Result<T, Malformed<I>> {
        let Call { method, params } = self;
        // Only a method that is not known can be read without `params`. Serde does not take one
        // that has them, and its error does not say which of the two is wrong.
        if let Ok(unknown) = read_value(json!({ "method": method })) {
            return Ok(unknown);
        }
        // The standard lets a request without fields leave them out.
        let params = params.unwrap_or_else(|| json!({}));
        read_value(json!({ "method": method, "params": params }))
            .map_err(|malformed| malformed.with_id(id))
    }
}

pub(crate) fn read_value<T: DeserializeOwned>(value: Value) -> Result<T, Malformed> {
    // Not the error's own text: it repeats the value that it did not expect.
    T::deserialize(value).map_err(|_| Malformed {
        reason: Reason::InvalidParams,
        ..Malformed::new("a field is missing or has a wrong value")
    })
}
