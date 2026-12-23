//! The command line: it runs a command of the server. It knows no command itself. It asks the
//! server for the descriptions, and makes the arguments, the help, and the output from them.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use kea_client::{Command, Connection, Error, Field, Kind, Profile, Reason, Role, Text};
use serde_json::{Map, Value, json};

/// The options that every command has. No argument of a command can have one of these names.
#[derive(Default)]
pub struct Options {
    pub profile: Option<OsString>,
    json: bool,
}

pub struct Arguments {
    pub options: Options,
    /// Everything else, in order. A `--` stays.
    pub words: Vec<OsString>,
}

/// Takes the options out of the arguments. After `--`, nothing is an option.
pub fn split(mut args: impl Iterator<Item = OsString>) -> Result<Arguments, String> {
    let (mut options, mut words) = (Options::default(), Vec::new());
    while let Some(arg) = args.next() {
        if arg == "--" {
            words.push(arg);
            words.extend(args);
            break;
        } else if arg == "--json" {
            options.json = true;
        } else if arg == "--profile" {
            options.profile = Some(args.next().ok_or("'--profile' needs a value")?);
        } else if let Some(name) = arg.to_str().and_then(|a| a.strip_prefix("--profile=")) {
            options.profile = Some(name.into());
        } else {
            words.push(arg);
        }
    }
    Ok(Arguments { options, words })
}

enum Wanted {
    /// The text that Kea shows without a server, and then the server's commands.
    Help(&'static str),
    Call(Vec<OsString>),
}

pub struct Invocation {
    profile: Profile,
    json: bool,
    wanted: Wanted,
}

impl Invocation {
    pub fn help(options: Options, text: &'static str) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Help(text))
    }

    pub fn call(options: Options, words: Vec<OsString>) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Call(words))
    }

    fn new(options: Options, wanted: Wanted) -> Result<Invocation, String> {
        Ok(Invocation {
            profile: Profile::choose(options.profile)?,
            json: options.json,
            wanted,
        })
    }
}

/// Why nothing was done.
enum Failure {
    Usage(String),
    NoServer(String),
    Refused(Reason, String),
    /// The connection, the versions, or this system.
    Other(String),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Failure {
        match error {
            Error::Refused(refused) => Failure::Refused(refused.reason, refused.why),
            error => Failure::Other(error.to_string()),
        }
    }
}

pub fn run(invocation: Invocation) -> ExitCode {
    let json = invocation.json;
    let done = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::Other(e.to_string()))
        .and_then(|runtime| runtime.block_on(go(invocation)));
    let failure = match done {
        // Not `print!`: it panics when the reader is gone.
        Ok(text) => match io::stdout().write_all(text.as_bytes()) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(_) => return ExitCode::FAILURE,
        },
        Err(failure) => failure,
    };
    let (code, reason, why) = match failure {
        Failure::Refused(reason, why) => (1, json!(reason), why),
        Failure::Other(why) => (1, json!("failed"), why),
        Failure::Usage(why) => (2, json!("usage"), why),
        Failure::NoServer(why) => (3, json!("no_server"), why),
    };
    let text = match json {
        true => json!({ "error": { "reason": reason, "message": why } }).to_string(),
        false => format!("kea: {why}"),
    };
    let _ = writeln!(io::stderr(), "{text}");
    ExitCode::from(code)
}

/// What to print.
async fn go(invocation: Invocation) -> Result<String, Failure> {
    let Invocation {
        profile,
        json,
        wanted,
    } = invocation;
    let socket = profile.socket().map_err(Failure::Other)?;
    let connection = match Connection::open(&socket, Role::CommandLine).await {
        Err(Error::NoServer) => Err(Failure::NoServer(format!(
            "no server runs for the profile '{0}'. Start one with: kea serve --profile {0}",
            profile.name()
        ))),
        connection => connection.map_err(Failure::from),
    };
    let words = match wanted {
        Wanted::Call(words) => words,
        Wanted::Help(text) => return help(text, json, connection).await,
    };
    let mut connection = connection?;
    let commands = connection.commands().await?;
    let (command, words) = find(&commands, &words)?;
    let args = match arguments(command, words) {
        Ok(Parsed::Args(args)) => args,
        Ok(Parsed::Help) if json => return Ok(format!("{}\n", json!(command))),
        Ok(Parsed::Help) => return Ok(command_help(command)),
        Err(why) => {
            let usage = usage(command);
            return Err(Failure::Usage(format!("{why}\nUsage: {usage}")));
        }
    };
    let called = connection.call(command.name.clone(), args).await?;
    if !called.saved {
        let warning = "kea: done, but the server cannot write its state to disk now";
        let _ = writeln!(io::stderr(), "{warning}");
    }
    let mut text = String::new();
    match json {
        true => text = format!("{}\n", Value::Object(called.result)),
        false => show_fields(&mut text, 0, &called.result),
    }
    Ok(text)
}

/// The command that the first words name, and the words after it. `pane split` and `pane.split`
/// are the same.
fn find<'a, 'w>(
    commands: &'a [Command],
    words: &'w [OsString],
) -> Result<(&'a Command, &'w [OsString]), Failure> {
    let texts: Vec<&str> = words.iter().map_while(|word| word.to_str()).collect();
    for len in (1..=texts.len()).rev() {
        let name = texts[..len].join(".");
        if let Some(command) = commands.iter().find(|command| command.name == name) {
            return Ok((command, &words[len..]));
        }
    }
    let first = words.first().map(|word| word.display().to_string());
    let first = first.unwrap_or_default();
    let group = format!("{first}.");
    let near: Vec<_> = (commands.iter())
        .filter(|command| command.name.starts_with(&group))
        .map(|command| format!("\n  {}", usage(command)))
        .collect();
    Err(Failure::Usage(match near.is_empty() {
        true => format!("unknown argument '{first}': no command starts with it. See 'kea --help'"),
        false => format!("'{first}' needs one of:{}", near.concat()),
    }))
}

enum Parsed {
    Args(Map<String, Value>),
    Help,
}

/// Arguments that must be there can come by position, and each can come as `--name value`.
fn arguments(command: &Command, words: &[OsString]) -> Result<Parsed, String> {
    let mut args = Map::new();
    let mut positions = Vec::new();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let text = word.to_str().unwrap_or_default();
        if text == "--" {
            positions.extend(words);
            break;
        }
        if text == "--help" || text == "-h" {
            return Ok(Parsed::Help);
        }
        let Some(option) = text.strip_prefix("--") else {
            positions.push(word);
            continue;
        };
        let (name, joined) = match option.split_once('=') {
            Some((name, value)) => (name, Some(OsString::from(value))),
            None => (option, None),
        };
        let field = (command.args.iter().find(|field| field.name == name))
            .ok_or_else(|| format!("unknown option '--{name}'"))?;
        let value = joined.as_ref().or_else(|| words.next());
        let value = value.ok_or_else(|| format!("'--{name}' needs a value"))?;
        set(&mut args, field, value)?;
    }
    let mut positions = positions.into_iter();
    for field in command.args.iter().filter(|field| !field.optional) {
        if !args.contains_key(&field.name) {
            let word = positions.next();
            let word = word.ok_or_else(|| format!("<{}> is missing", field.name))?;
            set(&mut args, field, word)?;
        }
    }
    match positions.next() {
        None => Ok(Parsed::Args(args)),
        Some(extra) => Err(format!("unknown argument '{}'", extra.display())),
    }
}

fn set(args: &mut Map<String, Value>, field: &Field, word: &OsString) -> Result<(), String> {
    let value = value(&field.kind, word).map_err(|why| format!("'{}' {why}", field.name))?;
    match args.insert(field.name.clone(), value) {
        None => Ok(()),
        Some(_) => Err(format!("'{}' is there twice", field.name)),
    }
}

/// A word as the value that the server wants. The server checks it again.
fn value(kind: &Kind, word: &OsString) -> Result<Value, &'static str> {
    if let Kind::Path = kind {
        return Ok(json!(Text::from(
            absolute(Path::new(word))?.into_os_string()
        )));
    }
    let text = word.to_str().ok_or("is not UTF-8")?;
    let number = || text.parse::<u64>().ok().map(Value::from);
    match kind {
        Kind::Project => Ok(number().unwrap_or_else(|| json!(text))),
        Kind::Tab | Kind::Pane => number().ok_or("is not a number"),
        Kind::Choice(values) if !values.iter().any(|value| value == text) => {
            Err("is not one of the choices")
        }
        Kind::Object | Kind::List(_) => serde_json::from_str(text).map_err(|_| "is not JSON"),
        _ => Ok(json!(text)),
    }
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

// ---- Text for a person ----

fn usage(command: &Command) -> String {
    let mut usage = format!("kea {}", command.name.replace('.', " "));
    let (optional, needed): (Vec<_>, Vec<_>) = command.args.iter().partition(|f| f.optional);
    for field in needed {
        match &field.kind {
            Kind::Choice(values) => usage += &format!(" <{}>", values.join("|")),
            _ => usage += &format!(" <{}>", field.name),
        }
    }
    for Field { name, kind, .. } in optional {
        usage += &format!(" [--{name} <{}>]", kind_name(kind));
    }
    usage
}

fn kind_name(kind: &Kind) -> String {
    match kind {
        Kind::Text => "text".to_owned(),
        Kind::Path => "path".to_owned(),
        Kind::Project => "project".to_owned(),
        Kind::Tab => "tab".to_owned(),
        Kind::Pane => "pane".to_owned(),
        Kind::Choice(values) => values.join("|"),
        Kind::Object => "object".to_owned(),
        Kind::List(kind) => format!("list of {}", kind_name(kind)),
    }
}

fn command_help(command: &Command) -> String {
    let mut help = format!("{}.\n\nUsage: {}\n", command.about, usage(command));
    for (title, fields) in [("Arguments", &command.args), ("Result", &command.result)] {
        if !fields.is_empty() {
            help += &format!("\n{title}:\n");
        }
        for Field { name, about, .. } in fields {
            help += &format!("  {name:<10} {about}\n");
        }
    }
    help
}

async fn help(
    built_in: &str,
    json: bool,
    connection: Result<Connection, Failure>,
) -> Result<String, Failure> {
    let commands = match connection {
        Ok(mut connection) => connection.commands().await?,
        Err(failure) if json => return Err(failure),
        Err(Failure::NoServer(why) | Failure::Other(why)) => {
            return Ok(format!(
                "{built_in}\nThe commands come from the server: {why}\n"
            ));
        }
        Err(failure) => return Err(failure),
    };
    if json {
        return Ok(format!("{}\n", json!({ "commands": commands })));
    }
    let mut help = format!("{built_in}\nCommands of the server:\n");
    for command in &commands {
        help += &format!("  {}\n      {}\n", usage(command), command.about);
    }
    Ok(help)
}

/// Any result, by its shape alone.
fn show_fields(text: &mut String, indent: usize, fields: &Map<String, Value>) {
    for (name, value) in fields {
        *text += &format!("{:indent$}{name}:", "");
        show(text, indent, value);
    }
}

/// The value of a field or an entry, after its name or its `-`.
fn show(text: &mut String, indent: usize, value: &Value) {
    match value {
        Value::Object(fields) if !fields.is_empty() => {
            text.push('\n');
            show_fields(text, indent + 2, fields);
        }
        Value::Array(entries) if !entries.is_empty() => {
            text.push('\n');
            for entry in entries {
                *text += &format!("{:1$}-", "", indent + 2);
                match entry {
                    // The first field is on the line of the `-`.
                    Value::Object(fields) if !fields.is_empty() => {
                        let mut entry = String::new();
                        show_fields(&mut entry, indent + 4, fields);
                        *text += &entry[indent + 3..];
                    }
                    entry => show(text, indent + 2, entry),
                }
            }
        }
        Value::Object(_) | Value::Array(_) | Value::Null => *text += " none\n",
        // A path can have characters that a terminal would obey.
        Value::String(value) => {
            text.push(' ');
            for c in value.chars() {
                match c.is_control() {
                    true => text.extend(c.escape_default()),
                    false => text.push(c),
                }
            }
            text.push('\n');
        }
        value => *text += &format!(" {value}\n"),
    }
}
