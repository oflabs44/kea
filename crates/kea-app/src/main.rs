//! The window of Kea: a sidebar with the projects and their tabs, and the panes of one tab.

mod agent;
mod draw;
mod footer;
mod keys;
mod layout;
mod leader;
mod link;
mod order;
mod pane;
mod panel;
mod sidebar;
mod terminal;
mod theme;
#[cfg(feature = "timing")]
mod timing;
mod window;

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use kea_client::{PaneId, Profile};

const HELP: &str = "\
The window of Kea. The server must run.

Usage: kea-app [--profile <name>] [<pane>]

  <pane>            Shows the tab with this pane first. 'kea project show' says its number
                    (default: the first tab)

Options:
  --profile <name>  The Kea to connect to (default: KEA_PROFILE, else 'dev')
  -h, --help        Show this help

Ctrl+B shows what the next key does. Twice sends it to the program.
";

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1);
    #[cfg(all(feature = "timing", target_os = "macos"))]
    let args = timing::press::args(args);
    let (profile, pane) = match parse(args) {
        Ok(Some(asked)) => asked,
        // Not `print!`: it panics when the reader is gone.
        Ok(None) => {
            return ExitCode::from(std::io::stdout().write_all(HELP.as_bytes()).is_err() as u8);
        }
        Err(why) => {
            eprintln!("kea-app: {why}\nTry 'kea-app --help'.");
            return ExitCode::from(2);
        }
    };
    match window::run(profile, pane) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("kea-app: {why}");
            ExitCode::FAILURE
        }
    }
}

/// `None`: show the help.
fn parse(
    mut args: impl Iterator<Item = OsString>,
) -> Result<Option<(Profile, Option<PaneId>)>, String> {
    let (mut profile, mut pane) = (None, None);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--profile") => {
                profile = Some(args.next().ok_or("'--profile' needs a name")?);
            }
            Some(number) if pane.is_none() && number.parse::<u64>().is_ok() => {
                pane = number.parse().ok().map(PaneId);
            }
            _ => return Err(format!("'{}' is not the number of a pane", arg.display())),
        }
    }
    Ok(Some((Profile::choose(profile)?, pane)))
}
