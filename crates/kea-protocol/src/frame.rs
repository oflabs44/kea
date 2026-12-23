//! Frames: a length (4 bytes, big-endian, of what follows), a kind (1 byte), and the content.
//! Adapted from Kea v1 (`crates/serve/src/protocol.rs`, see `NOTICE.md`).
//!
//! Two sorts of errors, because they need different answers:
//!
//! - [`FrameError`]: nobody knows where the next frame starts. The connection must end.
//! - [`Malformed`]: one frame makes no sense. The connection goes on with the next.

use std::fmt;
use std::io::{self, Read};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::rpc::Reason;

/// The largest length of a frame: its kind and its content. A saved terminal or an environment
/// with room to spare; a larger number is more likely garbage than a message.
pub const MAX_FRAME: usize = 16 << 20;

/// The largest content of a hello or a message. The most that usual systems take for the arguments
/// and environment of a program together is 2 MiB (Linux; macOS 1 MiB), and JSON needs more bytes
/// for some. Not more, because JSON can take many times its size in memory.
pub const MAX_JSON: usize = 4 << 20;

/// The bytes of the length in front of a frame.
const HEAD: usize = 4;

/// One frame, whose kind nobody looked at yet.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    pub kind: u8,
    pub content: &'a [u8],
}

/// The content can be typed text or an environment, so it is never printed.
impl fmt::Debug for Frame<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Frame {} of {} bytes", self.kind, self.content.len())
    }
}

/// The stream of frames is broken. The connection must end.
#[derive(Debug)]
pub enum FrameError {
    /// A length of zero: not even a kind.
    Empty,
    /// A length above [`MAX_FRAME`].
    TooLong(usize),
    /// The other side closed the connection inside a frame.
    Cut,
    Io(io::Error),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Empty => write!(f, "a frame without a kind"),
            FrameError::TooLong(len) => write!(f, "a frame of {len} bytes is too long"),
            FrameError::Cut => write!(f, "the connection ended inside a frame"),
            FrameError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// The content is above the limit. Nothing was written.
#[derive(Debug, PartialEq, Eq)]
pub struct TooLong {
    pub len: usize,
}

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a frame of {} bytes is too long to send", self.len)
    }
}

impl std::error::Error for TooLong {}

/// A frame of a known kind with content that does not fit it. It says where, and never what: the
/// content can be an environment.
#[derive(Debug, PartialEq, Eq)]
pub struct Malformed<Id = u64> {
    /// The number of the request, or of the answer, when that much could be read.
    pub id: Option<Id>,
    pub reason: Reason,
    pub why: String,
}

impl Malformed {
    /// Without a number, as [`Reason::InvalidRequest`].
    pub(crate) fn new(why: impl Into<String>) -> Malformed {
        Malformed {
            id: None,
            reason: Reason::InvalidRequest,
            why: why.into(),
        }
    }

    pub(crate) fn with_id<Id>(self, id: Option<Id>) -> Malformed<Id> {
        let Malformed { reason, why, .. } = self;
        Malformed { id, reason, why }
    }
}

impl<Id> fmt::Display for Malformed<Id> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.why)
    }
}

impl<Id: fmt::Debug> std::error::Error for Malformed<Id> {}

/// The bytes of one frame, whose content is `parts` in a row. Write them in one go, so that the
/// reader wakes up once.
pub(crate) fn encode(kind: u8, parts: &[&[u8]]) -> Result<Vec<u8>, TooLong> {
    encode_start(kind, parts, 0)
}

/// The same without the end of the content, which has `more` bytes.
pub(crate) fn encode_start(kind: u8, parts: &[&[u8]], more: usize) -> Result<Vec<u8>, TooLong> {
    let here = 1 + parts.iter().map(|part| part.len()).sum::<usize>();
    let len = here + more;
    if len > MAX_FRAME {
        return Err(TooLong { len });
    }
    let mut frame = Vec::with_capacity(HEAD + here);
    frame.extend((len as u32).to_be_bytes());
    frame.push(kind);
    parts.iter().for_each(|part| frame.extend(*part));
    Ok(frame)
}

pub(crate) fn encode_json(kind: u8, message: &impl Serialize) -> Result<Vec<u8>, TooLong> {
    let json = serde_json::to_vec(message).expect("messages have only string keys");
    if json.len() > MAX_JSON {
        return Err(TooLong {
            len: 1 + json.len(),
        });
    }
    encode(kind, &[&json])
}

pub(crate) fn decode_json<T: DeserializeOwned>(content: &[u8]) -> Result<T, Malformed> {
    if content.len() > MAX_JSON {
        let len = content.len();
        return Err(Malformed::new(format!("{len} bytes of JSON are too many")));
    }
    // Not the error's own text: it repeats the value that it did not expect.
    serde_json::from_slice(content).map_err(|e| match e.classify() {
        serde_json::error::Category::Data => {
            Malformed::new("a field is missing or has a wrong value")
        }
        _ => Malformed {
            reason: Reason::ParseError,
            ..Malformed::new(format!("not JSON from byte {} on", e.column()))
        },
    })
}

/// The length in `head`, checked before anything trusts it.
fn length(head: [u8; HEAD]) -> Result<usize, FrameError> {
    match u32::from_be_bytes(head) as usize {
        0 => Err(FrameError::Empty),
        len if len > MAX_FRAME => Err(FrameError::TooLong(len)),
        len => Ok(len),
    }
}

/// The first frame in `bytes`, and how many bytes it takes. `None`: it is not whole yet.
pub fn split(bytes: &[u8]) -> Result<Option<(Frame<'_>, usize)>, FrameError> {
    let Some((head, rest)) = bytes.split_first_chunk() else {
        return Ok(None);
    };
    let len = length(*head)?;
    Ok(rest.get(..len).map(|body| {
        let (kind, content) = (body[0], &body[1..]);
        (Frame { kind, content }, HEAD + len)
    }))
}

/// Reads one frame into `buffer`, which it empties first. `None`: the other side closed the
/// connection between two frames.
pub fn read<'a>(
    from: &mut impl Read,
    buffer: &'a mut Vec<u8>,
) -> Result<Option<Frame<'a>>, FrameError> {
    buffer.clear();
    // `take` and not a buffer of the whole length: memory grows only with bytes that came.
    let mut fill = |buffer: &mut Vec<u8>, len: usize| {
        (from.by_ref().take(len as u64).read_to_end(buffer)).map_err(FrameError::Io)
    };
    fill(buffer, HEAD)?;
    if buffer.is_empty() {
        return Ok(None);
    }
    let head = *buffer.first_chunk().ok_or(FrameError::Cut)?;
    let len = length(head)?;
    buffer.clear();
    if fill(buffer, len)? < len {
        return Err(FrameError::Cut);
    }
    let (kind, content) = (buffer[0], &buffer[1..]);
    Ok(Some(Frame { kind, content }))
}
