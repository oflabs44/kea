//! What a key of the person's file can call.

use std::ffi::OsString;
use std::io;
use std::process::{Command as Process, Stdio};

use kea_client::words::{self, Caller, Found, Parsed};
use kea_client::{Calls, Command, Direction, Profile};
use serde_json::{Map, Value};

use crate::command::{self, Action};

#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    /// One of the window itself.
    Act(Action),
    /// Opens the page of this plugin, or closes it.
    Page(String),
    /// Goes to the orchestrator of the project with this name. Of several, to the one on this computer.
    Orchestrator(String),
    /// A command of the server, in the words that one types after `kea`.
    Server(Vec<OsString>),
    /// `settings` and `theme`: the program `kea` does these itself, with the files of this machine.
    Kea(Vec<String>),
    /// A program in a new pane, on this side.
    Program(Vec<String>, Direction),
}

/// What the program `kea` does itself, and needs a terminal for.
const IN_A_TERMINAL: [&str; 9] = [
    "attach",
    "connect",
    "events",
    "guide",
    "machine",
    "serve",
    "server.start",
    "server.stop",
    "worker",
];

impl Call {
    /// Whether the server has the command is a question for [`asks`].
    pub fn read(calls: &Calls) -> Result<Call, String> {
        let written = match calls {
            Calls::Command(written) => written,
            Calls::Program(program, side) => return Ok(Call::Program(program.clone(), *side)),
        };
        if let Some(command) = command::find(written) {
            return Ok(Call::Act(command.action));
        }
        let words = words::split(written)?;
        let Some(first) = words.first() else {
            return Err("a command is missing".to_owned());
        };
        let named = |argument: &str| match &words[1..] {
            [name] => name.strip_prefix(argument).filter(|name| !name.is_empty()),
            _ => None,
        };
        if first == "plugin.page" {
            let name = named("name=").map(|name| Call::Page(name.to_owned()));
            return name.ok_or("it is 'plugin.page name=' and the name of the plugin".to_owned());
        }
        if first == "project.orchestrator" {
            let name = named("project=").map(|name| Call::Orchestrator(name.to_owned()));
            let why = "it is 'project.orchestrator project=' and the name of the project";
            return name.ok_or(why.to_owned());
        }
        let two = words[..words.len().min(2)].join(".");
        if IN_A_TERMINAL.contains(&&first[..]) || IN_A_TERMINAL.contains(&&two[..]) {
            return Err(format!("'{written}' works only in a terminal"));
        }
        Ok(match &first[..] {
            "settings" | "theme" => Call::Kea(words),
            _ => Call::Server(words.into_iter().map(OsString::from).collect()),
        })
    }
}

/// The name and the arguments of the command that these words mean. `commands`: those of the server that does it.
pub fn asks(
    words: &[OsString],
    commands: &[Command],
    caller: &Caller,
) -> Result<(String, Map<String, Value>), String> {
    let help = || Err("the help works only in a terminal".to_owned());
    let (command, rest) = match words::find(commands, words) {
        Ok(Found::Command(command, rest)) => (command, rest),
        Ok(Found::Group(_)) => return help(),
        // The whole reason has a line for each command of the group.
        Err(_) => {
            let words: Vec<_> = words.iter().map(|word| word.to_string_lossy()).collect();
            return Err(format!("Kea has no command '{}'", words.join(" ")));
        }
    };
    match words::arguments(command, rest, caller)? {
        Parsed::Args(args) => Ok((command.name.clone(), args)),
        Parsed::Help => help(),
    }
}

/// Runs the `kea` of this machine to its end. What it prints is for nobody, and an error is for the person.
pub fn run(profile: &Profile, words: &[String]) -> Result<(), String> {
    let mut kea = Process::new(profile.kea()?);
    kea.args(["--profile", profile.name()]).args(words);
    let ran = kea.stdin(Stdio::null()).stdout(Stdio::null()).output();
    let ran = ran.map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => {
            "The program 'kea' is not there. The next start of the Kea server brings it.".to_owned()
        }
        _ => format!("Cannot run kea: {e}"),
    })?;
    let says = String::from_utf8_lossy(&ran.stderr);
    match ran.status.success() {
        true => Ok(()),
        false => Err(says
            .strip_prefix("kea: ")
            .unwrap_or(&says)
            .trim()
            .to_owned()),
    }
}

/// Of a pane that is not there: enough to see whether the words of a key are right.
pub fn anybody() -> Caller {
    Caller {
        pane: Some("1".into()),
        folder: Some("/".into()),
        is_far: false,
        is_key,
    }
}

pub fn is_key(word: &str) -> bool {
    word.parse::<kea_term::Key>().is_ok()
}
