//! Starts a process that must not end with the one that starts it: a worker, or a server that a
//! command needs. This is the one place that knows the ways. Decision 4 has what was tried.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use crate::{launchd, sys};

/// How long the user manager or launchd has. It answers in some ms, but on a Mac with far too much to
/// do, 5 seconds were not enough. Nothing is asked twice: a second try would wait in the same queue,
/// and launchd refuses a job that it took at the first one.
pub const MANAGER: Duration = Duration::from_secs(15);
/// The pause between two questions about a unit that does not listen yet.
const LOOK: Duration = Duration::from_millis(200);
/// The first systemd with `ExitType=cgroup`.
const OLDEST: u32 = 250;
/// The first systemd that can leave `$NAME` in an argument alone.
const VERBATIM: u32 = 254;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// The user's systemd starts it, as a service of its own.
    Systemd,
    /// The launchd of the user at the screen starts it, with a job that runs once.
    Launchd,
    /// This process starts it, as a child in a session of its own.
    Session {
        /// Why none of the others, for a person.
        why: &'static str,
    },
}

const NO_SYSTEMD: Way = Way::Session {
    why: "this user has no systemd",
};
const OLD_SYSTEMD: Way = Way::Session {
    why: "the systemd of this user is older than version 250",
};
/// No app owns the group of whoever starts it then, such as a connection over SSH.
const NO_SCREEN: Way = Way::Session {
    why: "nobody is logged in at the screen of this Mac as this user",
};

/// What the system does with the user's services at the last logout.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lingering {
    /// They go on.
    On,
    /// They end.
    Off,
    /// Nothing here is a service.
    NotNeeded,
    /// The system does not say.
    Unknown,
}

pub struct Launch<'a> {
    pub binary: &'a OsStr,
    pub args: &'a [&'a OsStr],
    pub profile: &'a str,
    /// The folder of the profile.
    pub folder: &'a Path,
    pub what: What,
    /// It makes the name of the service. No other start may have it, also none that ended.
    pub id: &'a str,
    /// The variables of this process that it gets too. It gets no others from here, because they
    /// can hold secrets.
    pub env: &'a [&'a str],
    /// The file for its error output, new each time.
    pub errors: PathBuf,
}

#[derive(Clone, Copy)]
pub enum What {
    Server,
    Worker,
}

/// What was just started, to know at once when it ends before it listens.
pub enum Started {
    Unit(String),
    /// Its error file, which it has locked.
    Job(File),
    Child(tokio::process::Child),
}

/// Asked at each start, because a user manager can come and go. When there is one, and it does not
/// work, that is an error: a child would be in the unit of this process, and end with it.
pub async fn way() -> Result<Way, String> {
    if cfg!(target_os = "macos") {
        return Ok(match launchd::has_screen().await? {
            true => Way::Launchd,
            false => NO_SCREEN,
        });
    }
    Ok(match version().await? {
        Some(version) if version >= OLDEST => Way::Systemd,
        Some(_) => OLD_SYSTEMD,
        None => NO_SYSTEMD,
    })
}

/// The version of the user's systemd. `None`: no systemd, or none for this user.
async fn version() -> Result<Option<u32>, String> {
    let mut ask = Command::new("systemctl");
    ask.args(["--user", "show", "-P", "Version"]);
    let version = match output(ask).await {
        Ok(out) if out.status.success() => out.stdout,
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            return Err("the user's systemd does not answer".to_owned());
        }
        Ok(_) | Err(_) => return Ok(None),
    };
    // Such as `262.2-1-arch`.
    let version = String::from_utf8_lossy(&version);
    let digits: String = version.chars().take_while(char::is_ascii_digit).collect();
    Ok(digits.parse().ok())
}

/// Kea only reads this, and never changes it.
pub async fn lingering(way: Way) -> Lingering {
    if way != Way::Systemd {
        return Lingering::NotNeeded;
    }
    let mut ask = Command::new("loginctl");
    ask.args(["show-user", &sys::user().to_string(), "-P", "Linger"]);
    match output(ask).await.map(|out| out.stdout) {
        Ok(said) if said.trim_ascii() == b"yes" => Lingering::On,
        Ok(said) if said.trim_ascii() == b"no" => Lingering::Off,
        Ok(_) | Err(_) => Lingering::Unknown,
    }
}

impl Launch<'_> {
    /// It does not listen yet when this is done. An error is for a person.
    pub async fn start(self, way: Way) -> Result<Started, String> {
        match way {
            Way::Systemd => self.unit().await,
            Way::Launchd => launchd::start(self).await,
            Way::Session { .. } => self.child().map_err(|e| format!("cannot start it: {e}")),
        }
    }

    fn unit_name(&self) -> String {
        match self.what {
            What::Server => format!("kea-{}-server-{}", self.profile, self.id),
            What::Worker => format!("kea-{}-{}", self.profile, self.id),
        }
    }

    /// The name of the job of launchd. A profile has only letters, digits, and `-`.
    pub fn label(&self) -> String {
        let what = match self.what {
            What::Server => "server",
            What::Worker => "worker",
        };
        format!("{}{what}.{}", labels(self.profile), self.id)
    }

    /// The variables that it gets, with their values.
    pub fn given(&self) -> impl Iterator<Item = (&str, OsString)> {
        let names = self.env.iter();
        names.filter_map(|name| Some((*name, env::var_os(name)?)))
    }

    async fn unit(self) -> Result<Started, String> {
        let unit = self.unit_name();
        let mut run = Command::new("systemd-run");
        run.args(["--user", "--quiet", "--collect", "--unit", &unit]);
        // Done when the binary runs, and an error when it cannot.
        run.arg("--property=Type=exec");
        // One program that takes too much memory must not end the others.
        run.arg("--property=OOMPolicy=continue");
        // A daemon that the user started in a pane may stay after the worker.
        run.arg("--property=ExitType=cgroup");
        let mut errors = OsString::from("--property=StandardError=truncate:");
        errors.push(&self.errors);
        run.arg(errors);
        for name in self.env {
            match env::var_os(name) {
                // Without the value, which others could read in the arguments.
                Some(_) => run.args(["--setenv", name]),
                // systemd has some of its own. With another `XDG_STATE_HOME`, a server would have
                // another folder, and nobody would find it.
                None => run.arg(format!("--property=UnsetEnvironment={name}")),
            };
        }
        let words = || std::iter::once(&self.binary).chain(self.args);
        let is_plain = |word: &&OsStr| !word.as_bytes().contains(&b'$');
        if words().all(is_plain) {
            run.arg("--").args(words());
        } else if version().await? >= Some(VERBATIM) {
            run.args(["--expand-environment=no", "--"]).args(words());
        } else {
            run.arg("--").args(words().map(|word| escaped(word)));
        }
        match output(run).await {
            Ok(out) if out.status.success() => Ok(Started::Unit(unit)),
            Ok(out) => {
                let why = String::from_utf8_lossy(&out.stderr);
                Err(format!("systemd cannot start it: {}", why.trim()))
            }
            Err(e) => Err(format!("cannot run systemd-run: {e}")),
        }
    }

    fn child(self) -> io::Result<Started> {
        // Such as a lock of the script that runs the command: the new one lives longer.
        sys::keep_descriptors_from_children()?;
        let mut open = OpenOptions::new();
        let errors = (open.write(true).create(true).truncate(true))
            .mode(0o600)
            .open(&self.errors)?;
        let command = detached(self.binary, self.args, self.given(), errors);
        let child = tokio::process::Command::from(command).spawn()?;
        Ok(Started::Child(child))
    }
}

/// How the label of each job of a profile begins.
pub fn labels(profile: &str) -> String {
    format!("kea.{profile}.")
}

/// A process in a session of its own, with only these variables. It gets nothing of this process:
/// whoever reads its output would wait for the new one too.
pub fn detached<N: AsRef<OsStr>>(
    binary: &OsStr,
    args: &[impl AsRef<OsStr>],
    env: impl Iterator<Item = (N, OsString)>,
    errors: File,
) -> Command {
    let mut command = Command::new(binary);
    command.args(args).current_dir("/").env_clear().envs(env);
    command.stdin(Stdio::null()).stdout(Stdio::null());
    command.stderr(errors);
    sys::lead_a_session(&mut command);
    command
}

impl Started {
    /// Waits for its end. Dropped when it listens: tokio collects a child all the same.
    pub async fn over(self) {
        match self {
            Started::Unit(unit) => {
                // Nothing tells, and one that works listens before the first question.
                loop {
                    tokio::time::sleep(LOOK).await;
                    if is_over(&unit).await {
                        return;
                    }
                }
            }
            Started::Job(errors) => launchd::is_over(errors).await,
            Started::Child(mut child) => {
                if child.wait().await.is_err() {
                    std::future::pending().await
                }
            }
        }
    }
}

/// Whether systemd is sure that nothing of the unit runs.
async fn is_over(unit: &str) -> bool {
    let mut ask = Command::new("systemctl");
    ask.args(["--user", "show", "-P", "ActiveState", unit]);
    let state = output(ask).await.map(|out| out.stdout);
    state.is_ok_and(|state| matches!(state.trim_ascii(), b"inactive" | b"failed"))
}

pub async fn output(command: Command) -> io::Result<Output> {
    let mut command = tokio::process::Command::from(command);
    command.stdin(Stdio::null()).kill_on_drop(true);
    tokio::time::timeout(MANAGER, command.output())
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

/// systemd puts variables in the place of `$NAME`, and takes `$$` for `$`. Not always: when it reads
/// its files again (`daemon-reload`) between the start of a unit and that of its process, `$$` stays,
/// and the process gets a wrong path. So only for a version that has no other way.
fn escaped(arg: &OsStr) -> OsString {
    let mut escaped = Vec::new();
    for byte in arg.as_bytes() {
        escaped.push(*byte);
        if *byte == b'$' {
            escaped.push(b'$');
        }
    }
    OsString::from_vec(escaped)
}
