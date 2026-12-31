//! The server: it keeps the projects, tabs, and panes, and does every command.
//!
//! - One [`core::Core`] owns the state. Every change is a command, and goes through one function.
//! - Each connection has a task of its own, which only waits for its own client.
//! - Each worker has a task of its own too, which is the only one that waits for it.
//! - Each Neovim has tasks of its own too ([`editor`]).
//! - One thread writes the state to disk.
//! - One thread has the screens of all terminals ([`engine`]).
//! - Each open picker has a thread of its own, which lists and searches files ([`pick`]).
//! - The clients get the output of terminals by [`streams`], where nothing waits.

mod archive;
mod background;
mod claude;
mod cloud;
mod colours;
mod commands;
mod comments;
mod connection;
mod conversations;
mod core;
mod deaths;
mod disk;
mod dropped;
mod editor;
mod ending;
mod engine;
mod environment;
mod far;
mod file;
mod guests;
mod hears;
mod launch;
mod launchd;
mod layers;
mod levels;
mod link;
mod links;
mod login;
mod mark;
mod messages;
mod model;
mod notes;
mod notify;
mod nvim;
mod opening;
mod orchestrator;
mod person;
mod pick;
mod plugin;
mod questions;
mod registry;
mod remote_control;
mod removal;
mod restart;
mod resume;
mod review;
mod servers;
mod setup;
mod shell;
mod start;
mod streams;
#[expect(
    unsafe_code,
    reason = "the system's calls: all of them are in this file"
)]
mod sys;
mod tasks;
mod threads;
mod watch;

use kea_protocol::client::Level;
use kea_protocol::hello::MachineId;
use kea_protocol::state::{ProjectId, There};
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, Permissions, TryLockError};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;

use kea_protocol::client::Command;
use kea_protocol::text::Environment;

pub use background::{Outcome, start};
pub use cloud::{VERSION as CLOUD_VERSION, secret as cloud_secret};
pub use launchd::{START_JOB, start_job};
pub use pick::turns_or_hides;
pub use plugin::{is_added, node_of};
pub use registry::{folded, is_key, time};

use crate::core::{Core, Phase};
use crate::login::Login;
use crate::start::Starter;

/// The most clients at the same time. Each one needs an open file.
const MOST_CLIENTS: u64 = 256;
/// The files that the server keeps for itself, so that it can always save, and 40 for the link of Claude Code:
/// all that it lets in, and those at its door. The system can allow a process as few as 256, as macOS does, and
/// then there is place for fewer clients.
const OWN_FILES: u64 = 32 + 40;

pub struct Config {
    /// The folder of this profile, which nothing else uses. The server makes it, listens on
    /// `socket` in it, and keeps the state there. A lock on it keeps a second server away.
    pub folder: PathBuf,
    /// The folder of a pane when nothing else says one.
    pub home: PathBuf,
    /// The name of the profile, which programs in panes get, and the services of workers have.
    pub profile: String,
    /// The `kea` that runs the workers.
    pub binary: PathBuf,
    pub begun: Begun,
    pub more: More,
    pub others: Others,
    /// The file that `more` reads. It is only shown.
    pub settings: PathBuf,
    /// Whether a Claude Code in a pane may connect to this server, or why nobody knows it.
    pub claude: Result<bool, String>,
}

/// Adds the variables that the person wants in every pane to the login environment. It is asked at each
/// start of a program, and can also say what is wrong with them.
pub type More = Box<dyn Fn(&Environment) -> (Environment, Option<String>) + Send + Sync>;

/// What the settings say that the server needs. The binary reads them, because the server has no TOML.
pub struct Others {
    pub allows: Allows,
    /// Where the small folder of a new project goes, as the settings say now.
    pub place: Place,
    /// What `--on` takes to reach a machine of the settings from here.
    pub name: Names,
    /// The machines that this server stays connected to, as the settings say now.
    pub machines: Machines,
    pub lends: Lends,
    pub tells: Tells,
    pub ends: Ends,
}

/// Sends a line of Kea about a task to a pane of another machine, as `kea send` there. The second argument says which
/// program keeps the keys of the person.
pub type Tells = Box<
    dyn Fn(FarLine, Option<OsString>) -> Pin<Box<dyn Future<Output = Result<(), NotTold>> + Send>>
        + Send
        + Sync,
>;

pub struct FarLine {
    /// The giver of the task: its machine, and its pane there.
    pub to: There,
    /// Who it is from: this machine, and the pane whose doing it is.
    pub from: There,
    pub text: String,
}

/// Why it did not arrive.
pub enum NotTold {
    /// Such as a machine that sleeps.
    Later,
    /// It was refused, such as for a pane without an agent.
    Never,
}

/// Ends all that archived projects of this machine started on another one, and deletes it for removed ones. Gives what is
/// still there, or `None` when that machine was not reached or was lost. The second argument is as for [`Tells`].
pub type Ends = Box<
    dyn Fn(
            FarGuests,
            Option<OsString>,
        ) -> Pin<Box<dyn Future<Output = Option<Vec<StillThere>>> + Send>>
        + Send
        + Sync,
>;

pub struct FarGuests {
    pub on: MachineId,
    /// In the settings, or else its host name.
    pub name: String,
    /// This machine.
    pub from: There,
    pub projects: Vec<Away>,
}

/// A local project of this machine that is away.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Away {
    Archived(ProjectId),
    Removed(ProjectId),
}

impl Away {
    pub fn id(self) -> ProjectId {
        let (Away::Archived(id) | Away::Removed(id)) = self;
        id
    }
}

/// Something of a project is still on another machine.
pub struct StillThere {
    pub project: Away,
    /// Of the project, as that machine knows it.
    pub name: String,
    pub why: NotEnded,
}

pub enum NotEnded {
    /// These files have text that is not saved. An empty one has no name.
    Unsaved(Vec<String>),
    /// The Kea there does not know how.
    Old,
    /// The settings there do not allow it to this machine.
    NotAllowed,
    /// In words for a person.
    Other(String),
}

pub type Place = Box<dyn Fn() -> Result<PathBuf, String> + Send + Sync>;

/// `None`: the settings cannot be read, so the connections stay as they are.
pub type Machines = Box<dyn Fn() -> Option<Vec<String>> + Send + Sync>;

pub type Later<T> = Pin<Box<dyn Future<Output = Result<T, NoLend>> + Send>>;

/// Why no connection was lent.
pub enum NoLend {
    /// The machine was not reached, or the connection was lost, and why.
    Away(String),
    /// `ssh` was not let in, with what it said.
    SignInRefused(String),
    /// The Kea there does not know how.
    TooOld,
}

/// Connects to the machine with this name of the settings, and lends the connection to the server there. The second
/// argument says which machine this is, the third which program keeps the keys of the person, and the last which address
/// is tried first, when it is not the first one of the settings.
pub type Lends =
    Box<dyn Fn(String, There, Option<OsString>, Option<String>) -> Later<Lent> + Send + Sync>;

/// A connection that another server has now.
pub struct Lent {
    /// Its Kea.
    pub machine: MachineId,
    /// The address of the settings that it goes over.
    pub over: Option<String>,
    /// Comes when somebody there uses it: the connection, what must live as long, and how many more wait there for
    /// another one.
    pub begun: Later<(tokio::net::UnixStream, Box<dyn Send>, usize)>,
}

/// The name of the machine of the settings that was met as this Kea.
pub type Names = Box<dyn Fn(&MachineId) -> Option<String> + Send + Sync>;

/// What a caller of this other machine may do here, as the settings say now, or said when they could last be read. An
/// error says that they never could, and then it has only [`Level::Message`](kea_protocol::client::Level).
pub type Allows = Box<dyn Fn(&MachineId) -> Result<Level, String> + Send + Sync>;

/// What a server of this program can do, without one.
pub fn commands() -> Vec<Command> {
    commands::all().list()
}

/// How this server was started. Nothing depends on it: it is only shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Begun {
    /// Somebody ran `kea serve`, and sees its output.
    ByHand,
    /// A command needed it: as a service of the user's systemd.
    Systemd,
    /// The same, with a job of launchd.
    Launchd,
    /// The same, as a process in a session of its own.
    Session,
}

impl Begun {
    pub const ALL: [Begun; 4] = [
        Begun::ByHand,
        Begun::Systemd,
        Begun::Launchd,
        Begun::Session,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Begun::ByHand => "by_hand",
            Begun::Systemd => "systemd",
            Begun::Launchd => "launchd",
            Begun::Session => "session",
        }
    }
}

/// How long the clients have to take their last answers. Below the time that the next server waits
/// for the lock.
const LAST: Duration = Duration::from_millis(300);

/// Is the server of a profile, until somebody stops it.
pub fn run(config: Config) -> io::Result<()> {
    let Config {
        folder,
        home,
        profile,
        binary,
        begun,
        more,
        others,
        settings,
        claude,
    } = config;
    // First, while this process has one thread and no file of its own.
    sys::keep_descriptors_from_children()?;
    private_folder(&folder)?;
    let lock = File::open(&folder)?;
    take(&lock)?;
    let places = MOST_CLIENTS.min(sys::most_open_files()?.saturating_sub(OWN_FILES));
    let machine = file::machine(&folder)?;
    let mut state = file::load(&folder)?;
    dropped::clear_parts(&folder);
    // Before the engine makes a new mark.
    deaths::count(&folder, &mut state);
    let socket = folder.join("socket");
    let left = launchd::left(&folder, &profile);
    let starter = Starter {
        folder,
        profile,
        binary: binary.canonicalize()?,
        machine,
    };
    starter.link_kea()?;
    let login = Login::new(home, begun, more);
    let messages = messages::Messages::load(&starter.folder);
    let core = Arc::new(Core::new(
        state,
        starter,
        login,
        (settings, others),
        messages,
    )?);
    let listener = listen(&socket)?;
    // Whoever started it can have closed the output.
    let _ = writeln!(io::stdout(), "Kea listens on {}", socket.display());

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ended = runtime.block_on(async {
        core.find_workers()?;
        conversations::start(&core)?;
        restart::go_on(&core);
        resume::come_back(&core, None);
        tokio::spawn(resume::look(core.clone()));
        core.start_claude(claude);
        plugin::start(&core);
        tokio::spawn(watch::run(core.clone()));
        tokio::spawn(watch::agents(core.clone()));
        far::connect(&core);
        tokio::spawn(cloud::run(core.clone()));
        tokio::spawn(archive::run(core.clone()));
        tokio::spawn(guests::run(core.clone()));
        tokio::spawn(removal::run(core.clone()));
        tokio::spawn(tasks::carry_owed(core.clone()));
        tokio::spawn(launchd::tidy(left));
        tokio::spawn(dropped::tidy(core.clone()));
        // Now, so that the first program seldom waits for it.
        core.login.refresh();
        let listener = tokio::net::UnixListener::from_std(listener)?;
        let (all, places) = (places as u32, Arc::new(Semaphore::new(places as usize)));
        loop {
            let accepted = tokio::select! {
                accepted = listener.accept() => accepted,
                () = core.reaches(Phase::Stopping) => break,
            };
            match accepted {
                Ok((stream, _)) => match places.clone().try_acquire_owned() {
                    Ok(place) => {
                        let served = connection::serve(core.clone(), stream);
                        tokio::spawn(async move {
                            served.await;
                            drop(place);
                        });
                    }
                    Err(_) => connection::turn_away(stream),
                },
                // Out of descriptors, most likely: not again at once.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        // First, so that whoever comes now sees no server, and not one that ends.
        drop(listener);
        let _ = fs::remove_file(&socket);
        core.claude().close();
        core.enter(Phase::Closed);
        let _ = tokio::time::timeout(LAST, places.acquire_many(all)).await;
        mark::remove(&core.starter.folder);
        Ok(())
    });
    // A thread that asks a drive that is gone would keep this process, and with it the lock, for ever.
    runtime.shutdown_timeout(LAST);
    ended
}

/// Makes the folder, or checks that no other user can look into the one that is there. Adapted
/// from Kea v1 (`src/control.rs`, see `NOTICE.md`).
fn private_folder(folder: &Path) -> io::Result<()> {
    let made = match folder.parent() {
        Some(parent) => fs::create_dir_all(parent),
        None => Ok(()),
    };
    match made.and_then(|()| DirBuilder::new().mode(0o700).create(folder)) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(cannot_make(folder, &e)),
    }
    let found = fs::symlink_metadata(folder).map_err(|e| cannot_make(folder, &e))?;
    // Its owner could open it again after this.
    let is_ours = found.uid() == sys::user();
    if found.is_dir() && is_ours && found.permissions().mode() & 0o077 == 0 {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{} must be a folder of yours that only you can open (mode 0700)",
        folder.display()
    )))
}

fn cannot_make(path: &Path, e: &io::Error) -> io::Error {
    io::Error::other(format!(
        "cannot make {}: {e}.\n\
         Check that the disk has room, and that you may write in the folder around it.",
        path.display()
    ))
}

fn listen(socket: &Path) -> io::Result<UnixListener> {
    let address = SocketAddr::from_pathname(socket).map_err(|_| {
        io::Error::other(format!(
            "the path is too long for a socket: {}",
            socket.display()
        ))
    })?;
    // The lock says for sure that no server lives, so its socket can go. Nothing else can.
    if fs::symlink_metadata(socket).is_ok_and(|file| file.file_type().is_socket()) {
        fs::remove_file(socket).map_err(|e| cannot_make(socket, &e))?;
    }
    let listener = UnixListener::bind_addr(&address).map_err(|e| cannot_make(socket, &e))?;
    // The folder already keeps other users out.
    fs::set_permissions(socket, Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Whether a process has the lock of its folder: a server, or a worker. This takes the lock for a
/// moment when nobody has it.
fn is_locked(folder: &Path) -> bool {
    let folder = File::open(folder);
    folder.is_ok_and(|folder| matches!(folder.try_lock(), Err(TryLockError::WouldBlock)))
}

/// Takes the lock of the profile. A process that a killed server was just starting shares its lock
/// for some ms, until it runs its own program. So one that is taken gets a moment.
fn take(lock: &File) -> io::Result<()> {
    let until = Instant::now() + Duration::from_millis(500);
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::Error(e)) => return Err(e),
            Err(TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::other("this profile already has a server"));
            }
        }
    }
}
