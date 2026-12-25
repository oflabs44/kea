//! The messages of Neovim's API: MessagePack-RPC, see `:help msgpack-rpc`.

use std::io;

use rmpv::Value;

/// The longest message, in bytes. Neovim cuts what it draws into much smaller ones. A long one is read
/// from its start again with each piece of it, so a limit is also one for that work.
const MOST: usize = 4 << 20;

/// What Neovim sends.
#[derive(Debug, PartialEq)]
pub enum Message {
    Answer {
        id: u32,
        result: Result<Value, String>,
    },
    Notice {
        name: String,
        args: Vec<Value>,
    },
    /// It waits until [`answer`] comes. Only `editor.lua` asks, for the clipboard.
    Request {
        id: u32,
        name: String,
        args: Vec<Value>,
    },
    Other,
}

/// The answer to a request of Neovim.
pub fn answer(id: u32, result: Value) -> Vec<u8> {
    encode(vec![1.into(), id.into(), Value::Nil, result])
}

pub fn request(id: u32, method: &str, params: Vec<Value>) -> Vec<u8> {
    encode(vec![
        0.into(),
        id.into(),
        method.into(),
        Value::Array(params),
    ])
}

/// A request without an answer.
pub fn notice(method: &str, params: Vec<Value>) -> Vec<u8> {
    encode(vec![2.into(), method.into(), Value::Array(params)])
}

fn encode(message: Vec<Value>) -> Vec<u8> {
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, &Value::Array(message))
        .expect("a list in memory takes all bytes");
    bytes
}

/// Cuts what comes from the socket into messages.
#[derive(Default)]
pub struct Reader {
    bytes: Vec<u8>,
}

impl Reader {
    pub fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// Every message that is there whole. An error is for good: nobody knows where the next one
    /// begins.
    pub fn read(&mut self) -> io::Result<Vec<Message>> {
        let mut messages = Vec::new();
        let mut rest = self.bytes.as_slice();
        while !rest.is_empty() {
            let mut ahead = rest;
            match rmpv::decode::read_value(&mut ahead) {
                Ok(value) => messages.push(message(value)),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(io::Error::other(e)),
            }
            rest = ahead;
        }
        if rest.len() > MOST {
            return Err(io::Error::other("a message is too long"));
        }
        let read = self.bytes.len() - rest.len();
        self.bytes.drain(..read);
        Ok(messages)
    }
}

fn message(value: Value) -> Message {
    let Value::Array(parts) = value else {
        return Message::Other;
    };
    let mut parts = parts.into_iter();
    let mut next = || parts.next().unwrap_or(Value::Nil);
    match next().as_u64() {
        Some(0) => {
            let id = next().as_u64().and_then(|id| u32::try_from(id).ok());
            match (id, next(), next()) {
                (Some(id), Value::String(name), Value::Array(args)) => Message::Request {
                    id,
                    name: name.into_str().unwrap_or_default(),
                    args,
                },
                _ => Message::Other,
            }
        }
        Some(1) => {
            let id = next().as_u64().and_then(|id| u32::try_from(id).ok());
            let (error, result) = (next(), next());
            let result = match error {
                Value::Nil => Ok(result),
                error => Err(reason(&error)),
            };
            id.map_or(Message::Other, |id| Message::Answer { id, result })
        }
        Some(2) => match (next(), next()) {
            (Value::String(name), Value::Array(args)) => Message::Notice {
                name: name.into_str().unwrap_or_default(),
                args,
            },
            _ => Message::Other,
        },
        _ => Message::Other,
    }
}

/// An error is `[type, text]`.
fn reason(error: &Value) -> String {
    let text = error.as_array().and_then(|parts| parts.get(1)?.as_str());
    text.map_or_else(|| error.to_string(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_can_come_in_any_pieces() {
        let mut bytes = notice("redraw", vec![Value::from("ä".repeat(300))]);
        bytes.extend(encode(vec![
            1.into(),
            7.into(),
            Value::Array(vec![0.into(), "no".into()]),
            Value::Nil,
        ]));
        let mut reader = Reader::default();
        let mut read = Vec::new();
        for byte in bytes {
            reader.push(&[byte]);
            read.extend(reader.read().unwrap());
        }
        let result = Err("no".to_owned());
        assert!(matches!(&read[0], Message::Notice { name, .. } if name == "redraw"));
        assert_eq!(read[1..], [Message::Answer { id: 7, result }]);
    }

    #[test]
    fn a_message_without_an_end_is_an_error() {
        let bytes = notice("big", vec![Value::from("x".repeat(2 * MOST))]);
        let mut reader = Reader::default();
        let mut pieces = bytes.chunks(MOST / 4);
        assert!(pieces.any(|piece| {
            reader.push(piece);
            reader.read().is_err()
        }));
        assert!(pieces.len() > 0, "before all of it came");
    }
}
