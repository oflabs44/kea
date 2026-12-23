//! What a program in a pane gets as its environment. It can hold secrets, so nothing here logs a
//! value or puts one in an error.

use std::env;
use std::ffi::OsString;

use kea_protocol::state::{PaneId, WorkerId};
use kea_protocol::text::{Environment, Text};

use crate::registry::own_pane;
use crate::sys;

/// What Kea's terminals are.
pub const TERM: &str = "xterm-256color";

/// Whether a variable belongs to the terminal, multiplexer, or service that asked, and would tell
/// the new program that it runs there. Adapted from Kea v1 (`src/pty.rs`, see `NOTICE.md`), with
/// what systemd sets (`systemd.exec(5)`).
fn foreign(name: &str) -> bool {
    const PREFIXES: [&str; 9] = [
        "KEA_", "REX_", "HERDR_", "ZELLIJ", "KITTY_", "WEZTERM_", "GHOSTTY_", "KONSOLE_", "VSCODE_",
    ];
    // Whole names where a person can have one that begins the same, such as `LISTEN_PORT`.
    const NAMES: [&str; 48] = [
        "TERM",
        "COLORTERM",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "TERM_SESSION_ID",
        "TERMINFO",
        "TERMINFO_DIRS",
        "ITERM_SESSION_ID",
        "ALACRITTY_WINDOW_ID",
        "VTE_VERSION",
        "WINDOWID",
        "WT_SESSION",
        "WT_PROFILE_ID",
        "TMUX",
        "TMUX_PANE",
        "STY",
        "NVIM",
        "NVIM_LISTEN_ADDRESS",
        "VIM_TERMINAL",
        "COLUMNS",
        "LINES",
        "INVOCATION_ID",
        "DEBUG_INVOCATION",
        "JOURNAL_STREAM",
        "MAINPID",
        "MAINPIDFDID",
        "MANAGERPID",
        "MANAGERPIDFDID",
        "NOTIFY_SOCKET",
        "SYSTEMD_EXEC_PID",
        "LISTEN_FDS",
        "LISTEN_FDNAMES",
        "LISTEN_PID",
        "LISTEN_PIDFDID",
        "WATCHDOG_PID",
        "WATCHDOG_USEC",
        "CREDENTIALS_DIRECTORY",
        "STATE_DIRECTORY",
        "RUNTIME_DIRECTORY",
        "CACHE_DIRECTORY",
        "LOGS_DIRECTORY",
        "CONFIGURATION_DIRECTORY",
        "MEMORY_PRESSURE_WATCH",
        "MEMORY_PRESSURE_WRITE",
        "CPU_PRESSURE_WATCH",
        "CPU_PRESSURE_WRITE",
        "IO_PRESSURE_WATCH",
        "IO_PRESSURE_WRITE",
    ];
    PREFIXES.iter().any(|prefix| name.starts_with(prefix)) || NAMES.contains(&name)
}

/// The one of this server, without what belongs to its terminal or service.
pub fn own() -> Environment {
    let own = env::vars_os().map(|(name, value)| (name.into(), value.into()));
    Environment(own.filter(|(name, _)| !is_foreign(name)).collect())
}

/// What somebody gave on purpose takes the place of what has the same name. The last one counts.
pub fn with(base: &Environment, given: Environment) -> Environment {
    let mut all = base.0.clone();
    for (name, value) in given.0 {
        all.retain(|(old, _)| *old != name);
        all.push((name, value));
    }
    Environment(all)
}

fn is_foreign(name: &Text) -> bool {
    matches!(name, Text::Utf8(name) if foreign(name))
}

pub fn for_pane(base: &Environment, profile: &str, pane: PaneId, worker: &WorkerId) -> Environment {
    let ours = [
        ("TERM", TERM.to_owned()),
        ("COLORTERM", "truecolor".to_owned()),
        ("TERM_PROGRAM", "kea".to_owned()),
        ("KEA_PROFILE", profile.to_owned()),
        ("KEA_PANE", own_pane(pane, worker)),
    ];
    let ours = ours.map(|(name, value)| (Text::Utf8(name.to_owned()), Text::Utf8(value)));
    let kept = base.0.iter().filter(|(name, _)| !is_foreign(name)).cloned();
    Environment(kept.chain(ours).collect())
}

/// The shell of the user: `SHELL`, or else the one in the user's record.
pub fn shell(base: &Environment) -> Text {
    let is_shell = |name: &Text| matches!(name, Text::Utf8(name) if name == "SHELL");
    let set = (base.0.iter()).find(|(name, value)| is_shell(name) && !is_empty(value));
    match set {
        Some((_, shell)) => shell.clone(),
        None => sys::login_shell()
            .unwrap_or_else(|| "/bin/sh".into())
            .into(),
    }
}

fn is_empty(text: &Text) -> bool {
    OsString::from(text.clone()).is_empty()
}
