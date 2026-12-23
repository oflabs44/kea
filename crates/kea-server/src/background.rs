//! Starts a server that goes on without whoever needs it: a command, and later the app.
//!
//! The lock around the start is tmux's idea (`client.c`): the first one starts the server, and the
//! others wait for the lock and find it. The server's own lock still decides, such as against a
//! `kea serve` at the same moment.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use tokio::net::UnixStream;
use tokio::time::{Instant, sleep, timeout_at};

use crate::launch::{self, Launch, Way, What};
use crate::{Begun, Config, file, is_locked, private_folder};

/// How long all of it may take, also the wait for somebody else who starts it.
const LIMIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(10);

const LOCK: &str = "starting";
const LOG: &str = "server.log";
/// How much of the log is told.
const LINES: usize = 5;

/// What the server needs to find its folder, the user's shell, and the system's tools. Everything
/// else of whoever starts it is not its business: it lives longer.
const ENV: [&str; 10] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "LANG",
    "TMPDIR",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
];

/// What was there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Started,
    /// Somebody else started it.
    RunsAlready,
    /// It ended at once and had nothing to say, as when somebody stops it.
    Ended,
}

/// Makes sure that a server listens. An error is for a person.
pub async fn start(config: &Config) -> Result<Outcome, String> {
    let until = Instant::now() + LIMIT;
    let folder = &config.folder;
    let socket = folder.join("socket");
    private_folder(folder).map_err(|e| e.to_string())?;
    // It is free again when this is done, or when this process is killed.
    let _lock = take(&folder.join(LOCK), until).await?;
    if listens(&socket).await {
        return Ok(Outcome::RunsAlready);
    }
    let way = launch::way().await?;
    let begun = match way {
        Way::Systemd => Begun::Systemd,
        Way::Launchd => Begun::Launchd,
        Way::Session { .. } => Begun::Session,
    };
    let random = file::random().map_err(|e| e.to_string())?;
    let log = folder.join(LOG);
    let launch = Launch {
        binary: config.binary.as_os_str(),
        args: &[
            "serve".as_ref(),
            "--profile".as_ref(),
            config.profile.as_ref(),
            "--begun".as_ref(),
            begun.name().as_ref(),
        ],
        profile: &config.profile,
        folder,
        what: What::Server,
        // Not the same each time: systemd can still be ending the one before.
        id: &random[..8],
        env: &ENV,
        errors: log.clone(),
    };
    let started = launch.start(way).await?;
    let comes = async {
        while !listens(&socket).await {
            sleep(PAUSE).await;
        }
    };
    let first = async {
        tokio::select! {
            () = comes => Some(Outcome::Started),
            () = started.over() => comes_from_another(folder, &socket).await,
        }
    };
    let why = match timeout_at(until, first).await {
        Ok(Some(outcome)) => return Ok(outcome),
        Ok(None) => match said(&log) {
            Some(said) => said,
            None => return Ok(Outcome::Ended),
        },
        Err(_) => format!(
            "it does not listen after {} seconds. {}",
            LIMIT.as_secs(),
            said(&log).unwrap_or_else(|| "It said nothing".to_owned())
        ),
    };
    Err(format!(
        "{}\nIts output is in {}",
        why.trim(),
        log.display()
    ))
}

/// Whether another server listens in the end: a `kea serve`, or one that somebody started and did
/// not wait for. As long as it has the lock of the folder, it can still come.
async fn comes_from_another(folder: &Path, socket: &Path) -> Option<Outcome> {
    loop {
        // First, or one that begins to listen in between is not seen.
        let is_there = is_locked(folder);
        if listens(socket).await {
            return Some(Outcome::RunsAlready);
        }
        if !is_there {
            return None;
        }
        sleep(PAUSE).await;
    }
}

async fn listens(socket: &Path) -> bool {
    UnixStream::connect(socket).await.is_ok()
}

async fn take(path: &Path, until: Instant) -> Result<File, String> {
    let mut open = OpenOptions::new();
    let file = (open.write(true).create(true).truncate(false))
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("cannot make {}: {e}", path.display()))?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::Error(e)) => return Err(format!("{}: {e}", path.display())),
            Err(TryLockError::WouldBlock) if Instant::now() < until => sleep(PAUSE).await,
            Err(TryLockError::WouldBlock) => {
                return Err("another command starts it, and it does not listen yet".to_owned());
            }
        }
    }
}

/// The last lines of its output, if there is any.
fn said(log: &Path) -> Option<String> {
    let read = fs::read(log).or_else(|e| match e.kind() {
        io::ErrorKind::NotFound => Ok(Vec::new()),
        _ => Err(e),
    });
    let text = match read {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => return Some(format!("cannot read its output: {e}")),
    };
    let lines: Vec<_> = text.lines().collect();
    (!lines.is_empty()).then(|| lines[lines.len().saturating_sub(LINES)..].join("\n"))
}
