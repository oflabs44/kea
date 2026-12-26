//! Text of the system's, and the environment of a program.

use std::ffi::OsString;
use std::fmt;
use std::os::unix::ffi::OsStringExt;

use serde::{Deserialize, Serialize};

/// A path, an argument, or a name, which need not be UTF-8: in JSON a string, or an array of
/// bytes when it is not UTF-8. One with a zero byte is not read, because the system cannot pass
/// it. From Kea v1 (`crates/serve/src/protocol.rs`, see `NOTICE.md`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged, try_from = "Unchecked")]
pub enum Text {
    Utf8(String),
    Bytes(Vec<u8>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Unchecked {
    Utf8(String),
    Bytes(Vec<u8>),
}

impl TryFrom<Unchecked> for Text {
    type Error = &'static str;

    fn try_from(from: Unchecked) -> Result<Text, Self::Error> {
        let text = match from {
            Unchecked::Utf8(text) => Text::Utf8(text),
            // One text has one form, or a name could hide from who looks for it.
            Unchecked::Bytes(text) => OsString::from_vec(text).into(),
        };
        (!text.as_bytes().contains(&0))
            .then_some(text)
            .ok_or("a text has a zero byte")
    }
}

impl Text {
    fn as_bytes(&self) -> &[u8] {
        match self {
            Text::Utf8(text) => text.as_bytes(),
            Text::Bytes(text) => text,
        }
    }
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

/// Variables of a program: names and values, in order. They can hold secrets, so `Debug` prints only
/// how many there are. Never log them.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<(Text, Text)>")]
pub struct Environment(pub Vec<(Text, Text)>);

impl TryFrom<Vec<(Text, Text)>> for Environment {
    type Error = &'static str;

    fn try_from(pairs: Vec<(Text, Text)>) -> Result<Environment, Self::Error> {
        let is_name = |name: &Text| !name.as_bytes().is_empty() && !name.as_bytes().contains(&b'=');
        (pairs.iter().all(|(name, _)| is_name(name)))
            .then_some(Environment(pairs))
            .ok_or("a variable has no name, or a `=` in it")
    }
}

impl fmt::Debug for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Environment of {} variables", self.0.len())
    }
}

/// The words of a text as a shell splits it: at each space that is not between quotes. Nothing else means more than
/// itself.
pub fn split(text: &str) -> Result<Vec<String>, String> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None);
    for c in text.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    match quote {
        Some(open) => Err(format!("the end of the text after {open} is missing")),
        None => Ok(words.into_iter().chain(word).collect()),
    }
}
