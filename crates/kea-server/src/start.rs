//! Starts the process of a worker. One worker is one ID, one folder, and one unit.

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::{Path, PathBuf};

use kea_protocol::hello::MachineId;
use kea_protocol::state::{ProjectId, WorkerId};
use kea_protocol::worker::ProgramId;

use crate::is_locked;
use crate::launch::{self, Launch, Started, What};

/// Where the folders of the workers are, in the folder of the profile. Short, for the path of the
/// socket.
const WORKERS: &str = "w";
/// The socket of a Neovim begins with it, and then comes its ID.
const NEOVIM: &str = "n";
/// What a worker says when it cannot start.
const ERRORS: &str = "error";

/// The `kea` of this server for the programs in its panes: a link in the folder of the profile. Its folder
/// has nothing else, because it goes first on their PATH.
pub const OWN: &str = "bin/kea";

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

impl Starter {
    pub fn kea(&self) -> PathBuf {
        self.folder.join(OWN)
    }

    /// Lets [`Starter::kea`] lead to the program of this server. A program in a pane can be older than
    /// this server, and after an update it finds the new one there.
    pub fn link_kea(&self) -> io::Result<()> {
        let kea = self.kea();
        if fs::read_link(&kea).is_ok_and(|to| to == self.binary) {
            return Ok(());
        }
        let new = kea.with_extension("new");
        fs::create_dir_all(self.folder.join("bin"))?;
        // From a server that ended in the middle.
        let _ = fs::remove_file(&new);
        std::os::unix::fs::symlink(&self.binary, &new)?;
        fs::rename(&new, &kea)
    }

    pub fn worker_folder(&self, id: &WorkerId) -> PathBuf {
        self.folder.join(WORKERS).join(id.as_str())
    }

    /// Where a Neovim of a worker listens. The folder is only for this user, and that matters: another
    /// client without `ext_multigrid` can end Neovim. The name is short, for the path of a socket.
    pub fn neovim_socket(&self, id: &WorkerId, program: ProgramId) -> PathBuf {
        self.worker_folder(id)
            .join(format!("{NEOVIM}{}", program.0))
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
    pub async fn start(&self, id: &WorkerId, project: ProjectId) -> Result<Started, String> {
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
        let launch = Launch {
            binary: self.binary.as_os_str(),
            args: &args,
            profile: &self.profile,
            folder: &self.folder,
            what: What::Worker,
            id: id.as_str(),
            // The worker needs none, and each program comes with its own.
            env: &[],
            errors: folder.join(ERRORS),
        };
        let started = launch.start(launch::way().await?).await;
        started.map_err(|why| format!("no worker: {why}"))
    }

    /// Why a worker that was started never listened, as far as somebody knows.
    pub fn why_not(&self, id: &WorkerId) -> String {
        match fs::read_to_string(self.worker_folder(id).join(ERRORS)) {
            Ok(said) if !said.trim().is_empty() => {
                format!("the worker did not start: {}", said.trim())
            }
            Ok(_) | Err(_) => "the worker did not start".to_owned(),
        }
    }

    /// The socket of a Neovim that outlived its worker.
    pub fn left_neovim(&self, program: ProgramId) -> Option<PathBuf> {
        let workers = self.folders().unwrap_or_default();
        let mut sockets = workers.iter().map(|id| self.neovim_socket(id, program));
        sockets.find(|socket| listens(socket))
    }

    /// Whether a worker lives there: it holds a lock on its folder until its end. Do not ask about
    /// one that starts, because it could find the folder locked by us.
    pub fn lives(&self, id: &WorkerId) -> bool {
        is_locked(&self.worker_folder(id))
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
        // A Neovim removes its own, unless it was killed. One that still runs has no other way to it.
        for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let id = name.to_str().and_then(|name| name.strip_prefix(NEOVIM));
            if id.is_some_and(|id| id.parse::<u64>().is_ok()) && !listens(&entry.path()) {
                let _ = fs::remove_file(entry.path());
            }
        }
        // Only when nothing else is in it.
        let _ = fs::remove_dir(folder);
    }
}

fn listens(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}
