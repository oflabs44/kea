//! The state on disk: `state.json` in the folder of the profile, and `machine`, which says which
//! Kea this is. They are apart, so that the workers still belong to it when the state is lost.
//!
//! A file is swapped, never changed: a crash leaves the old one or the new one, both whole.

use std::borrow::Cow;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use kea_protocol::frame::MAX_JSON;
use kea_protocol::hello::MachineId;
use kea_protocol::state::{Computer, Project, ProjectId, ProjectKey};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::conversations::Store;
use crate::model::{HIGHEST, Model};
use crate::person::Person;

/// Raise it with every change of the form, also a new field: an older Kea would drop a field that
/// it does not know when it writes the file again. Not for one that may get lost, such as the place
/// that a hidden pane had.
const VERSION: u32 = 3;
/// Version 1 had `machine`, and no programs. Version 2 had no `screen` of a terminal.
const OLDEST: u32 = 1;

pub const NAME: &str = "state.json";
const MACHINE: &str = "machine";

/// The largest state, as JSON. It must fit in one message, with room for what is around it.
pub const MAX_STATE: usize = MAX_JSON / 2;

/// How long it waits after a write that failed, when nothing new comes.
const AGAIN: Duration = Duration::from_secs(5);

/// What is in the file.
#[derive(Serialize)]
struct Saving<'a> {
    version: u32,
    revision: u64,
    next_id: u64,
    projects: Vec<&'a Project>,
    order: &'a [ProjectKey],
    top: &'a [ProjectKey],
    bottom: &'a [ProjectKey],
    folded: &'a [ProjectKey],
    person: &'a Person,
    computers: &'a [Computer],
    #[serde(skip_serializing_if = "<[ProjectId]>::is_empty")]
    removed: &'a [ProjectId],
}

#[derive(Deserialize)]
struct Loading {
    revision: u64,
    next_id: u64,
    projects: Vec<Project>,
    /// An older Kea did not save it.
    #[serde(default)]
    order: Vec<ProjectKey>,
    /// An older Kea did not save it.
    #[serde(default)]
    top: Vec<ProjectKey>,
    /// An older Kea did not save it.
    #[serde(default)]
    bottom: Vec<ProjectKey>,
    /// An older Kea did not save it.
    #[serde(default)]
    folded: Vec<ProjectKey>,
    /// An older Kea did not save it.
    #[serde(default)]
    person: Person,
    /// An older Kea did not save it.
    #[serde(default)]
    computers: Vec<Computer>,
    /// An older Kea did not save it.
    #[serde(default)]
    removed: Vec<ProjectId>,
}

/// The state of a server that starts.
pub struct Loaded {
    pub revision: u64,
    /// The revision on disk. Lower when the disk refused the count of a crash, see
    /// [`deaths`](crate::deaths).
    pub saved: u64,
    pub model: Model,
}

/// Which Kea this is: chosen at the first start, and never changed.
pub fn machine(folder: &Path) -> io::Result<MachineId> {
    let path = folder.join(MACHINE);
    match fs::read_to_string(&path) {
        Ok(id) => MachineId::try_from(id.trim_end().to_owned()).map_err(|why| {
            io::Error::other(format!(
                "cannot use {}: {why}. It says which Kea this is, and programs that still run \
                 know it by that",
                path.display()
            ))
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let id = match of_version_1(folder) {
                Some(id) => id,
                None => MachineId::try_from(random()?).map_err(io::Error::other)?,
            };
            let line = String::from(id.clone()) + "\n";
            (swap(folder, MACHINE, line.as_bytes()))
                .map_err(|e| io::Error::other(cannot_save(&path, &e)))?;
            Ok(id)
        }
        Err(e) => Err(io::Error::other(format!("{}: {e}", path.display()))),
    }
}

/// The state of version 1 had it.
fn of_version_1(folder: &Path) -> Option<MachineId> {
    #[derive(Deserialize)]
    struct Old {
        machine: MachineId,
    }
    let old: Old = serde_json::from_slice(&fs::read(folder.join(NAME)).ok()?).ok()?;
    Some(old.machine)
}

/// Reads the file. A server without one starts empty. One that is there stays as it is until
/// something changes, so a full disk does not keep the server away.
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
    // A project that is new must not get the number of one whose conversations are still here.
    let next_id = Store::new(folder).highest_project() + 1;
    match fs::read(&path) {
        Ok(bytes) => {
            let mut loaded = parse(&bytes).map_err(|why| cannot_use(&path, &why))?;
            loaded.model.next_id = loaded.model.next_id.max(next_id);
            Ok(loaded)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let new = Loaded {
                revision: 0,
                saved: 0,
                model: Model {
                    next_id,
                    projects: Vec::new(),
                    order: Vec::new(),
                    top: Vec::new(),
                    bottom: Vec::new(),
                    folded: Vec::new(),
                    workers: Vec::new(),
                    statuses: Vec::new(),
                    linked: Default::default(),
                    person: Person::default(),
                    before: Default::default(),
                    questions: Vec::new(),
                    notifications: Arc::default(),
                    tasks: Arc::default(),
                    footer: Vec::new(),
                    views: Vec::new(),
                    computers: Vec::new(),
                    removed: Vec::new(),
                },
            };
            // Now, so that a disk that takes nothing is told at once.
            let bytes = encode(new.revision, &new.model);
            swap(folder, NAME, &bytes).map_err(|e| io::Error::other(cannot_save(&path, &e)))?;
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
         and panes. Programs that still run go on: 'kea worker list' shows them. Your own files \
         stay.",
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
    if !(OLDEST..=VERSION).contains(&version) {
        return Err(format!(
            "it has version {version}, and this Kea knows version {OLDEST} to {VERSION}"
        ));
    }
    let file: Loading = serde_json::from_slice(bytes).map_err(broken)?;
    let model = Model {
        next_id: file.next_id,
        projects: file.projects.into_iter().map(Arc::new).collect(),
        order: file.order,
        top: file.top,
        bottom: file.bottom,
        folded: file.folded,
        workers: Vec::new(),
        statuses: Vec::new(),
        linked: Default::default(),
        person: file.person,
        before: Default::default(),
        questions: Vec::new(),
        notifications: Arc::default(),
        tasks: Arc::default(),
        footer: Vec::new(),
        views: Vec::new(),
        computers: file.computers,
        removed: file.removed,
    };
    (model.check()).map_err(|refusal| format!("it breaks a rule ({})", refusal.why))?;
    if file.revision > HIGHEST {
        return Err("it breaks a rule (its revision is too high)".to_owned());
    }
    // As this server would write it: spaces between the fields do not count. A bit more is fine,
    // because the states of programs have no limit when they change.
    if encode(file.revision, &model).len() > MAX_STATE + MAX_STATE / 8 {
        return Err("it breaks a rule (it is larger than 2 MiB)".to_owned());
    }
    Ok(Loaded {
        revision: file.revision,
        saved: file.revision,
        model,
    })
}

/// Writes the state now. Only for a server that starts: later, the [`Saver`] does it.
pub fn save(folder: &Path, revision: u64, model: &Model) -> io::Result<()> {
    swap(folder, NAME, &encode(revision, model))
}

pub fn encode(revision: u64, model: &Model) -> Vec<u8> {
    let saving = Saving {
        version: VERSION,
        revision,
        next_id: model.next_id,
        projects: model.projects.iter().map(|project| &**project).collect(),
        order: &model.order,
        top: &model.top,
        bottom: &model.bottom,
        folded: &model.folded,
        person: &model.person,
        computers: &model.computers,
        removed: &model.removed,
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

/// Writes the newest state of a file in a thread of its own, because a disk can be slow.
pub struct Saver<T> {
    newest: Arc<(Mutex<Option<Snapshot<T>>>, Condvar)>,
    pub progress: watch::Receiver<Progress>,
}

struct Snapshot<T> {
    revision: u64,
    what: T,
}

impl<T: Send + 'static> Saver<T> {
    /// `revision` is the one on disk. `encode`: in that thread.
    pub fn start(
        folder: &Path,
        name: &'static str,
        revision: u64,
        encode: fn(&T) -> Cow<'_, [u8]>,
    ) -> io::Result<Saver<T>> {
        let folder = folder.to_owned();
        let (tell, progress) = watch::channel(Progress {
            tried: revision,
            saved: revision,
        });
        let newest = Arc::new((Mutex::new(None), Condvar::new()));
        let shared = newest.clone();
        (thread::Builder::new().name(format!("kea {name}"))).spawn({
            let complain = complainer()?;
            move || write_all((&folder, name), encode, &shared, &tell, &complain)
        })?;
        Ok(Saver { newest, progress })
    }

    /// Takes the place of an older state that is not written yet.
    pub fn save(&self, revision: u64, what: T) {
        let (newest, came) = &*self.newest;
        let snapshot = Snapshot { revision, what };
        *newest.lock().unwrap_or_else(PoisonError::into_inner) = Some(snapshot);
        came.notify_one();
    }

    /// Waits until a revision is on disk or cannot be written, and says which.
    pub async fn tried(&self, revision: u64) -> bool {
        let mut progress = self.progress.clone();
        match progress.wait_for(|p| p.tried >= revision).await {
            Ok(progress) => progress.saved >= revision,
            // The thread that writes is gone.
            Err(_) => false,
        }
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

fn write_all<T>(
    (folder, name): (&Path, &str),
    encode: fn(&T) -> Cow<'_, [u8]>,
    (newest, came): &(Mutex<Option<Snapshot<T>>>, Condvar),
    tell: &watch::Sender<Progress>,
    complain: &mpsc::SyncSender<String>,
) {
    let mut failed: Option<Snapshot<T>> = None;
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
        let written = swap(folder, name, &encode(&snapshot.what));
        if let Err(e) = &written {
            let why = cannot_save(&folder.join(name), e);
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
pub fn swap(folder: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let new = folder.join(format!("{name}.new"));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&new)?;
    file.write_all(bytes)?;
    sync(&file)?;
    fs::rename(&new, folder.join(name))?;
    sync(&File::open(folder)?)
}

/// For tests: a server that has it does all in the same order, but does not wait until the disk has it. Only a power cut
/// or a crash of the system shows the difference, and no test has one. A release build does not know it.
const NO_SYNC: &str = "KEA_TEST_NO_SYNC";

pub fn sync(file: &File) -> io::Result<()> {
    match cfg!(debug_assertions) && std::env::var_os(NO_SYNC).is_some_and(|no| no == "1") {
        true => Ok(()),
        false => file.sync_all(),
    }
}
