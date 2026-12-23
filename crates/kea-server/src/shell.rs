//! When a shell is idle: the one place with this rule. Section 2 of the architecture has why, and
//! "Is the shell idle?" in `docs/protocol.md` has what the worker finds out.

use std::ffi::OsString;
use std::path::Path;

use kea_protocol::text::Text;
use kea_protocol::worker::Processes;

/// Shells that a person types into. One that is not here is never idle, so its pane is hidden and
/// not ended.
const SHELLS: [&str; 15] = [
    "ash", "bash", "csh", "dash", "elvish", "fish", "ksh", "ksh93", "mksh", "nu", "pwsh", "sh",
    "tcsh", "yash", "zsh",
];
/// The arguments of a shell that is still for typing.
const TYPED: [&str; 3] = ["-l", "-i", "--login"];

fn is_shell(name: &Text) -> bool {
    let name = OsString::from(name.clone());
    let name = Path::new(&name).file_name().and_then(|name| name.to_str());
    // A login shell can have a `-` in front.
    name.is_some_and(|name| SHELLS.contains(&name.strip_prefix('-').unwrap_or(name)))
}

/// Whether somebody types into this program. A shell that runs a script looks idle between two
/// commands, and closing its pane would end the script.
pub fn is_interactive(command: &Text, args: &[Text]) -> bool {
    let is_typed = |arg: &Text| matches!(arg, Text::Utf8(arg) if TYPED.contains(&arg.as_str()));
    is_shell(command) && args.iter().all(is_typed)
}

/// Whether nothing runs but the shell itself, which has this process, and it waits at its prompt.
/// What the shell does by itself, such as a loop or `read`, runs with the terminal in line mode. A
/// shell that does not edit its line stays in it, and is never idle.
pub fn is_idle(pid: u32, found: &Processes) -> bool {
    let [only] = &found.processes[..] else {
        return false;
    };
    // After `exec vim`, the same process is no shell any more.
    let waits = found.foreground == Some(pid) && found.line_mode == Some(false);
    waits && only.pid == pid && is_shell(&only.name)
}
