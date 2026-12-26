//! What `plugin.json` says, and the check of it.

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use kea_protocol::client::{Command, Field, Kind};
use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use serde::Deserialize;
use serde_json::Value;

use crate::commands;
use crate::core::Core;
use crate::model::{Refusal, refuse};
use crate::registry::{Object, nothing_left};

const MOST_ARGUMENTS: usize = 64 << 10;
const MOST_MANIFEST: u64 = 64 << 10;

/// What the program `kea` does itself, without the server.
const OF_THE_PROGRAM: [&str; 10] = [
    "app", "attach", "connect", "events", "guide", "help", "machine", "serve", "settings", "theme",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    about: String,
    commands: Vec<Does>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Does {
    name: String,
    about: String,
    #[serde(default)]
    args: Vec<Takes>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Takes {
    name: String,
    about: String,
    r#type: Type,
    #[serde(default)]
    optional: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Type {
    Text,
    Number,
    Flag,
}

fn is_word(word: &str, also: char) -> bool {
    word.len() <= 32
        && word.starts_with(|c: char| c.is_ascii_lowercase())
        && (word.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == also)
}

/// Kea's own names win, also those of a later Kea: then the plugin is broken and says why.
pub fn can_be_called(name: &str) -> Result<(), String> {
    if !is_word(name, '-') {
        return Err("a plugin has a name of 1 to 32 small letters, digits, and '-'".to_owned());
    }
    let is_own = |command: &Command| {
        command.name.split('.').next() == Some(name) || command.short.as_deref() == Some(name)
    };
    match OF_THE_PROGRAM.contains(&name) || commands::all().list().iter().any(is_own) {
        true => Err(format!(
            "'{name}' is a command of Kea itself. Give the plugin another name"
        )),
        false => Ok(()),
    }
}

/// Reads and checks the manifest. Gives the real folder.
pub async fn read(core: &Core, folder: Text) -> Result<(PathBuf, Manifest), String> {
    let (home, state) = (core.home.clone(), core.starter.folder.clone());
    let read = move || {
        let folder = PathBuf::from(std::ffi::OsString::from(folder));
        let real = fs::canonicalize(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        // It can read all that is in its folder, and reach a socket there.
        let has = |path: &Path| {
            path.canonicalize()
                .is_ok_and(|path| path.starts_with(&real))
        };
        if has(&home) || has(&state) {
            return Err(
                "a plugin needs a folder of its own, and this one has your other files".to_owned(),
            );
        }
        let bad = |e: io::Error| format!("plugin.json: {e}");
        // A pipe would keep the server waiting.
        let file = (OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK))
            .open(real.join("plugin.json"))
            .map_err(bad)?;
        let mut text = Vec::new();
        file.take(MOST_MANIFEST)
            .read_to_end(&mut text)
            .map_err(bad)?;
        let manifest: Manifest = serde_json::from_slice(&text).map_err(|e| {
            let why = e.to_string();
            let why = why.rsplit_once(" at line ").map_or(&*why, |(why, _)| why);
            format!("plugin.json:{}:{}: {why}", e.line(), e.column())
        })?;
        check(&manifest).map_err(|why| format!("plugin.json: {why}"))?;
        Ok((real, manifest))
    };
    (tokio::task::spawn_blocking(read).await).unwrap_or_else(|e| Err(e.to_string()))
}

fn check(manifest: &Manifest) -> Result<(), String> {
    can_be_called(&manifest.name)?;
    let mut names = Vec::new();
    let mut abouts = vec![&manifest.about];
    for command in &manifest.commands {
        names.push((String::new(), &command.name));
        abouts.push(&command.about);
        for arg in &command.args {
            names.push((format!("{}.", command.name), &arg.name));
            abouts.push(&arg.about);
        }
    }
    if names.is_empty() {
        return Err("it has no command".to_owned());
    }
    if let Some((_, name)) = names.iter().find(|(_, name)| !is_word(name, '_')) {
        return Err(format!(
            "{name:?} is not a name: 1 to 32 small letters, digits, and '_'"
        ));
    }
    let of_kea = ["help", "json", "on", "profile"];
    if let Some((_, name)) =
        (names.iter()).find(|(of, name)| !of.is_empty() && of_kea.contains(&&***name))
    {
        return Err(format!("each command has the option --{name} already"));
    }
    names.sort();
    if let Some(twice) = names.windows(2).find(|two| two[0] == two[1]) {
        return Err(format!("'{}' is there twice", twice[0].1));
    }
    match abouts
        .iter()
        .all(|about| !about.chars().any(char::is_control))
    {
        true => Ok(()),
        false => Err("an 'about' is one line of plain text".to_owned()),
    }
}

pub fn described(manifest: Manifest) -> Vec<Command> {
    let field = |Takes {
                     name,
                     about,
                     r#type,
                     optional,
                 }| {
        let (kind, optional) = match r#type {
            Type::Text => (Kind::Text, optional),
            Type::Number => (Kind::Number, optional),
            // One that is not there is a no.
            Type::Flag => (Kind::Flag, true),
        };
        Field {
            name,
            about,
            kind,
            optional,
        }
    };
    let result = Field {
        name: "text".to_owned(),
        about: "What the plugin answers".to_owned(),
        kind: Kind::Lines,
        optional: false,
    };
    let commands = manifest.commands.into_iter().map(|does| Command {
        name: format!("{}.{}", manifest.name, does.name),
        short: None,
        about: does.about,
        args: does.args.into_iter().map(field).collect(),
        result: vec![result.clone()],
    });
    commands.collect()
}

pub fn check_arguments(command: &Command, args: &Object) -> Result<(), Refusal> {
    let mut left = args.clone();
    for field in &command.args {
        let value = left.remove(&field.name);
        let fits = match (&field.kind, &value) {
            (_, None | Some(Value::Null)) => field.optional,
            (Kind::Number, Some(value)) => value.is_u64(),
            (Kind::Flag, Some(value)) => value.is_boolean(),
            (_, Some(value)) => value.is_string(),
        };
        if !fits {
            return refuse(
                Reason::InvalidParams,
                format!("`{}` is missing or has a wrong value", field.name),
            );
        }
    }
    nothing_left(&left, &command.args)?;
    match serde_json::to_vec(args).is_ok_and(|args| args.len() <= MOST_ARGUMENTS) {
        true => Ok(()),
        false => refuse(Reason::NoRoom, "a plugin takes at most 64 KB of arguments"),
    }
}
