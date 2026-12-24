//! The window of Kea. For now it shows one pane that exists, and one can type in it.

mod draw;
mod keys;
mod pane;
mod theme;
#[cfg(feature = "timing")]
mod timing;
mod window;

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use kea_client::{PaneId, PaneName, Profile};

const HELP: &str = "\
Shows a terminal of Kea in a window. The server must run, and the pane must exist.

Usage: kea-app [--profile <name>] <pane>

  <pane>            The number of the pane, as 'kea pane list' says it

Options:
  --profile <name>  The Kea to connect to (default: KEA_PROFILE, else 'dev')
  -h, --help        Show this help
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
fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Option<(Profile, PaneName)>, String> {
    let (mut profile, mut pane) = (None, None);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--profile") => {
                profile = Some(args.next().ok_or("'--profile' needs a name")?);
            }
            Some(number) if pane.is_none() && number.parse::<u64>().is_ok() => {
                pane = number.parse().ok().map(|id| PaneName::Id(PaneId(id)));
            }
            _ => return Err(format!("'{}' is not the number of a pane", arg.display())),
        }
    }
    let pane = pane.ok_or("the number of a pane is missing")?;
    Ok(Some((Profile::choose(profile)?, pane)))
}
