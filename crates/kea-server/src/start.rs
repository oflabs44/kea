//! Starts the process of a worker, so that it does not end with this server. Decision 4 has what
//! was tried. One worker is one ID, one folder, and one unit.

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, TryLockError};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use kea_protocol::hello::MachineId;
use kea_protocol::state::{ProjectId, WorkerId};

use crate::sys;

/// Where the folders of the workers are, in the folder of the profile. Short, for the path of the
/// socket.
const WORKERS: &str = "w";
/// What a worker says that is not started by systemd, which keeps it in its journal.
const ERRORS: &str = "error";
/// How long the user manager has. It answers in some ms.
const MANAGER: Duration = Duration::from_secs(5);
/// The pause between two questions about a unit that does not listen yet.
const LOOK: Duration = Duration::from_millis(200);
/// The first systemd with `ExitType=cgroup`.
const OLDEST: u32 = 250;

/// What every worker of this server is started with.
pub struct Starter {
    /// The folder of the profile.
    pub folder: PathBuf,
    pub profile: String,
    /// The `kea` that runs the workers, without links in its path: a link can lead to another
    /// version later.
    pub binary: PathBuf,
    pub machine: MachineId,
}

/// Who started a worker.
enum How {
    /// The user's systemd, as a service with this name.
    Unit(String),
    /// This server, as a child in a session of its own.
    Session,
}

/// A worker that was just started, to know at once when it ends before it listens.
pub enum Starting {
    Unit(String),
    Session(tokio::process::Child),
}

impl Starting {
    /// Waits for its end. Dropped when the worker listens: tokio collects a child all the same.
    pub async fn over(self) {
        match self {
            Starting::Unit(unit) => {
                // Nothing tells, and a worker that works listens before the first question.
                loop {
                    tokio::time::sleep(LOOK).await;
                    if is_over(&unit).await {
                        return;
                    }
                }
            }
            Starting::Session(mut child) => {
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

impl Starter {
    pub fn worker_folder(&self, id: &WorkerId) -> PathBuf {
        self.folder.join(WORKERS).join(id.as_str())
    }

    /// The workers that have a folder. Something else in there is left alone.
    pub fn folders(&self) -> io::Result<Vec<WorkerId>> {
        let entries = match fs::read_dir(self.folder.join(WORKERS)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let id = |entry: io::Result<fs::DirEntry>| {
            WorkerId::try_from(entry.ok()?.file_name().into_string().ok()?).ok()
        };
        Ok(entries.filter_map(id).collect())
    }

    /// Starts one. It does not listen yet when this is done. An error is for a person.
    pub async fn start(&self, id: &WorkerId, project: ProjectId) -> Result<Starting, String> {
        let folder = self.worker_folder(id);
        SocketAddr::from_pathname(folder.join("socket")).map_err(|_| {
            format!(
                "the path is too long for the socket of a worker: {}",
                folder.join("socket").display()
            )
        })?;
        (DirBuilder::new().recursive(true).mode(0o700))
            .create(&folder)
            .map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
        let args: [&OsStr; 7] = [
            "worker".as_ref(),
            "--state".as_ref(),
            folder.as_ref(),
            "--project".as_ref(),
            &OsString::from(project.0.to_string()),
            "--machine".as_ref(),
            &OsString::from(String::from(self.machine.clone())),
        ];
        match self.how(id).await? {
            How::Unit(unit) => {
                self.start_unit(&unit, &args).await?;
                Ok(Starting::Unit(unit))
            }
            How::Session => self.start_child(&folder, &args),
        }
    }

    /// Asked at each start, because a user manager can come and go. When there is one, and it does
    /// not work, that is an error: a child would be in the unit of this server, and end with it.
    async fn how(&self, id: &WorkerId) -> Result<How, String> {
        if !cfg!(target_os = "linux") {
            return Ok(How::Session);
        }
        let mut ask = Command::new("systemctl");
        ask.args(["--user", "show", "-P", "Version"]);
        let version = match output(ask).await {
            Ok(out) if out.status.success() => out.stdout,
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                return Err("the user's systemd does not answer".to_owned());
            }
            // No systemd, or none for this user.
            Ok(_) | Err(_) => return Ok(How::Session),
        };
        // Such as `262.2-1-arch`.
        let version = String::from_utf8_lossy(&version);
        let digits: String = version.chars().take_while(char::is_ascii_digit).collect();
        Ok(match digits.parse::<u32>() {
            Ok(version) if version >= OLDEST => {
                How::Unit(format!("kea-{}-{}", self.profile, id.as_str()))
            }
            _ => How::Session,
        })
    }

    async fn start_unit(&self, unit: &str, args: &[&OsStr]) -> Result<(), String> {
        let mut run = Command::new("systemd-run");
        run.args(["--user", "--quiet", "--collect", "--unit", unit]);
        // Done when the binary runs, and an error when it cannot.
        run.arg("--property=Type=exec");
        // One program that takes too much memory must not end the others.
        run.arg("--property=OOMPolicy=continue");
        // A daemon that the user started in a pane may stay after the worker.
        run.arg("--property=ExitType=cgroup");
        run.arg("--").arg(escaped(self.binary.as_os_str()));
        run.args(args.iter().map(|arg| escaped(arg)));
        match output(run).await {
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => {
                let why = String::from_utf8_lossy(&out.stderr);
                Err(format!("systemd cannot start a worker: {}", why.trim()))
            }
            Err(e) => Err(format!("cannot run systemd-run: {e}")),
        }
    }

    fn start_child(&self, folder: &Path, args: &[&OsStr]) -> Result<Starting, String> {
        let start = || {
            let errors = File::create(folder.join(ERRORS))?;
            let mut worker = Command::new(&self.binary);
            // Nothing of the server's: whoever reads its output would wait for the worker too. And
            // no environment, as it can hold secrets: the worker needs none, and each program comes
            // with its own.
            worker.args(args).current_dir("/").env_clear();
            worker.stdin(Stdio::null()).stdout(Stdio::null());
            worker.stderr(errors);
            sys::lead_a_session(&mut worker);
            (tokio::process::Command::from(worker).spawn()).map(Starting::Session)
        };
        start().map_err(|e| format!("cannot start a worker: {e}"))
    }

    /// Why a worker that was started never listened, as far as somebody knows.
    pub fn why_not(&self, id: &WorkerId) -> String {
        match fs::read_to_string(self.worker_folder(id).join(ERRORS)) {
            Ok(said) if !said.trim().is_empty() => {
                format!("the worker did not start: {}", said.trim())
            }
            Ok(_) => "the worker did not start".to_owned(),
            Err(_) => format!(
                "the worker did not start. See: journalctl --user --unit kea-{}-{}",
                self.profile,
                id.as_str()
            ),
        }
    }

    /// Whether a worker lives there: it holds a lock on its folder until its end. Do not ask about
    /// one that starts, because it could find the folder locked by us.
    pub fn lives(&self, id: &WorkerId) -> bool {
        let folder = File::open(self.worker_folder(id));
        folder.is_ok_and(|folder| matches!(folder.try_lock(), Err(TryLockError::WouldBlock)))
    }

    /// Removes what a worker left that lives no more.
    pub fn clean(&self, id: &WorkerId) {
        let folder = self.worker_folder(id);
        let Ok(lock) = File::open(&folder) else {
            return;
        };
        // One that starts only now cannot take it, and ends.
        if lock.try_lock().is_err() {
            return;
        }
        for file in ["socket", ERRORS] {
            let _ = fs::remove_file(folder.join(file));
        }
        // Only when nothing else is in it.
        let _ = fs::remove_dir(folder);
    }
}

async fn output(command: Command) -> io::Result<std::process::Output> {
    let mut command = tokio::process::Command::from(command);
    command.stdin(Stdio::null()).kill_on_drop(true);
    tokio::time::timeout(MANAGER, command.output())
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

/// systemd puts variables in the place of `$NAME`, and takes `$$` for `$`.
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
