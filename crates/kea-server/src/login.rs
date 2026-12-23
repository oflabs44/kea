//! The environment of the user's login shell, for a program that nobody gives one: the server's own
//! is the one of a service. Adapted from Kea v1 (`src/login_env.rs`, see `NOTICE.md`). It can hold
//! secrets, so nothing here logs a value or puts one in an error.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use kea_protocol::text::{Environment, Text};
use tokio::io::AsyncReadExt;
use tokio::sync::OnceCell;

use crate::{environment, sys};

/// Startup files can take their time, or wait for an answer that never comes.
const LIMIT: Duration = Duration::from_secs(5);
/// Far more than the system lets a program have.
const MOST: usize = 8 << 20;
/// Around the variables in the shell's output, so that what the startup files print does not mix
/// with them. The end too: a daemon that they start can keep the output open.
const MARKER: &str = "__KEA_LOGIN_ENV__";
/// They describe the shell itself, and not the user's environment.
const SKIP: [&[u8]; 4] = [b"PWD", b"OLDPWD", b"SHLVL", b"_"];
/// What a login starts with. The server can have the one of a project that somebody was in.
const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin:/sbin";

/// It is read once, when something needs it first. Also a failure is kept, or each new pane could
/// wait for the limit.
#[derive(Default)]
pub struct Login(OnceCell<Found>);

pub enum Found {
    Login(Environment),
    /// The server's own, and why.
    Own(Environment, String),
}

impl Login {
    pub async fn get(&self, home: &Path) -> &Environment {
        let read = async || {
            let own = environment::own();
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

/// Ends the shell, and what it started, when this is dropped halfway.
struct Shell(Option<tokio::process::Child>);

impl Drop for Shell {
    fn drop(&mut self) {
        // It is not collected yet, so its ID is still its own.
        if let Some(id) = self.0.as_ref().and_then(tokio::process::Child::id) {
            sys::kill_group(id);
        }
    }
}

async fn read(own: &Environment, home: &Path) -> Result<Environment, String> {
    let mut command = Command::new(OsString::from(environment::shell(own)));
    let script = format!("printf %s {MARKER}; /usr/bin/env -0; printf %s {MARKER}");
    command.args(["-l", "-i", "-c", &script]);
    let own = own.0.iter();
    let vars =
        own.map(|(name, value)| (OsString::from(name.clone()), OsString::from(value.clone())));
    command.env_clear().envs(vars);
    command.env("PATH", PATH).env("TERM", environment::TERM);
    command.current_dir(home);
    command.stdin(Stdio::null()).stderr(Stdio::null());
    command.stdout(Stdio::piped());
    // Without a terminal: an interactive shell would take the one of `kea serve`.
    sys::lead_a_session(&mut command);
    let cannot = |e: io::Error| format!("cannot run the login shell: {e}");
    let mut child = (tokio::process::Command::from(command).spawn()).map_err(cannot)?;
    let stdout = child.stdout.take();
    let mut shell = Shell(Some(child));
    let mut stdout = stdout.ok_or("the login shell has no output")?;
    let mut said = Vec::new();
    loop {
        if let Some(found) = parse(&said) {
            // It ends by itself now, and what its startup files started stays.
            shell.0 = None;
            return Ok(found);
        }
        if said.len() > MOST {
            return Err("the login shell says too much".to_owned());
        }
        if stdout.read_buf(&mut said).await.map_err(cannot)? == 0 {
            return Err("the login shell ended without its environment".to_owned());
        }
    }
}

/// The variables between the two markers, or nothing when they are not there yet.
fn parse(said: &[u8]) -> Option<Environment> {
    let marker = MARKER.as_bytes();
    let find = |from: &[u8]| from.windows(marker.len()).position(|part| part == marker);
    let from = &said[find(said)? + marker.len()..];
    let whole = &from[..find(from)?];
    let entries = whole.split(|byte| *byte == 0).filter_map(|entry| {
        let at = entry.iter().position(|byte| *byte == b'=')?;
        let (name, value) = (&entry[..at], &entry[at + 1..]);
        let text = |bytes: &[u8]| Text::from(OsString::from_vec(bytes.to_vec()));
        (at > 0 && !SKIP.contains(&name)).then(|| (text(name), text(value)))
    });
    Some(Environment(entries.collect()))
}
