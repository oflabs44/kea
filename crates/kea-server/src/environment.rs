//! What a program in a pane gets as its environment. It can hold secrets, so nothing here logs a
//! value or puts one in an error.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kea_protocol::state::{PaneId, WorkerId};
use kea_protocol::text::{Environment, Text};

use crate::registry::own_pane;
use crate::start::Starter;
use crate::{Begun, resume, sys};

/// What a server needs to find its folder, the user's shell, and the system's tools. Everything
/// else of whoever starts it is not its business: it lives longer.
pub const NEEDED: [&str; 11] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "LANG",
    "TMPDIR",
    "XDG_STATE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
];

/// What Kea's terminals are.
pub const TERM: &str = "xterm-256color";

/// Claude Code asks the terminal if it can show images only when no hook is active. With this it knows. Tried with
/// 2.1.356. Not for Neovim, whose terminal shows none.
const CLAUDE_IMAGES: &str = "CLAUDE_CODE_FORCE_TERMINAL_IMAGES";

/// Without it, one `←` at an empty prompt moves the conversation of a Claude Code to a service that all panes share. Its
/// messages do not find it there, and Kea takes it for the agent of the pane that started the service. Tried with
/// 2.1.356. What the person gives wins.
const CLAUDE_STAYS: &str = "CLAUDE_CODE_DISABLE_AGENT_VIEW";

/// Whether a variable belongs to the terminal, multiplexer, or service that asked, and would tell
/// the new program that it runs there. Adapted from Kea v1 (`src/pty.rs`, see `NOTICE.md`), with
/// what systemd sets (`systemd.exec(5)`).
fn foreign(name: &str) -> bool {
    const PREFIXES: [&str; 9] = [
        "KEA_", "REX_", "HERDR_", "ZELLIJ", "KITTY_", "WEZTERM_", "GHOSTTY_", "KONSOLE_", "VSCODE_",
    ];
    // Whole names where a person can have one that begins the same, such as `LISTEN_PORT`.
    const NAMES: [&str; 51] = [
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
        CLAUDE_IMAGES,
        "WINDOWID",
        "WT_SESSION",
        "WT_PROFILE_ID",
        // Another editor that Claude Code would connect to.
        kea_claude::VARIABLE,
        resume::TOKEN,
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

/// What the login shell starts from: the one of this server, without what belongs to its terminal
/// or service. A `kea serve` by hand has all of the shell that ran it, such as the keys of an agent.
/// Only what a server that starts by itself gets from there counts.
pub fn own(begun: Begun) -> Environment {
    let own = env::vars_os().filter(|(name, _)| match begun {
        Begun::ByHand => NEEDED.iter().any(|needed| name == needed),
        Begun::Systemd | Begun::Launchd | Begun::Session => true,
    });
    let own = own.map(|(name, value)| (name.into(), value.into()));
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

/// Each variable that `whole` has and `given` has not, or not with this value: its name, what `given` has, and what
/// `whole` has.
pub fn news(given: &Environment, whole: &Environment) -> Vec<(Text, Option<Text>, Text)> {
    let had = |name: &Text| {
        let mut all = given.0.iter().rev();
        all.find(|(old, _)| old == name).map(|(_, value)| value)
    };
    let all = whole
        .0
        .iter()
        .filter(|(name, value)| had(name) != Some(value));
    all.map(|(name, value)| (name.clone(), had(name).cloned(), value.clone()))
        .collect()
}

fn is_foreign(name: &Text) -> bool {
    matches!(name, Text::Utf8(name) if foreign(name))
}

/// The first name that nobody can give, because it belongs to the pane's terminal or to Kea.
/// Silence would let somebody believe that the program has it.
pub fn not_to_give(given: &Environment) -> Option<&str> {
    given.0.iter().find_map(|(name, _)| match name {
        Text::Utf8(name) if foreign(name) => Some(name.as_str()),
        _ => None,
    })
}

/// Says which variables of the person no program gets, for the same reason. `all`: `base` with them.
pub fn not_given(base: &Environment, all: &Environment) -> Option<String> {
    let new = all.0.iter().filter(|new| !base.0.contains(new));
    let names: Vec<_> = new
        .filter_map(|(name, _)| match name {
            Text::Utf8(name) if foreign(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "the settings cannot set what belongs to the terminal or to Kea: {}",
            names.join(", ")
        )
    })
}

pub fn for_pane(
    base: &Environment,
    starter: &Starter,
    pane: PaneId,
    worker: &WorkerId,
    claude: Option<u16>,
) -> Environment {
    let own = Text::Utf8(own_pane(pane, worker));
    let stays = (
        Text::Utf8(CLAUDE_STAYS.to_owned()),
        Text::Utf8("1".to_owned()),
    );
    let mut all = with(&Environment(vec![stays]), for_program(base, starter));
    all.0.push((Text::Utf8("KEA_PANE".to_owned()), own));
    let images = Text::Utf8(CLAUDE_IMAGES.to_owned());
    all.0.push((images, Text::Utf8("1".to_owned())));
    if let Some(port) = claude {
        let name = Text::Utf8(kea_claude::VARIABLE.to_owned());
        all.0.push((name, Text::Utf8(port.to_string())));
    }
    all
}

/// Puts folders behind those that a list, such as `PATH`, has already.
pub fn add_folders(env: &mut Environment, list: &str, folders: Vec<PathBuf>) {
    if folders.is_empty() {
        return;
    }
    let is_it = |(name, _): &(Text, Text)| matches!(name, Text::Utf8(name) if name == list);
    let old = env.0.iter().find(|one| is_it(one));
    let old = old.map_or(OsString::new(), |(_, value)| value.clone().into());
    let old = env::split_paths(&old).filter(|folder| !folder.as_os_str().is_empty());
    // A folder with a `:` in its name cannot be there.
    if let Ok(new) = env::join_paths(old.chain(folders)) {
        env.0.retain(|one| !is_it(one));
        env.0.push((Text::Utf8(list.to_owned()), new.into()));
    }
}

/// Several panes can share one Neovim, so it has no pane of its own. Its setup, data, state, and cache
/// are apart from those of the terminal's Neovim, in the folders of the profile (`Profile` in
/// `kea-client` names them the same).
pub fn for_editor(base: &Environment, starter: &Starter) -> Environment {
    let name = Text::Utf8("NVIM_APPNAME".to_owned());
    let folder = Text::Utf8(format!("kea-{}/nvim", starter.profile));
    let own = Environment(vec![(name, folder)]);
    with(&for_program(base, starter), own)
}

/// What every program gets, in a terminal, as an editor, and for a plugin.
pub fn for_program(base: &Environment, starter: &Starter) -> Environment {
    let ours = [
        ("TERM", TERM.to_owned()),
        ("COLORTERM", "truecolor".to_owned()),
        ("TERM_PROGRAM", "kea".to_owned()),
        ("KEA_PROFILE", starter.profile.clone()),
        // No person started it, also without a pane: 'kea --on' says so to the other machine.
        ("KEA_STARTED", "1".to_owned()),
    ];
    let ours = ours.map(|(name, value)| (Text::Utf8(name.to_owned()), Text::Utf8(value)));
    let kept = base.0.iter().filter(|(name, _)| !is_foreign(name)).cloned();
    let mut all: Vec<_> = kept.chain(ours).collect();
    own_kea(&mut all, &starter.kea());
    Environment(all)
}

/// Tells a program which `kea` belongs to its server, and lets a plain `kea` find it. A shell's startup
/// files can still put another folder first, so `KEA_BIN` is the sure way. `KEA_GUIDE`
/// is for any agent that looks at its environment.
fn own_kea(all: &mut Vec<(Text, Text)>, kea: &Path) {
    let is_path = |name: &Text| matches!(name, Text::Utf8(name) if name == "PATH");
    if let Some((_, path)) = all.iter_mut().find(|(name, _)| is_path(name)) {
        let old = OsString::from(path.clone());
        let folders = kea.parent().map(Path::to_owned).into_iter();
        // A folder with a `:` in its name cannot be there.
        if let Ok(new) = env::join_paths(folders.chain(env::split_paths(&old))) {
            *path = new.into();
        }
    }
    let guide = format!("{} guide", quoted(&kea.to_string_lossy()));
    all.push((Text::Utf8("KEA_GUIDE".to_owned()), Text::Utf8(guide)));
    let kea = kea.as_os_str().to_owned();
    all.push((Text::Utf8("KEA_BIN".to_owned()), kea.into()));
}

/// As one word for a shell.
pub fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    match !word.is_empty() && word.chars().all(plain) {
        true => word.to_owned(),
        false => format!("'{}'", word.replace('\'', r"'\''")),
    }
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
