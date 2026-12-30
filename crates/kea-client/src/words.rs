//! Words that a person types, such as `pane split 3 down`, as a command of the server with its arguments. The
//! descriptions of the commands come from the server, so there is no second list of them here.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

pub use kea_protocol::text::split;
use serde_json::{Map, Value, json};

use crate::{Action, Command, Field, Kind, PaneId, PaneName, Text, with_worker};

/// Who calls, and what the words mean there.
#[derive(Clone)]
pub struct Caller {
    /// Its own pane, as in `KEA_PANE`. `None`: it is in none, or in one of another machine than the server.
    pub pane: Option<OsString>,
    /// Where a relative path starts. `None`: in the folder of this process.
    pub folder: Option<PathBuf>,
    /// The server is on another machine.
    pub is_far: bool,
    /// Whether a word is the name of a key.
    pub is_key: fn(&str) -> bool,
}

/// `label = command`, as somebody types what the person can do about a notification.
fn action(text: &str) -> Result<Action, String> {
    let (label, command) = text.split_once('=').unwrap_or_default();
    let (label, command) = (label.trim().to_owned(), split(command)?);
    if label.is_empty() || command.is_empty() {
        return Err("is not such as 'Show it = edit /srv/cart.rs --line 20'".to_owned());
    }
    Ok(Action { label, command })
}

/// Checks the words of a command that somebody else runs later, in another folder: so its paths become whole ones.
pub fn check_later(
    commands: &[Command],
    words: &mut [String],
    caller: &Caller,
) -> Result<(), String> {
    let typed: Vec<_> = words.iter().map(OsString::from).collect();
    let Found::Command(command, rest) = find(commands, &typed)? else {
        return Err("a help is no action".to_owned());
    };
    let Parsed::Args(args) = arguments(command, rest, caller)? else {
        return Err("a help is no action".to_owned());
    };
    let fields = command.args.iter().filter(|field| field.kind == Kind::Path);
    let paths: Vec<_> = fields
        .filter_map(|field| args.get(&field.name)?.as_str())
        .collect();
    for word in words {
        let whole = absolute(Path::new(word)).ok();
        if let Some(whole) = whole.and_then(|whole| whole.to_str().map(str::to_owned))
            && paths.contains(&&*whole)
        {
            *word = whole;
        }
    }
    Ok(())
}

pub enum Found<'a, 'w> {
    /// With the words after its name.
    Command(&'a Command, &'w [OsString]),
    /// The help of a group, such as `pane --help`.
    Group(Vec<&'a Command>),
}

/// What the first words name. `pane split` and `pane.split` are the same.
pub fn find<'a, 'w>(
    commands: &'a [Command],
    words: &'w [OsString],
) -> Result<Found<'a, 'w>, String> {
    let texts: Vec<&str> = words.iter().map_while(|word| word.to_str()).collect();
    for len in (1..=texts.len()).rev() {
        let name = texts[..len].join(".");
        let is_it = |command: &&Command| {
            command.name == name || command.short.as_ref().is_some_and(|short| *short == name)
        };
        if let Some(command) = commands.iter().find(is_it) {
            return Ok(Found::Command(command, &words[len..]));
        }
    }
    let first = words.first().map(|word| word.display().to_string());
    let first = first.unwrap_or_default();
    let group = format!("{first}.");
    let near: Vec<_> = (commands.iter())
        .filter(|command| command.name.starts_with(&group) && !command.is_old)
        .collect();
    if near.is_empty() {
        let why = "no command starts with it. See 'kea --help'";
        return Err(format!("unknown argument '{first}': {why}"));
    }
    if words.get(1).is_some_and(is_help) {
        return Ok(Found::Group(near));
    }
    let near = near.iter().map(|c| format!("\n  {}", usage(c)));
    let near: String = near.collect();
    Err(format!("'{first}' needs one of:{near}"))
}

pub fn is_help(word: &OsString) -> bool {
    word == "--help" || word == "-h"
}

pub enum Parsed {
    Args(Map<String, Value>),
    Help,
}

/// Arguments that must be there can come by position, and each can come as `--name value`. A choice
/// that need not be there can also come by position, after them.
///
/// One thing comes from who calls: its own pane, when none is given.
pub fn arguments(command: &Command, words: &[OsString], caller: &Caller) -> Result<Parsed, String> {
    let mut args = Map::new();
    let mut positions = Vec::new();
    let program = command
        .args
        .iter()
        .find(|field| field.kind == Kind::Program);
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let text = word.to_str().unwrap_or_default();
        if text == "--" {
            match program {
                Some(field) => {
                    let program: Vec<_> = words.map(|word| Text::from(word.clone())).collect();
                    if program.is_empty() {
                        return Err("a program is missing after '--'".to_owned());
                    }
                    args.insert(field.name.clone(), json!(program));
                }
                None => positions.extend(words),
            }
            break;
        }
        if is_help(word) {
            return Ok(Parsed::Help);
        }
        let Some(option) = word.as_bytes().strip_prefix(b"--") else {
            positions.push(word);
            continue;
        };
        let mut parts = option.splitn(2, |byte| *byte == b'=');
        let name = String::from_utf8_lossy(parts.next().unwrap_or_default());
        let joined = parts
            .next()
            .map(|value| OsStr::from_bytes(value).to_owned());
        let field = (command
            .args
            .iter()
            .find(|field| option_name(field) == name && field.kind != Kind::Program))
        .ok_or_else(|| format!("unknown option '--{name}'"))?;
        if field.kind == Kind::Flag {
            if joined.is_some() {
                return Err(format!("'--{name}' takes no value"));
            }
            if args.insert(field.name.clone(), json!(true)).is_some() {
                return Err(format!("'{name}' is there twice"));
            }
            continue;
        }
        let value = joined.as_ref().or_else(|| words.next());
        let value = value.ok_or_else(|| format!("'--{name}' needs a value"))?;
        set(&mut args, field, value, caller)?;
    }
    let mut positions = positions.into_iter().peekable();
    let needed = |args: &Map<String, Value>| {
        let fields = command.args.iter().filter(|field| !field.optional);
        fields
            .filter(|field| !args.contains_key(&field.name))
            .count()
    };
    for field in command.args.iter().filter(|field| !field.optional) {
        if args.contains_key(&field.name) {
            continue;
        }
        let has_enough = positions.len() >= needed(&args);
        let is_given = positions
            .peek()
            .is_some_and(|word| is_pane(word) || has_enough && can_be_name(command, word, caller));
        let is_own = field.kind == Kind::Pane && !is_given;
        if is_own && let Some(own) = &caller.pane {
            set(&mut args, field, own, caller)?;
            continue;
        }
        if is_own && caller.is_far {
            return Err("<pane> is missing: with '--on' it is one of the other machine".to_owned());
        }
        if is_own {
            return Err("<pane> is missing, and this is not a pane of Kea".to_owned());
        }
        if field.kind == Kind::Keys && positions.peek().is_some() {
            let keys: Option<Vec<&str>> = positions.by_ref().map(|word| word.to_str()).collect();
            let keys = keys.ok_or_else(|| format!("'{}' is not UTF-8", field.name))?;
            args.insert(field.name.clone(), json!(keys));
            continue;
        }
        let word = (positions.next()).ok_or_else(|| format!("<{}> is missing", field.name))?;
        if is_paths(&field.kind) {
            // Of `pane.drop`: these paths are of this machine, also when the server is on another one.
            let is_here = args.get("from_here") == Some(&json!(true));
            let caller = &Caller {
                is_far: caller.is_far && !is_here,
                ..caller.clone()
            };
            for word in std::iter::once(word).chain(positions.by_ref()) {
                set(&mut args, field, word, caller)?;
            }
            continue;
        }
        set(&mut args, field, word, caller)?;
    }
    if let Some(field) = command
        .args
        .iter()
        .find(|field| comes_by_position(command, field))
        && !args.contains_key(&field.name)
        && let Some(word) = positions.next()
    {
        set(&mut args, field, word, caller)?;
    }
    // `kea pick files main` in a pane looks in the project of that pane.
    let is_somewhere = ["project", "folder", "pane"]
        .iter()
        .any(|name| args.contains_key(*name));
    if command.name.starts_with("pick.")
        && !is_somewhere
        && let Some(own) = &caller.pane
        && let Some(field) = command.args.iter().find(|field| field.name == "pane")
    {
        set(&mut args, field, own, caller)?;
    }
    // `kea conversation show` in a pane is about the agent there.
    if command.name == "conversation.show"
        && positions.len() == 0
        && !["pane", "id", "file"]
            .iter()
            .any(|name| args.contains_key(*name))
        && let Some(own) = &caller.pane
        && let Some(field) = command.args.iter().find(|field| field.name == "pane")
    {
        set(&mut args, field, own, caller)?;
    }
    // `kea editor show` in a pane is about an editor in the project of that pane.
    if !args.contains_key("pane")
        && !args.contains_key("from")
        && let Some(own) = &caller.pane
        && let Some(field) = command
            .args
            .iter()
            .find(|field| field.name == "from" && field.kind == Kind::Pane)
    {
        set(&mut args, field, own, caller)?;
    }
    for word in positions {
        let text = word.to_str().unwrap_or_default();
        let choice = command.args.iter().find(|field| {
            let has = |values: &[String]| values.iter().any(|value| value == text);
            match &field.kind {
                Kind::Choice(values) => field.optional && has(values),
                // `kea editor show 5`, `kea pick wait 7`. Beside another pane, a second one needs its name.
                Kind::Pane | Kind::Number => command.args.iter().all(|field| field.optional),
                _ => false,
            }
        });
        match choice {
            Some(field) => set(&mut args, field, word, caller)?,
            None => return Err(unknown_word(command, program, word)),
        }
    }
    Ok(Parsed::Args(args))
}

/// `kea tab new shop`, `kea task complete 28 '…'`: these need not be there, and still come by position.
fn comes_by_position(command: &Command, field: &Field) -> bool {
    let all = [
        ("conversation.list", "project"),
        ("tab.new", "project"),
        ("task.cancel", "reason"),
        ("task.complete", "result"),
        ("task.read", "task"),
        ("task.wait", "title"),
    ];
    all.contains(&(&*command.name, &*field.name))
}

fn unknown_word(command: &Command, program: Option<&Field>, word: &OsString) -> String {
    let choices = command.args.iter().filter_map(|field| match &field.kind {
        Kind::Choice(values) if field.optional => {
            Some(format!("; '{}' is {}", field.name, values.join("|")))
        }
        _ => None,
    });
    let program = program.map_or("", |_| "; a program comes after '--'");
    format!(
        "unknown argument '{}'{}{program}",
        word.display(),
        choices.collect::<String>()
    )
}

/// Whether somebody types it as an option.
pub fn is_typed(field: &Field) -> bool {
    field.kind != Kind::Program && !field.is_old
}

/// The name of an argument as an option.
pub fn option_name(field: &Field) -> String {
    field.name.replace('_', "-")
}

/// Whether a word can be the name of the pane, when there are enough of them for each argument. In
/// `kea split down` and `kea pane press up enter`, the first one is something else, and the pane is the own
/// one. The server gives no pane such a name.
fn can_be_name(command: &Command, word: &OsString, caller: &Caller) -> bool {
    !command.knows(word.to_str().unwrap_or_default(), caller.is_key)
}

/// A word for a pane, as the server wants it: a number, what a program has in `KEA_PANE`, or a name. A name goes
/// with the worker of the own pane, because the project of the caller is meant first.
pub fn pane(word: &str, own: Option<&OsString>) -> PaneName {
    if !word.is_empty()
        && word.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(id) = word.parse()
    {
        return PaneName::Id(PaneId(id));
    }
    let own = own.and_then(|own| with_worker(own.to_str()?));
    PaneName::Text(match own {
        Some((_, worker)) if with_worker(word).is_none() => {
            format!("{word}@{}", worker.as_str())
        }
        _ => word.to_owned(),
    })
}

/// Whether a word is meant as a pane, and not as the next argument: `5`, or `5@3fa9c1d2`.
fn is_pane(word: &OsString) -> bool {
    let id = word.to_str().and_then(|word| word.split('@').next());
    id.is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
}

/// `NAME=VALUE`, or `NAME` for the value that this process has. No error repeats a value.
fn variable(word: &OsStr) -> Result<(Text, Text), String> {
    let mut parts = word.as_bytes().splitn(2, |byte| *byte == b'=');
    let mut part = || parts.next().map(|part| OsStr::from_bytes(part).to_owned());
    let name = part().unwrap_or_default();
    if name.is_empty() {
        return Err("needs a name".to_owned());
    }
    match part().or_else(|| std::env::var_os(&name)) {
        Some(value) => Ok((name.into(), value.into())),
        None => Err(format!("has '{}', which is not set here", name.display())),
    }
}

fn is_paths(kind: &Kind) -> bool {
    matches!(kind, Kind::List(kind) if **kind == Kind::Path)
}

fn set(
    args: &mut Map<String, Value>,
    field: &Field,
    word: &OsString,
    caller: &Caller,
) -> Result<(), String> {
    if is_paths(&field.kind) {
        let one = Field {
            kind: Kind::Path,
            ..field.clone()
        };
        let mut read = Map::new();
        set(&mut read, &one, word, caller)?;
        let all = args.entry(&field.name).or_insert_with(|| json!([]));
        let all = all.as_array_mut().expect("only this fills it");
        all.extend(read.remove(&field.name));
        return Ok(());
    }
    let several = match &field.kind {
        Kind::Environment => Some(variable(word).map(|pair| json!(pair))),
        Kind::List(kind) if **kind == Kind::Action => {
            Some(action(&word.to_string_lossy()).map(|action| json!(action)))
        }
        _ => None,
    };
    if let Some(one) = several {
        let one = one.map_err(|why| format!("'{}' {why}", field.name))?;
        let all = args.entry(&field.name).or_insert_with(|| json!([]));
        all.as_array_mut().expect("only this fills it").push(one);
        return Ok(());
    }
    let joined = (caller.folder.as_ref())
        .filter(|_| field.kind == Kind::Path)
        .map(|folder| folder.join(word).into_os_string());
    let word = joined.as_ref().unwrap_or(word);
    if field.kind == Kind::Path && caller.is_far && !is_whole(Path::new(word)) {
        let why = "must be a whole path of the other machine, such as '/srv/shop', without '..'";
        return Err(format!("'{}' {why}", field.name));
    }
    let value =
        value(&field.kind, word, caller).map_err(|why| format!("'{}' {why}", field.name))?;
    match args.insert(field.name.clone(), value) {
        None => Ok(()),
        Some(_) => Err(format!("'{}' is there twice", field.name)),
    }
}

/// A word as the value that the server wants. The server checks it again.
fn value(kind: &Kind, word: &OsString, caller: &Caller) -> Result<Value, &'static str> {
    match kind {
        Kind::Path => {
            let path = absolute(Path::new(word))?.into_os_string();
            return Ok(json!(Text::from(path)));
        }
        Kind::Unknown(_) => return Err("has a type that this 'kea' does not know: update it"),
        _ => {}
    }
    let text = word.to_str().ok_or("is not UTF-8")?;
    // Rust also reads `+1` as a number, but that can be the name of a project.
    let digits = text.bytes().all(|b| b.is_ascii_digit());
    let number = || text.parse::<u64>().ok().filter(|_| digits).map(Value::from);
    match kind {
        Kind::Project => Ok(number().unwrap_or_else(|| json!(text))),
        Kind::Percent => (text.parse::<f64>().ok())
            .filter(|number| number.is_finite())
            .map(Value::from)
            .ok_or("is not a number"),
        // Only the server knows if it is right.
        Kind::Pane => Ok(json!(pane(text, caller.pane.as_ref()))),
        Kind::Tab | Kind::Number => number().ok_or("is not a number"),
        Kind::Choice(values) if !values.iter().any(|value| value == text) => {
            Err("is not one of the choices")
        }
        Kind::Keys => Ok(json!([text])),
        Kind::WholeProject
        | Kind::WholeWorker
        | Kind::WholeAgent
        | Kind::Comment
        | Kind::Message
        | Kind::Notification
        | Kind::Task
        | Kind::Entry
        | Kind::Conversation
        | Kind::Image
        | Kind::PickRow
        | Kind::Process
        | Kind::List(_) => serde_json::from_str(text).map_err(|_| "is not JSON"),
        _ => Ok(json!(text)),
    }
}

/// Nobody here knows what a part of a path means on another machine.
fn is_whole(path: &Path) -> bool {
    path.is_absolute() && path.components().all(|part| part != Component::ParentDir)
}

/// Only the command line knows the folder that a relative path starts from.
fn absolute(path: &Path) -> Result<PathBuf, &'static str> {
    let path = std::path::absolute(path).map_err(|_| "is not a path")?;
    // `a/link/..` is not `a` when `link` leads elsewhere, so only the system can say what it is.
    if path.components().any(|part| part == Component::ParentDir) {
        return path
            .canonicalize()
            .map_err(|_| "is a path that does not exist");
    }
    // Without a `/` at the end.
    Ok(path.components().collect())
}

pub fn usage(command: &Command) -> String {
    let mut usage = format!("kea {}", command.name.replace('.', " "));
    let typed = command.args.iter().filter(|field| is_typed(field));
    let (optional, needed): (Vec<_>, Vec<_>) = typed.partition(|f| f.optional);
    for field in needed {
        match &field.kind {
            Kind::Keys => usage += &format!(" <{}>...", field.name),
            kind if is_paths(kind) => usage += &format!(" <{}>...", field.name),
            Kind::Choice(values) => usage += &format!(" <{}>", values.join("|")),
            _ => usage += &format!(" <{}>", field.name),
        }
    }
    for field in optional {
        let (name, kind) = (option_name(field), &field.kind);
        if comes_by_position(command, field) {
            usage += &format!(" [<{name}>]");
            continue;
        }
        if *kind == Kind::Flag {
            usage += &format!(" [--{name}]");
            continue;
        }
        usage += &format!(" [--{name} <{}>]", kind_name(kind));
    }
    if command.args.iter().any(|field| field.kind == Kind::Program) {
        usage += " [-- <program> <arguments>]";
    }
    usage
}

pub fn kind_name(kind: &Kind) -> String {
    match kind {
        Kind::Text => "text".to_owned(),
        Kind::Path => "path".to_owned(),
        Kind::Project => "project".to_owned(),
        Kind::Tab => "tab".to_owned(),
        Kind::Pane => "pane".to_owned(),
        Kind::Percent => "percent".to_owned(),
        Kind::Number => "number".to_owned(),
        Kind::Flag => "true|false".to_owned(),
        Kind::Rows => "rows".to_owned(),
        Kind::EditorPicture => "layers".to_owned(),
        Kind::EditorView => "editor".to_owned(),
        Kind::Asked => "question".to_owned(),
        Kind::Diagnosis => "diagnosis".to_owned(),
        Kind::Places => "places".to_owned(),
        Kind::Plugin => "plugin".to_owned(),
        Kind::Colours => "colours".to_owned(),
        Kind::Lines => "lines".to_owned(),
        Kind::Choice(values) => values.join("|"),
        Kind::WholeProject => "whole project".to_owned(),
        Kind::WholeWorker => "worker".to_owned(),
        Kind::WholeAgent => "agent".to_owned(),
        Kind::Comment => "comment".to_owned(),
        Kind::Message => "message".to_owned(),
        Kind::Notification => "notification".to_owned(),
        Kind::Action => "label = command".to_owned(),
        Kind::Task => "task".to_owned(),
        Kind::Entry => "entry".to_owned(),
        Kind::Conversation => "conversation".to_owned(),
        Kind::Image => "image".to_owned(),
        Kind::PickRow => "row".to_owned(),
        Kind::Program => "program".to_owned(),
        Kind::Environment => "NAME[=VALUE]".to_owned(),
        Kind::Process => "process".to_owned(),
        Kind::Keys => "keys".to_owned(),
        Kind::Exit => "exit".to_owned(),
        Kind::List(kind) if **kind == Kind::Action => kind_name(kind),
        Kind::List(kind) => format!("list of {}", kind_name(kind)),
        Kind::Unknown(_) => "unknown type".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn quotes_keep_a_word_together_and_nothing_else_is_special() {
        let words = split(r#" pane  send 3 "it's  $HOME" '' a'b c'd "#).unwrap();
        assert_eq!(words, ["pane", "send", "3", "it's  $HOME", "", "ab cd"]);
        assert!(split("pane send 'a").is_err());
    }
}
