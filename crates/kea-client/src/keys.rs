//! The keys file of a profile, as text with the line of each part. What a key or a command means is
//! for the window to say, and so are the errors about that.

use std::collections::BTreeMap;

use kea_protocol::state::Direction;
use serde::Deserialize;
use toml::Spanned;

/// The file, in the order in which the person wrote it.
pub struct KeysFile {
    /// Works where nothing takes text.
    pub leader: Option<Placed<String>>,
    pub leader_anywhere: Placed<String>,
    /// The keys after the leader, and what they do.
    pub leader_map: Vec<(Placed<String>, Placed<Calls>)>,
    /// A key without the leader, and what it does.
    pub shortcuts: Vec<(Placed<String>, Placed<Calls>)>,
    /// A key in a list, and what it does there.
    pub list_keys: Vec<(Placed<String>, Placed<String>)>,
    /// The same where one only reads. `None`: the file is from before there was this table.
    pub card_keys: Option<Vec<(Placed<String>, Placed<String>)>>,
    pub new_pane: Vec<NewPane>,
}

/// What a key does, as the person wrote it.
pub enum Calls {
    /// A command.
    Command(String),
    /// `{ program = ["npm", "test"], side = "right" }`: a program in a new pane, on this side.
    Program(Vec<String>, Direction),
}

/// One thing that a new pane can open.
pub struct NewPane {
    pub key: Placed<String>,
    pub name: Placed<String>,
    /// The program and its arguments. `None`: the shell of the person.
    pub command: Option<Placed<Vec<String>>>,
    /// A command of the window in the place of a program.
    pub action: Option<Placed<String>>,
}

pub struct Placed<T> {
    pub is: T,
    /// From 1.
    pub line: usize,
}

/// Why the file is refused, for a person.
#[derive(Debug, PartialEq)]
pub struct Wrong {
    pub line: usize,
    pub why: String,
}

type Table<T> = BTreeMap<Spanned<String>, Spanned<T>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    leader: Option<Spanned<String>>,
    leader_anywhere: Spanned<String>,
    #[serde(default)]
    leader_map: Table<toml::Value>,
    #[serde(default)]
    shortcuts: Table<toml::Value>,
    #[serde(default)]
    list_keys: Table<String>,
    card_keys: Option<Table<String>>,
    #[serde(default)]
    new_pane: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Program {
    program: Vec<String>,
    side: Option<Direction>,
}

fn calls(
    (key, value): (Placed<String>, Placed<toml::Value>),
) -> Result<(Placed<String>, Placed<Calls>), Wrong> {
    let line = value.line;
    let wrong = |why: String| Wrong { line, why };
    let is = match value.is {
        toml::Value::String(command) => Calls::Command(command),
        table @ toml::Value::Table(_) => {
            let Program { program, side } = table
                .try_into()
                .map_err(|e: toml::de::Error| wrong(e.message().to_owned()))?;
            if program.first().is_none_or(|program| program.is_empty()) {
                return Err(wrong("the program is missing".to_owned()));
            }
            // As `kea split` without a side.
            Calls::Program(program, side.unwrap_or(Direction::Right))
        }
        _ => {
            let why =
                "a key needs a command, or { program = [\"npm\", \"test\"], side = \"right\" }";
            return Err(wrong(why.to_owned()));
        }
    };
    Ok((key, Placed { is, line }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    key: Spanned<String>,
    name: Spanned<String>,
    command: Option<Spanned<Vec<String>>>,
    action: Option<Spanned<String>>,
}

impl KeysFile {
    pub fn read(text: &str) -> Result<KeysFile, Wrong> {
        let line = |at: usize| 1 + text.bytes().take(at).filter(|b| *b == b'\n').count();
        let raw: Raw = toml::from_str(text).map_err(|e| {
            let at = e.span().unwrap_or_default();
            let why = match (e.message(), text.get(at.clone())) {
                // The library does not say which one.
                ("duplicate key", Some(key)) if !key.is_empty() => {
                    format!("the key {key} is there twice")
                }
                (why, _) => why.to_owned(),
            };
            Wrong {
                line: line(at.start),
                why,
            }
        })?;
        fn placed<T>(part: Spanned<T>, line: impl Fn(usize) -> usize) -> Placed<T> {
            Placed {
                line: line(part.span().start),
                is: part.into_inner(),
            }
        }
        fn sorted<T>(
            table: Table<T>,
            line: impl Fn(usize) -> usize + Copy,
        ) -> Vec<(Placed<String>, Placed<T>)> {
            let mut pairs: Vec<_> = table.into_iter().collect();
            // The map has them by the alphabet.
            pairs.sort_by_key(|(key, _)| key.span().start);
            let pairs = pairs.into_iter();
            pairs
                .map(|(key, command)| (placed(key, line), placed(command, line)))
                .collect()
        }
        let table = |table| {
            sorted(table, line)
                .into_iter()
                .map(calls)
                .collect::<Result<_, _>>()
        };
        let new_pane = raw.new_pane.into_iter().map(|entry| NewPane {
            key: placed(entry.key, line),
            name: placed(entry.name, line),
            command: entry.command.map(|command| placed(command, line)),
            action: entry.action.map(|action| placed(action, line)),
        });
        Ok(KeysFile {
            leader: raw.leader.map(|key| placed(key, line)),
            leader_anywhere: placed(raw.leader_anywhere, line),
            leader_map: table(raw.leader_map)?,
            shortcuts: table(raw.shortcuts)?,
            list_keys: sorted(raw.list_keys, line),
            card_keys: raw.card_keys.map(|table| sorted(table, line)),
            new_pane: new_pane.collect(),
        })
    }
}
