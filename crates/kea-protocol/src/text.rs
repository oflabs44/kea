//! Text of the system's, and the environment of a program.

use std::ffi::OsString;
use std::fmt;
use std::os::unix::ffi::OsStringExt;

use serde::{Deserialize, Serialize};

/// A path, an argument, or a name, which need not be UTF-8: in JSON a string, or an array of
/// bytes when it is not UTF-8. From Kea v1 (`crates/serve/src/protocol.rs`, see `NOTICE.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Text {
    Utf8(String),
    Bytes(Vec<u8>),
}

impl From<OsString> for Text {
    fn from(text: OsString) -> Text {
        match text.into_string() {
            Ok(text) => Text::Utf8(text),
            Err(text) => Text::Bytes(text.into_vec()),
        }
    }
}

impl From<Text> for OsString {
    fn from(text: Text) -> OsString {
        match text {
            Text::Utf8(text) => text.into(),
            Text::Bytes(text) => OsString::from_vec(text),
        }
    }
}

/// The whole environment of a program: names and values, in order. It can hold secrets, so
/// `Debug` prints only the names. Never log it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Environment(pub Vec<(Text, Text)>);

impl fmt::Debug for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Environment")?;
        f.debug_list()
            .entries(self.0.iter().map(|(name, _)| name))
            .finish()
    }
}
