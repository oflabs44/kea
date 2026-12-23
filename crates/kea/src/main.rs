//! The `kea` binary.

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use kea_worker::{Config, MachineId};

const HELP: &str = "\
Kea, an agentic developer environment.

Usage: kea <option>
       kea worker <options>

Commands:
  worker         Holds the programs of one project. The server starts it: see
                 'kea worker --help'

Options:
  -h, --help     Show this help
  -V, --version  Show the version
";

const WORKER_HELP: &str = "\
Holds the programs of one project and their output, so that they go on without
the server. The Kea server starts it, and tests do. It is not for a person.

Usage: kea worker --socket <path> --state <folder> --project <name> --machine <id>

Options:
  --socket <path>   Where it listens. Only this user can connect
  --state <folder>  The folder of this project's worker. It must exist. A lock on
                    it keeps a second worker away
  --project <name>  The server's name for the project
  --machine <id>    The server it belongs to: 32 hexadecimal digits, lower case
  -h, --help        Show this help

It speaks the protocol in docs/protocol.md. It ends when its last program is
forgotten, or when its server goes before it had one.
";

/// What the arguments ask for.
enum Invocation {
    Say(String),
    Worker(Config),
}

fn main() -> ExitCode {
    let text = match parse(std::env::args_os().skip(1)) {
        Ok(Invocation::Say(text)) => text,
        Ok(Invocation::Worker(config)) => {
            return match kea_worker::run(config) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    // Not `eprintln!`: it panics when nobody reads it any more.
                    let _ = writeln!(std::io::stderr(), "kea worker: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        Err(why) => {
            eprintln!("kea: {why}\nTry 'kea --help'.");
            return ExitCode::from(2);
        }
    };
    // Not `print!`: it panics when the reader is gone, as in `kea --help | head -1`.
    match std::io::stdout().write_all(text.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Reads `OsString`s, because an argument can be a path, and a path need not be UTF-8.
fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let first = args.next().ok_or("an argument is missing")?;
    let say = match first.to_str() {
        Some("worker") => return worker(args),
        Some("-h" | "--help") => HELP.to_owned(),
        Some("-V" | "--version") => format!("kea {}\n", env!("CARGO_PKG_VERSION")),
        _ => return Err(unknown(&first)),
    };
    match args.next() {
        None => Ok(Invocation::Say(say)),
        Some(extra) => Err(unknown(&extra)),
    }
}

fn worker(mut args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let (mut socket, mut state, mut project, mut machine) = (None, None, None, None);
    while let Some(option) = args.next() {
        let place = match option.to_str() {
            Some("-h" | "--help") => return Ok(Invocation::Say(WORKER_HELP.to_owned())),
            Some("--socket") => &mut socket,
            Some("--state") => &mut state,
            Some("--project") => &mut project,
            Some("--machine") => &mut machine,
            _ => return Err(unknown(&option)),
        };
        let value = (args.next()).ok_or(format!("'{}' needs a value", option.display()))?;
        if place.replace(value).is_some() {
            return Err(format!("'{}' is there twice", option.display()));
        }
    }
    let need = |value: Option<OsString>, option| value.ok_or(format!("'{option}' is missing"));
    let text = |value: OsString, option| {
        (value.into_string()).map_err(|_| format!("the value of '{option}' is not UTF-8"))
    };
    let machine = text(need(machine, "--machine")?, "--machine")?;
    Ok(Invocation::Worker(Config {
        socket: PathBuf::from(need(socket, "--socket")?),
        state: PathBuf::from(need(state, "--state")?),
        project: text(need(project, "--project")?, "--project")?,
        machine: MachineId::try_from(machine)?,
    }))
}

fn unknown(arg: &OsString) -> String {
    format!("unknown argument '{}'", arg.display())
}
