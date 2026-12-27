//! `ssh` as the way to another machine: `ssh <address> kea connect`, with one end of a socket pair as
//! its input and output. So a connection reads and writes the same kind of socket as on this
//! machine. All about keys, hosts, and ways around is left to `ssh` and its own settings.

use std::io;
use std::os::fd::OwnedFd;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::time::timeout;

use crate::machine::{Machine, Start};

/// What `ssh` does in every case, whatever the settings of the person say.
///
/// - `BatchMode`: it never asks. A question inside another program would wait for ever.
/// - No shared connection (`ControlMaster`): after a sleep, a dead one would hold up each new one.
/// - `ServerAlive`: only for an `ssh` that is left alone, when this process ended while the network was
///   gone. While it runs, the connection finds that out itself, and sooner.
/// - `StdinNull` and `SessionType`: a person can have set them for a host that only forwards ports. Then
///   nothing would reach `kea connect`, or it would not run. Both are as old as OpenSSH 8.7.
/// - The rest: nothing of a normal login, such as forwarded ports or keys, comes along.
const OPTIONS: [&str; 16] = [
    "-T",
    "-a",
    "-x",
    "-oBatchMode=yes",
    "-oConnectTimeout=10",
    "-oConnectionAttempts=1",
    "-oControlMaster=no",
    "-oControlPath=none",
    "-oClearAllForwardings=yes",
    "-oPermitLocalCommand=no",
    "-oRemoteCommand=none",
    "-oStdinNull=no",
    "-oSessionType=default",
    "-oServerAliveInterval=5",
    "-oServerAliveCountMax=3",
    // The end of the options. The address comes next.
    "--",
];

/// The exit code of a shell that did not find a program.
const NOT_FOUND: i32 = 127;
/// What `ssh` itself ends with when it could not do it.
const SSH_FAILED: i32 = 255;
/// `kea`: wrong usage, and no server.
const USAGE: i32 = 2;
const NO_SERVER: i32 = 3;

/// The most of its error output that is kept: the end.
const MOST_SAID: usize = 4 << 10;

/// Where a far `kea` is looked for when it is not on the PATH: a command over SSH gets a short one.
const PLACES: &str = "$HOME/.local/bin:$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Nothing went over it yet, so it is ended when nobody wants it any more.
    Begins,
    /// It can have something that the far side did not get yet, such as the last keys. It ends by itself
    /// when its input does.
    Works,
}

pub struct Ssh {
    child: Child,
    phase: Phase,
    start: Start,
    said: Arc<Mutex<Vec<u8>>>,
}

/// Why nothing came.
pub enum Failed {
    /// `kea connect` found no server.
    NoServer,
    /// `ssh` reached the machine and was not let in.
    SignIn(String),
    Other(String),
}

impl Ssh {
    pub fn start(machine: &Machine, address: &str, start: Start) -> io::Result<(UnixStream, Ssh)> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let theirs = OwnedFd::from(theirs);
        let mut ssh = Command::new("ssh");
        ssh.args(OPTIONS)
            .arg(address)
            .arg(command(machine, start))
            .stdin(theirs.try_clone()?)
            .stdout(theirs)
            .stderr(Stdio::piped());
        if let Some(agent) = &machine.agent {
            ssh.env("SSH_AUTH_SOCK", agent);
        }
        let mut child = ssh.spawn()?;
        // With it goes the last copy of their end in this process.
        drop(ssh);
        let said = Arc::new(Mutex::new(Vec::new()));
        if let Some(mut errors) = child.stderr.take() {
            let said = said.clone();
            // Until it ends, or it would wait for a place to write.
            tokio::spawn(async move {
                let mut bytes = [0; 1024];
                while let Ok(len @ 1..) = errors.read(&mut bytes).await {
                    let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
                    said.extend(&bytes[..len]);
                    let extra = said.len().saturating_sub(MOST_SAID);
                    said.drain(..extra);
                }
            });
        }
        let phase = Phase::Begins;
        let ssh = Ssh {
            child,
            phase,
            start,
            said,
        };
        Ok((UnixStream::from_std(ours)?, ssh))
    }

    /// The other side said hello.
    pub fn works(&mut self) {
        self.phase = Phase::Works;
    }

    /// Nothing comes over it any more, also when it does not know that yet.
    pub fn give_up(&mut self) {
        let _ = self.child.start_kill();
    }

    /// What it said on its error output.
    pub fn said(&self) -> String {
        let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&said).trim().to_owned()
    }

    /// How it ended, when it does that now.
    pub async fn ended(&mut self) -> Option<ExitStatus> {
        let ended = timeout(Duration::from_millis(500), self.child.wait()).await;
        // Its last words can still be in the pipe.
        tokio::time::sleep(Duration::from_millis(5)).await;
        ended.ok()?.ok()
    }

    /// Why it ended before the far server said hello. `noise`: what came in the place of that.
    pub async fn failed(&mut self, address: &str, noise: &[u8]) -> Failed {
        let code = self.ended().await.map(|status| status.code());
        let said = self.said();
        let noise = String::from_utf8_lossy(noise).trim().to_owned();
        let all = [said.as_str(), noise.as_str()];
        let all: Vec<_> = all.into_iter().filter(|text| !text.is_empty()).collect();
        let all = match all.is_empty() {
            true => "it said nothing".to_owned(),
            false => all.join("\n"),
        };
        // Only the words of `ssh` itself: a network that says no has no bracket after it.
        let refused = ["Permission denied (", "Too many authentication failures"];
        if code == Some(Some(SSH_FAILED)) && refused.iter().any(|words| said.contains(words)) {
            return Failed::SignIn(all);
        }
        Failed::Other(match code {
            // `ssh` can have said something too, such as a warning.
            Some(Some(NO_SERVER)) if self.start == Start::Never => return Failed::NoServer,
            Some(Some(NO_SERVER)) => said,
            Some(Some(NOT_FOUND)) => format!(
                "no 'kea' was found there. Set 'kea' of this machine in the settings to its path. \
                 {all}"
            ),
            Some(Some(USAGE)) => {
                format!("the 'kea' there does not know 'kea connect', so it must be updated: {all}")
            }
            Some(Some(SSH_FAILED)) if said.contains("Host key verification failed") => {
                format!("{all}\nRun `ssh {address}` once yourself.")
            }
            Some(Some(SSH_FAILED)) => all,
            Some(Some(code)) => format!("it ended with code {code}: {all}"),
            Some(None) => format!("ssh was ended by a signal: {all}"),
            None => format!("it closed the connection: {all}"),
        })
    }
}

impl Drop for Ssh {
    fn drop(&mut self) {
        if self.phase == Phase::Begins {
            self.give_up();
        }
    }
}

/// What the login shell of the person runs there. It can be any shell, so this is only what bash, zsh,
/// fish, and tcsh read in the same way: one text in single quotes, with none in it, and no `\` or
/// `!`. The settings and the profile were checked for such characters.
fn command(machine: &Machine, start: Start) -> String {
    let find = match &machine.kea {
        // Without quotes, or `~` would mean nothing.
        Some(path) => {
            format!("k={path}; [ -x \"$k\" ] || {{ echo \"$k is no program\" >&2; exit 127; }}")
        }
        None => format!(
            "k=$(PATH=\"$PATH:{PLACES}\"; command -v kea) || \
             {{ echo \"It is not in $PATH:{PLACES}\" >&2; exit 127; }}"
        ),
    };
    let no_start = match start {
        Start::Never => " --no-start",
        Start::IfNone => "",
    };
    let profile = machine.profile.name();
    format!("exec sh -c '{find}; exec \"$k\" connect --profile {profile}{no_start}'")
}
