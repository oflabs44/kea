//! The `kea` binary.

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

const HELP: &str = "\
Kea, an agentic developer environment.

Usage: kea <option>

Options:
  -h, --help     Show this help
  -V, --version  Show the version
";

/// What the arguments ask for.
enum Invocation {
    Help,
    Version,
}

fn main() -> ExitCode {
    let text = match parse(std::env::args_os().skip(1)) {
        Ok(Invocation::Help) => HELP.to_owned(),
        Ok(Invocation::Version) => format!("kea {}\n", env!("CARGO_PKG_VERSION")),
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
    let invocation = match first.to_str() {
        Some("-h" | "--help") => Invocation::Help,
        Some("-V" | "--version") => Invocation::Version,
        _ => return Err(unknown(&first)),
    };
    match args.next() {
        None => Ok(invocation),
        Some(extra) => Err(unknown(&extra)),
    }
}

fn unknown(arg: &OsString) -> String {
    format!("unknown argument '{}'", arg.display())
}
