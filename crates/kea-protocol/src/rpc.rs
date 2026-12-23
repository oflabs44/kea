//! The envelope of a message: one JSON-RPC 2.0 object (<https://www.jsonrpc.org/specification>).
//!
//! Our own and not a library: the ones for Rust bring a runtime, or HTTP types for the same few
//! lines. `docs/protocol.md` says what Kea takes from the standard, and what it leaves out.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::frame::{self, Malformed, TooLong};

/// The kind of its frame.
pub(crate) const KIND: u8 = 2;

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

    /// A reason from a newer version. Never sent.
    #[serde(other)]
    Unknown = 0,
}

impl Reason {
    /// Every one that can be sent.
    const ALL: [Reason; 18] = [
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
    ];

    fn from_code(code: i64) -> Reason {
        (Reason::ALL.into_iter())
            .find(|reason| *reason as i64 == code)
            .unwrap_or(Reason::Unknown)
    }
}

/// The answer to a request that is not done: an `error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// `None`: the refused frame had no number that could be read.
    pub id: Option<u64>,
    pub reason: Reason,
    /// For a person. It never repeats a value from the request.
    pub why: String,
}

impl From<Malformed> for Refused {
    fn from(Malformed { id, reason, why }: Malformed) -> Refused {
        Refused { id, reason, why }
    }
}

impl Refused {
    pub fn encode(&self) -> Result<Vec<u8>, TooLong> {
        #[derive(Serialize)]
        struct Response<'a> {
            jsonrpc: &'static str,
            id: Option<u64>,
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
        }
        let error = Error {
            code: self.reason as i32,
            message: &self.why,
            data: Data {
                reason: self.reason,
            },
        };
        let (jsonrpc, id) = (VERSION, self.id);
        frame::encode_json(KIND, &Response { jsonrpc, id, error })
    }
}

/// A request, or without an `id` a notification. `call` gives `method` and `params`.
pub(crate) fn encode_call(id: Option<u64>, call: &impl Serialize) -> Result<Vec<u8>, TooLong> {
    #[derive(Serialize)]
    struct Request<'a, T> {
        jsonrpc: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        #[serde(flatten)]
        call: &'a T,
    }
    let jsonrpc = VERSION;
    frame::encode_json(KIND, &Request { jsonrpc, id, call })
}

/// The answer to a request that is done.
pub(crate) fn encode_result(id: u64, result: &impl Serialize) -> Result<Vec<u8>, TooLong> {
    #[derive(Serialize)]
    struct Response<'a, T> {
        jsonrpc: &'static str,
        id: u64,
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
pub(crate) enum Message {
    Request {
        id: u64,
        call: Call,
    },
    /// It never gets an answer, also not an error.
    Notification(Call),
    Result {
        id: u64,
        result: Value,
    },
    Refused(Refused),
}

pub(crate) fn decode(content: &[u8]) -> Result<Message, Malformed> {
    let Value::Object(mut message) = frame::decode_json(content)? else {
        // An array is a batch, which Kea does not have.
        return Err(Malformed::new("a message is one JSON object"));
    };
    let id = message.remove("id");
    let number = id.as_ref().and_then(Value::as_u64);
    let invalid = |why: &str| Malformed {
        id: number,
        ..Malformed::new(why)
    };
    if message.get("jsonrpc").is_none_or(|v| v != VERSION) {
        return Err(invalid("`jsonrpc` is not \"2.0\""));
    }
    if let Some(method) = message.remove("method") {
        let Value::String(method) = method else {
            return Err(invalid("`method` is not a string"));
        };
        let params = message.remove("params");
        let call = Call { method, params };
        return match (id, number) {
            (None, _) => Ok(Message::Notification(call)),
            (_, Some(id)) => Ok(Message::Request { id, call }),
            _ => Err(invalid("`id` is not a whole number from 0 on")),
        };
    }
    match (message.remove("result"), message.remove("error")) {
        (Some(result), None) => match number {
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
            let Ok(Error { code, message }) = Error::deserialize(error) else {
                return Err(invalid("an error without a code or a message"));
            };
            Ok(Message::Refused(Refused {
                id: number,
                reason: Reason::from_code(code),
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
    pub(crate) fn read<T: DeserializeOwned>(self, id: Option<u64>) -> Result<T, Malformed> {
        let Call { method, params } = self;
        // Only a method that is not known can be read without `params`. Serde does not take one
        // that has them, and its error does not say which of the two is wrong.
        if let Ok(unknown) = read_value(json!({ "method": method })) {
            return Ok(unknown);
        }
        read_value(json!({ "method": method, "params": params }))
            .map_err(|malformed| Malformed { id, ..malformed })
    }
}

pub(crate) fn read_value<T: DeserializeOwned>(value: Value) -> Result<T, Malformed> {
    // Not the error's own text: it repeats the value that it did not expect.
    T::deserialize(value).map_err(|_| Malformed {
        reason: Reason::InvalidParams,
        ..Malformed::new("a field is missing or has a wrong value")
    })
}
