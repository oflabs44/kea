//! What a program in a pane gets as its environment. It can hold secrets, so nothing here logs a
//! value or puts one in an error.

use std::env;
use std::ffi::OsString;

use kea_protocol::state::{PaneId, WorkerId};
use kea_protocol::text::{Environment, Text};

use crate::registry::own_pane;
use crate::sys;

/// Whether a variable belongs to the terminal, multiplexer, or service that asked, and would tell
/// the new program that it runs there. Adapted from Kea v1 (`src/pty.rs`, see `NOTICE.md`), with
/// what systemd sets (`systemd.exec(5)`).
fn foreign(name: &str) -> bool {
    const PREFIXES: [&str; 7] = [
        "KEA_", "REX_", "HERDR_", "ZELLIJ", "KITTY_", "WEZTERM_", "GHOSTTY_",
    ];
    const NAMES: [&str; 20] = [
        "TERM",
        "COLORTERM",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "TERM_SESSION_ID",
        "TERMINFO",
        "ITERM_SESSION_ID",
        "ALACRITTY_WINDOW_ID",
        "TMUX",
        "TMUX_PANE",
        "COLUMNS",
        "LINES",
        "INVOCATION_ID",
        "JOURNAL_STREAM",
        "MANAGERPID",
        "MANAGERPIDFDID",
        "NOTIFY_SOCKET",
        "SYSTEMD_EXEC_PID",
        "MEMORY_PRESSURE_WATCH",
        "MEMORY_PRESSURE_WRITE",
    ];
    PREFIXES.iter().any(|prefix| name.starts_with(prefix)) || NAMES.contains(&name)
}

/// The one of whoever asks, or else the one of this server.
pub fn base(given: Option<Environment>) -> Environment {
    given.unwrap_or_else(|| {
        let own = env::vars_os().map(|(name, value)| (name.into(), value.into()));
        Environment(own.collect())
    })
}

pub fn for_pane(base: &Environment, profile: &str, pane: PaneId, worker: &WorkerId) -> Environment {
    let is_foreign = |name: &Text| matches!(name, Text::Utf8(name) if foreign(name));
    let ours = [
        ("TERM", "xterm-256color".to_owned()),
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
