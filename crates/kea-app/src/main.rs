//! The window of Kea: a sidebar with the machines, their projects and their tabs, and the panes of one tab.

mod about;
mod agent;
mod bottom;
mod button;
mod call;
mod choice;
mod clock;
mod closing;
mod command;
mod comment;
mod copied;
mod draw;
mod earlier;
mod editor;
mod files;
mod folders;
mod follow;
mod footer;
mod gallery;
mod glide;
mod ground;
mod had;
mod image;
mod keys;
mod kinds;
mod layout;
mod leader;
mod link;
mod links;
mod logos;
mod machine;
mod naming;
mod needs;
mod new_project;
mod notices;
mod order;
mod page;
mod pane;
mod panel;
mod plugin_page;
mod running;
mod scrollbar;
mod search;
mod select;
mod shortcuts;
mod sidebar;
mod tasks;
mod team;
mod terminal;
mod theme;
#[cfg(feature = "timing")]
mod timing;
mod tools;
mod view;
mod window;

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use kea_client::{PaneId, Profile};

const HELP: &str = "\
The window of Kea, with this machine and those of the settings. It starts the server of this machine with the
'kea' beside it, if none runs. Those of other machines must run.

Usage: kea-app [--profile <name>] [--on <machine>] [<pane>]

  <pane>            Shows the tab with this pane first. 'kea project show' says its number
                    (default: the first tab)

Options:
  --profile <name>  The Kea to connect to (default: KEA_PROFILE, else 'main')
  --on <machine>    <pane> is on this machine of the settings
  -h, --help        Show this help

The keys are yours: 'keys.toml' in the folder of the profile's settings, such as ~/.config/kea-main.
Fonts, sizes, the cursor, and more are in 'settings.toml' there: see 'kea settings --help'.
The window writes that file when it is not there. A change works when you save it.
";

fn main() -> ExitCode {
    // For the server: `kea plugin load` runs the check, and `kea pane capture` both.
    let says = match std::env::args_os().nth(1) {
        Some(arg) if arg == "--run-view" => return view::run(),
        Some(arg) if arg == "--check-view" => {
            // With less room than the window has, so that what is too deep ends here and not there.
            let checks = std::thread::Builder::new().stack_size(4 << 20);
            let says = checks.spawn(view::check).map(|check| check.join());
            let Ok(Ok(says)) = says else {
                return ExitCode::FAILURE;
            };
            Some(says)
        }
        Some(arg) if arg == "--picture-view" => Some(view::still()),
        _ => None,
    };
    if let Some(says) = says {
        return ExitCode::from(std::io::stdout().write_all(says.as_bytes()).is_err() as u8);
    }
    let args = std::env::args_os().skip(1);
    #[cfg(feature = "timing")]
    let args = timing::press::args(args);
    let (profile, machine, pane) = match parse(args) {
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
    match window::run(profile, machine.as_deref(), pane) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("kea-app: {why}");
            ExitCode::FAILURE
        }
    }
}

/// The profile, the machine of the pane, and the pane.
type Asked = (Profile, Option<String>, Option<PaneId>);

/// `None`: show the help.
fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Option<Asked>, String> {
    let (mut profile, mut machine, mut pane) = (None, None, None);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--profile") => {
                profile = Some(args.next().ok_or("'--profile' needs a name")?);
            }
            Some("--on") => {
                let name = args.next().ok_or("'--on' needs the name of a machine")?;
                machine = Some(name.to_string_lossy().into_owned());
            }
            Some(number) if pane.is_none() && number.parse::<u64>().is_ok() => {
                pane = number.parse().ok().map(PaneId);
            }
            _ => return Err(format!("'{}' is not the number of a pane", arg.display())),
        }
    }
    if machine.is_some() && pane.is_none() {
        return Err("'--on' needs the number of a pane".to_owned());
    }
    Ok(Some((Profile::choose(profile)?, machine, pane)))
}
