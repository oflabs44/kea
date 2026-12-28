//! `ssh` as the way to another machine: `ssh <address> kea connect`, with one end of a socket pair as
//! its input and output. So a connection reads and writes the same kind of socket as on this
//! machine. All about keys, hosts, and ways around is left to `ssh` and its own settings.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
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
/// - No shared login (`ControlMaster`) but [our own](SHARES): a dead one holds up each new connection.
/// - `ServerAlive`: only for an `ssh` that is left alone, when this process ended while the network was
///   gone. While it runs, the connection finds that out itself, and sooner.
/// - `StdinNull` and `SessionType`: a person can have set them for a host that only forwards ports. Then
///   nothing would reach `kea connect`, or it would not run. Both are as old as OpenSSH 8.7.
/// - The rest: nothing of a normal login, such as forwarded ports or keys, comes along.
const OPTIONS: [&str; 13] = [
    "-T",
    "-a",
    "-x",
    "-oBatchMode=yes",
    "-oConnectTimeout=10",
    "-oConnectionAttempts=1",
    "-oClearAllForwardings=yes",
    "-oPermitLocalCommand=no",
    "-oRemoteCommand=none",
    "-oStdinNull=no",
    "-oSessionType=default",
    "-oServerAliveInterval=5",
    "-oServerAliveCountMax=3",
];

/// One login for all connections that a server lends over one address. Each of them is used once, so without this
/// each use would need the key of the person again. The login stays for a minute after the last one, because the next
/// can begin a moment later.
const SHARES: [&str; 2] = ["-oControlMaster=auto", "-oControlPersist=60"];
const SHARES_NOT: [&str; 2] = ["-oControlMaster=no", "-oControlPath=none"];

/// The most bytes of the path of a shared login: macOS allows 104 for a socket, and `ssh` adds 17 while it makes one.
const LONGEST: usize = 86;

/// How long a shared login has to say that it takes no more.
const LEAVES: Duration = Duration::from_secs(1);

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
    /// The socket of the login that it shares, and the address.
    shares: Option<Box<(String, String)>>,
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
    /// `shares`: the socket of the login that it shares.
    pub fn start(
        machine: &Machine,
        address: &str,
        start: Start,
        shares: Option<PathBuf>,
    ) -> io::Result<(UnixStream, Ssh)> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let theirs = OwnedFd::from(theirs);
        let mut ssh = Command::new("ssh");
        ssh.args(OPTIONS);
        let shares = shares.map(|path| path.to_string_lossy().replace('%', "%%"));
        match &shares {
            Some(path) => ssh.args(SHARES).args(["-S", path]),
            None => ssh.args(SHARES_NOT),
        };
        // The end of the options.
        ssh.args(["--", address])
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
            shares: shares.map(|path| Box::new((path, address.to_owned()))),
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

    /// The login that it shares can be dead, and then each new `ssh` would wait in it. So the next one makes a new
    /// login. What still goes over this one goes on.
    pub async fn leave_login(&mut self) {
        if let Some(shares) = self.shares.take() {
            let (path, address) = *shares;
            let mut leaves = Command::new("ssh");
            leaves.args(["-S", &path, "-O", "stop", "--", &address]);
            leaves.stdin(Stdio::null()).stdout(Stdio::null());
            leaves.stderr(Stdio::null()).kill_on_drop(true);
            let _ = timeout(LEAVES, leaves.status()).await;
        }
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

/// The socket of the login that connections over this address share, in the folder of the profile, which nobody else can
/// open. `None`: its path would be too long, so each has its own login.
pub fn login(folder: &Path, address: &str) -> Option<PathBuf> {
    let mut hash = DefaultHasher::new();
    address.hash(&mut hash);
    let path = folder.join(format!("ssh-{:x}", hash.finish()));
    (path.as_os_str().len() <= LONGEST).then_some(path)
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
