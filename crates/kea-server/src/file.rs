//! The state on disk: `state.json` in the folder of the profile.
//!
//! It is swapped, never changed: a crash leaves the old one or the new one, both whole.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use kea_protocol::frame::MAX_JSON;
use kea_protocol::hello::MachineId;
use kea_protocol::state::Project;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::model::{HIGHEST, Model};

/// Raise it with every change of the form, also a new field: an older Kea would drop a field that
/// it does not know when it writes the file again. Not for one that may get lost, such as the place
/// that a hidden pane had.
const VERSION: u32 = 1;

const NAME: &str = "state.json";

/// The largest state, as JSON. It must fit in one message, with room for what is around it.
pub const MAX_STATE: usize = MAX_JSON / 2;

/// How long it waits after a write that failed, when nothing new comes.
const AGAIN: Duration = Duration::from_secs(5);

/// What is in the file.
#[derive(Serialize)]
struct Saving<'a> {
    version: u32,
    machine: &'a MachineId,
    revision: u64,
    next_id: u64,
    projects: Vec<&'a Project>,
}

#[derive(Deserialize)]
struct Loading {
    machine: MachineId,
    revision: u64,
    next_id: u64,
    projects: Vec<Project>,
}

/// The state of a server that starts.
pub struct Loaded {
    pub machine: MachineId,
    pub revision: u64,
    pub model: Model,
}

/// Reads the file. A server without one starts empty, as a new machine, and writes it. One that is
/// there stays as it is until something changes, so a full disk does not keep the server away.
pub fn load(folder: &Path) -> io::Result<Loaded> {
    let path = folder.join(NAME);
    // Also one that leads nowhere.
    if fs::symlink_metadata(&path).is_ok_and(|file| file.is_symlink()) {
        return Err(io::Error::other(format!(
            "{} is a link, and Kea would replace it with a file when it saves. \
             Put the file itself there.",
            path.display()
        )));
    }
    match fs::read(&path) {
        Ok(bytes) => parse(&bytes).map_err(|why| cannot_use(&path, &why)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let new = Loaded {
                machine: MachineId::try_from(random()?).map_err(io::Error::other)?,
                revision: 0,
                model: Model {
                    next_id: 1,
                    projects: Vec::new(),
                },
            };
            // Now, because the machine ID must stay from here on.
            let bytes = encode(&new.machine, new.revision, &new.model);
            swap(folder, &bytes).map_err(|e| io::Error::other(cannot_save(&path, &e)))?;
            Ok(new)
        }
        Err(e) => Err(cannot_use(&path, &e.to_string())),
    }
}

fn cannot_save(path: &Path, e: &io::Error) -> String {
    format!(
        "cannot save the state in {}: {e}.\n\
         Check that the disk has room, and that you may write in this folder.",
        path.display()
    )
}

fn cannot_use(path: &Path, why: &str) -> io::Error {
    io::Error::other(format!(
        "cannot use the saved state in {}: {why}.\n\
         The file is as it was. To start empty, move it away. Kea then forgets its projects, tabs, \
         and panes, and is a new machine for programs that still run. Your own files stay.",
        path.display()
    ))
}

fn parse(bytes: &[u8]) -> Result<Loaded, String> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let broken = |e: serde_json::Error| format!("it is broken ({e})");
    let Version { version } = serde_json::from_slice(bytes).map_err(broken)?;
    if version != VERSION {
        return Err(format!(
            "it has version {version}, and this Kea knows version {VERSION}"
        ));
    }
    let file: Loading = serde_json::from_slice(bytes).map_err(broken)?;
    let model = Model {
        next_id: file.next_id,
        projects: file.projects.into_iter().map(Arc::new).collect(),
    };
    (model.check()).map_err(|refusal| format!("it breaks a rule ({})", refusal.why))?;
    if file.revision > HIGHEST {
        return Err("it breaks a rule (its revision is too high)".to_owned());
    }
    // As this server would write it: spaces between the fields do not count.
    if encode(&file.machine, file.revision, &model).len() > MAX_STATE {
        return Err("it breaks a rule (it is larger than 2 MiB)".to_owned());
    }
    Ok(Loaded {
        machine: file.machine,
        revision: file.revision,
        model,
    })
}

pub fn encode(machine: &MachineId, revision: u64, model: &Model) -> Vec<u8> {
    let saving = Saving {
        version: VERSION,
        machine,
        revision,
        next_id: model.next_id,
        projects: model.projects.iter().map(|project| &**project).collect(),
    };
    serde_json::to_vec(&saving).expect("the state has only string keys")
}

/// 32 random hexadecimal digits.
pub fn random() -> io::Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// How far the writing is, in revisions.
#[derive(Clone, Copy)]
pub struct Progress {
    /// A write of this one or a later one was tried.
    pub tried: u64,
    /// This one is on disk.
    pub saved: u64,
}

/// Writes the newest state in a thread of its own, because a disk can be slow.
pub struct Saver {
    newest: Arc<(Mutex<Option<Snapshot>>, Condvar)>,
    pub progress: watch::Receiver<Progress>,
}

struct Snapshot {
    revision: u64,
    bytes: Vec<u8>,
}

impl Saver {
    /// `revision` is the one on disk.
    pub fn start(folder: &Path, revision: u64) -> io::Result<Saver> {
        let folder = folder.to_owned();
        let (tell, progress) = watch::channel(Progress {
            tried: revision,
            saved: revision,
        });
        let newest = Arc::new((Mutex::new(None), Condvar::new()));
        let shared = newest.clone();
        (thread::Builder::new().name("kea state file".into())).spawn({
            let complain = complainer()?;
            move || write_all(&folder, &shared, &tell, &complain)
        })?;
        Ok(Saver { newest, progress })
    }

    /// Takes the place of an older state that is not written yet.
    pub fn save(&self, revision: u64, bytes: Vec<u8>) {
        let (newest, came) = &*self.newest;
        let snapshot = Snapshot { revision, bytes };
        *newest.lock().unwrap_or_else(PoisonError::into_inner) = Some(snapshot);
        came.notify_one();
    }
}

/// Writes what it gets to the error output, in a thread of its own: when nobody reads that, a
/// write can stand still, and the saving must go on. So send with `try_send`.
fn complainer() -> io::Result<mpsc::SyncSender<String>> {
    let (complain, complaints) = mpsc::sync_channel::<String>(1);
    (thread::Builder::new().name("kea error output".into())).spawn(move || {
        for complaint in complaints {
            let _ = writeln!(io::stderr(), "kea serve: {complaint}");
        }
    })?;
    Ok(complain)
}

fn write_all(
    folder: &Path,
    (newest, came): &(Mutex<Option<Snapshot>>, Condvar),
    tell: &watch::Sender<Progress>,
    complain: &mpsc::SyncSender<String>,
) {
    let mut failed: Option<Snapshot> = None;
    loop {
        let guard = newest.lock().unwrap_or_else(PoisonError::into_inner);
        let mut guard = match failed {
            None => (came.wait_while(guard, |new| new.is_none()))
                .unwrap_or_else(PoisonError::into_inner),
            Some(_) => {
                let waited = came.wait_timeout_while(guard, AGAIN, |new| new.is_none());
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
        };
        let Some(snapshot) = guard.take().or(failed.take()) else {
            continue;
        };
        drop(guard);
        let written = swap(folder, &snapshot.bytes);
        if let Err(e) = &written {
            let why = cannot_save(&folder.join(NAME), e);
            let again = "Until then, the changes are only in this server, which keeps trying.";
            // Full: nobody reads the ones before.
            let _ = complain.try_send(format!("{why} {again}"));
        }
        tell.send_modify(|progress| {
            progress.tried = snapshot.revision;
            if written.is_ok() {
                progress.saved = snapshot.revision;
            }
        });
        failed = written.is_err().then_some(snapshot);
    }
}

/// Puts a new file in the place of the old one. Adapted from Pi Roam's order: written, synced,
/// renamed. The folder is synced too, or a power cut could undo the rename.
fn swap(folder: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = folder.join("state.json.new");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&new)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&new, folder.join(NAME))?;
    File::open(folder)?.sync_all()
}
