//! Another machine: its addresses, which Kea it is, and the way to it.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use kea_protocol::client::Role;
use kea_protocol::hello::{Hello, MachineId};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::ssh::{Failed, Ssh};
use crate::task::Carrier;
use crate::{Connection, Error, Expects, Profile, greet, settings};

/// How long an address has until the server there says hello.
const LIMIT: Duration = Duration::from_secs(10);
/// And when a server may start first.
const LIMIT_WITH_START: Duration = Duration::from_secs(30);
/// The next address begins after this, when the one before did not answer yet. So a dead one costs this and
/// not its whole time. The idea is that of RFC 8305 ("Happy Eyeballs"), with a longer time: the order
/// is a wish of the person, and SSH needs several round trips.
const HEAD_START: Duration = Duration::from_secs(1);

/// The longest pause between two tries.
const LONGEST_PAUSE: Duration = Duration::from_secs(10);

/// A connection to a machine that comes back by itself: every state that it can have. It begins with
/// `Trying` when one was lost. `Trying` becomes `Connected`, `Waiting`, or `Over`, and `Waiting` becomes
/// `Trying`. The other two are the end.
pub enum Status {
    /// The try with this number, from 1 on.
    Trying(u32),
    /// The try with this number failed. The next one begins after the pause.
    Waiting {
        tried: u32,
        pause: Duration,
        why: Error,
    },
    Connected(Connection),
    /// No try can help: another Kea is there now, or one side needs an update.
    Over(Error),
}

/// Whether a server may be started there. Only for a command that somebody gave, and never for a
/// reconnect, which would undo a `server stop`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Never,
    IfNone,
}

/// A machine of the settings. Everything in it was checked.
#[derive(Clone)]
pub struct Machine {
    pub(crate) name: String,
    /// The best one first.
    pub(crate) addresses: Vec<String>,
    /// Where `kea` is there.
    pub(crate) kea: Option<String>,
    /// The one of the Kea there.
    pub(crate) profile: Profile,
    /// The file that remembers which Kea it was.
    pub(crate) known: PathBuf,
}

impl Machine {
    pub fn all(profile: &Profile) -> Result<Vec<Machine>, String> {
        settings::machines(profile)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn addresses(&self) -> &[String] {
        &self.addresses
    }

    /// Which Kea answered there the first time.
    pub fn identity(&self) -> Result<Option<MachineId>, String> {
        let id = match fs::read_to_string(&self.known) {
            Ok(id) => id,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read {}: {e}", self.known.display())),
        };
        match MachineId::try_from(id.trim_end().to_owned()) {
            Ok(id) => Ok(Some(id)),
            Err(why) => Err(format!(
                "cannot use {}: {why}. To remember it again at the next connection: \
                 kea machine forget {}",
                self.known.display(),
                self.name
            )),
        }
    }

    /// The next connection remembers what it meets then. Gives what was in the file, if there was one.
    pub fn forget(&self) -> Result<Option<String>, String> {
        let failed = |e: io::Error| format!("cannot remove {}: {e}", self.known.display());
        let was = match fs::read(&self.known) {
            Ok(was) => String::from_utf8_lossy(&was).trim_end().to_owned(),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(e)),
        };
        fs::remove_file(&self.known).map_err(failed)?;
        Ok(Some(was))
    }

    /// Connects over the first address where the right server answers. Needs a tokio runtime, as
    /// [`Connection::open`]. With an error, nothing was asked there, so it can be tried again.
    pub async fn connect(&self, role: Role, start: Start) -> Result<Connection, Error> {
        let mut left = self.addresses.iter();
        let mut tries = JoinSet::new();
        let mut failed = Vec::new();
        let mut next = Instant::now();
        // The others end with `tries`.
        loop {
            if left.len() == 0 && tries.is_empty() {
                return Err(self.no_way(failed));
            }
            tokio::select! {
                () = sleep_until(next), if left.len() > 0 => {
                    let address = left.next().expect("it was asked before").clone();
                    let (machine, role) = (self.clone(), role.clone());
                    tries.spawn(async move {
                        let met = machine.over(&address, role, start).await;
                        (address, met)
                    });
                    next = Instant::now() + HEAD_START;
                }
                Some(tried) = tries.join_next() => {
                    let (address, met) = tried.map_err(|e| Error::Lost(e.to_string()))?;
                    match met.and_then(|(connection, id)| self.check(&id).map(|()| connection)) {
                        Ok(connection) => return Ok(connection),
                        Err(error) => failed.push((address, error)),
                    }
                    next = Instant::now();
                }
            }
        }
    }

    /// Connects again, for as long as it takes, and tells each state. It starts no server there. What was
    /// asked on the connection before is not asked again: only the caller knows if it may be.
    pub async fn reconnect(&self, role: Role, tell: impl Fn(&Status)) -> Result<Connection, Error> {
        let mut status = Status::Trying(1);
        loop {
            tell(&status);
            status = match status {
                Status::Trying(tried) => match self.connect(role.clone(), Start::Never).await {
                    Ok(connection) => Status::Connected(connection),
                    Err(why) if why.needs_update() || matches!(why, Error::WrongMachine(_)) => {
                        Status::Over(why)
                    }
                    // Also a refused key: after a sleep, a program that keeps keys can be locked.
                    Err(why) => Status::Waiting {
                        tried,
                        pause: pause(tried),
                        why,
                    },
                },
                Status::Waiting { tried, pause, .. } => {
                    sleep(pause).await;
                    Status::Trying(tried.saturating_add(1))
                }
                Status::Connected(connection) => return Ok(connection),
                Status::Over(why) => return Err(why),
            }
        }
    }

    async fn over(
        &self,
        address: &str,
        role: Role,
        start: Start,
    ) -> Result<(Connection, MachineId), Error> {
        let cannot = |e: io::Error| Error::Unreachable(format!("cannot run ssh: {e}"));
        let (mut stream, mut ssh) = Ssh::start(self, address, start).map_err(cannot)?;
        let mut buffer = Vec::new();
        let limit = match start {
            Start::Never => LIMIT,
            Start::IfNone => LIMIT_WITH_START,
        };
        let greeted = greet(&mut stream, &mut buffer, role, Expects::Noise);
        let Hello { machine, .. } = match timeout(limit, greeted).await {
            Ok(Ok(hello)) => hello,
            Ok(Err(Error::Ended(_))) => {
                return Err(match ssh.failed(&buffer).await {
                    Failed::NoServer => Error::NoServer,
                    Failed::Other(why) => Error::Unreachable(why),
                });
            }
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                let why = format!("no answer in {} seconds. {}", limit.as_secs(), ssh.said());
                return Err(Error::Unreachable(why.trim_end().to_owned()));
            }
        };
        ssh.works();
        Ok((
            Connection::begin(stream, buffer, Carrier::Ssh(ssh)),
            machine,
        ))
    }

    /// Whether this is the Kea that was there before. The first one is remembered.
    fn check(&self, met: &MachineId) -> Result<(), Error> {
        let cannot = |why: String| Error::Unreachable(why);
        let known = match self.identity().map_err(cannot)? {
            Some(known) => known,
            None => {
                remember(&self.known, met).map_err(|e| {
                    cannot(format!(
                        "cannot remember it in {}: {e}",
                        self.known.display()
                    ))
                })?;
                // Another command can have been first.
                self.identity().map_err(cannot)?.unwrap_or(met.clone())
            }
        };
        match known == *met {
            true => Ok(()),
            false => Err(Error::WrongMachine(format!(
                "another Kea answered: {}, and not {}",
                String::from(met.clone()),
                String::from(known)
            ))),
        }
    }

    /// One error for all addresses. It is only then more than "unreachable" when no address can still turn
    /// out to be the right one.
    fn no_way(&self, failed: Vec<(String, Error)>) -> Error {
        if failed.iter().any(|(_, e)| matches!(e, Error::NoServer)) {
            return Error::NoServer;
        }
        let is_wrong = |(_, e): &(String, Error)| matches!(e, Error::WrongMachine(_));
        let (all, any) = (failed.iter().all(is_wrong), failed.iter().any(is_wrong));
        let mut why: String = (failed.iter())
            .map(|(address, error)| format!("\n  {address}: {error}"))
            .collect();
        if any {
            why += &format!(
                "\nNothing was sent to the other Kea. If the one on {0} is a new one, remember it with: \
                 kea machine forget {0}",
                self.name
            );
        }
        match <[_; 1]>::try_from(failed) {
            Ok([(_, error)]) if error.needs_update() => error,
            _ if all => {
                Error::WrongMachine(format!("this is not the {} from before:{why}", self.name))
            }
            _ => Error::Unreachable(format!("cannot reach {}:{why}", self.name)),
        }
    }
}

/// Half a second, and then each time twice as long.
fn pause(tried: u32) -> Duration {
    let pause = Duration::from_millis(250).saturating_mul(1 << tried.min(10));
    pause.min(LONGEST_PAUSE)
}

/// Whole or not at all, and never in the place of one that is there.
fn remember(path: &Path, id: &MachineId) -> io::Result<()> {
    let folder = path.parent().expect("it is in the folder of the profile");
    let of_profile = folder.parent().expect("the same");
    if let Some(around) = of_profile.parent() {
        fs::create_dir_all(around)?;
    }
    // As the server makes it: nobody else can look into it.
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let new = folder.join(format!(".new-{}", std::process::id()));
    let mut open = OpenOptions::new();
    let mut file = (open.write(true).create(true).truncate(true))
        .mode(0o600)
        .open(&new)?;
    writeln!(file, "{}", String::from(id.clone()))?;
    let linked = match fs::hard_link(&new, path) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        linked => linked,
    };
    fs::remove_file(&new)?;
    linked
}
