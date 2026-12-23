//! The environment of the user's login shell, for every program. The server's own is the one of a
//! service, and the one of whoever asks can have what is meant only for them. Adapted from Kea v1
//! (`src/login_env.rs`, see `NOTICE.md`). It can hold secrets, so nothing here logs a value or puts
//! one in an error.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use kea_protocol::text::{Environment, Text};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::OnceCell;

use crate::{Begun, environment, sys};

/// Startup files can take their time, or wait for an answer that never comes.
const LIMIT: Duration = Duration::from_secs(5);
/// Far more than the system lets a program have.
const MOST: usize = 8 << 20;
/// Around the variables in the shell's output, so that what the startup files print does not mix
/// with them. The end too: a daemon that they start can keep the output open.
const BEGIN: &str = "__KEA_LOGIN_BEGIN__";
const END: &str = "__KEA_LOGIN_END__";
/// What the login shell runs. A plain `sh` does it, because startup files can change what the login
/// shell prints (`set -x`) and what a word means there. Both markers are in two parts, so that a
/// shell that prints this does not print them. No end when the variables are too large for a program.
const PRINT: &str = "/bin/sh -c 'printf %s%s __KEA_LOGIN_ BEGIN__; /usr/bin/env -0 && \
                     printf %s%s __KEA_LOGIN_ END__'";
/// Becomes the login shell, and leaves a process beside it that kills all of its group when the
/// input ends: when the server gives up, and also when somebody kills the server. A line says that
/// all is well.
const WATCHED: &str = "exec 3<&0 </dev/null
{ read -r said || kill -s KILL 0; } <&3 3<&- >/dev/null &
exec \"$0\" \"$@\" 3<&-";
/// They describe the shell itself, and not the user's environment.
const SKIP: [&[u8]; 4] = [b"PWD", b"OLDPWD", b"SHLVL", b"_"];
/// What a login starts with. The server can have the one of a project that somebody was in.
const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin:/sbin";

/// It is read once, when the server starts. Also a failure is kept, or each new pane could wait for
/// the limit.
#[derive(Default)]
pub struct Login(OnceCell<Found>);

pub enum Found {
    Login(Environment),
    /// The server's own, and why.
    Own(Environment, String),
}

impl Login {
    pub async fn get(&self, home: &Path, begun: Begun) -> &Environment {
        let read = async || {
            let own = environment::own(begun);
            match tokio::time::timeout(LIMIT, read(&own, home)).await {
                Ok(Ok(login)) => Found::Login(login),
                Ok(Err(why)) => Found::Own(own, why),
                Err(_) => Found::Own(own, "the login shell took more than 5 seconds".to_owned()),
            }
        };
        match self.0.get_or_init(read).await {
            Found::Login(env) | Found::Own(env, _) => env,
        }
    }

    pub fn found(&self) -> Option<&Found> {
        self.0.get()
    }
}

async fn read(own: &Environment, home: &Path) -> Result<Environment, String> {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", WATCHED]);
    command.arg(OsString::from(environment::shell(own)));
    command.args(["-l", "-i", "-c", PRINT]);
    let own = own.0.iter();
    let vars =
        own.map(|(name, value)| (OsString::from(name.clone()), OsString::from(value.clone())));
    command.env_clear().envs(vars);
    command.env("PATH", PATH).env("TERM", environment::TERM);
    command.current_dir(home);
    command.stdin(Stdio::piped()).stderr(Stdio::null());
    command.stdout(Stdio::piped());
    // Without a terminal: an interactive shell would take the one of `kea serve`.
    sys::lead_a_session(&mut command);
    let cannot = |e: io::Error| format!("cannot run the login shell: {e}");
    let mut shell = (tokio::process::Command::from(command).spawn()).map_err(cannot)?;
    // When this is dropped, the shell and all that it started are killed.
    let mut watch = shell.stdin.take().ok_or("the login shell has no input")?;
    let mut stdout = (shell.stdout.take()).ok_or("the login shell has no output")?;
    let mut said = Vec::new();
    let mut looked = 0;
    loop {
        if let Some(found) = parse(&said, looked)? {
            // What its startup files started stays. The shell itself can still hang at its end. It
            // is not collected yet, so its ID is still its own.
            let _ = shell.start_kill();
            let _ = watch.write_all(b"\n").await;
            return Ok(found);
        }
        if said.len() > MOST {
            return Err("the login shell says too much".to_owned());
        }
        looked = said.len();
        // Or others would wait for all of what is there to read.
        tokio::task::yield_now().await;
        if stdout.read_buf(&mut said).await.map_err(cannot)? == 0 {
            return Err("the login shell ended without its environment".to_owned());
        }
    }
}

/// The variables between the last two markers, or nothing when the end is not there yet. There is
/// none in the first `looked` bytes: to search them again each time would block the server.
fn parse(said: &[u8], looked: usize) -> Result<Option<Environment>, String> {
    let (begin, end) = (BEGIN.as_bytes(), END.as_bytes());
    // It can have come in two pieces.
    let from = looked.saturating_sub(end.len());
    let Some(at) = said[from..].windows(end.len()).position(|part| part == end) else {
        return Ok(None);
    };
    let before = &said[..from + at];
    let Some(at) = before.windows(begin.len()).rposition(|part| part == begin) else {
        return Err("the login shell says what makes no sense".to_owned());
    };
    let whole = &before[at + begin.len()..];
    let entries = whole.split(|byte| *byte == 0).filter_map(|entry| {
        let at = entry.iter().position(|byte| *byte == b'=')?;
        let (name, value) = (&entry[..at], &entry[at + 1..]);
        let text = |bytes: &[u8]| Text::from(OsString::from_vec(bytes.to_vec()));
        (at > 0 && !SKIP.contains(&name)).then(|| (text(name), text(value)))
    });
    let found = Environment(entries.collect());
    let is_path = |name: &Text| matches!(name, Text::Utf8(name) if name == "PATH");
    match found.0.iter().any(|(name, _)| is_path(name)) {
        true => Ok(Some(found)),
        false => Err("the environment of the login shell has no PATH".to_owned()),
    }
}
