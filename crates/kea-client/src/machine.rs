//! Another machine: its addresses, which Kea it is, and the way to it.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use kea_protocol::client::Role;
use kea_protocol::hello::{Hello, MachineId};
use kea_protocol::rpc::Reason;
use kea_protocol::state::There;
use tokio::net::UnixStream;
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

/// A connection that has lived for this long is a good one: when it is lost, the pauses begin anew. As long as
/// the longest pause, so a far side that is sick is never asked more often than one that is dead.
const LIVES: Duration = LONGEST_PAUSE;

/// The way to a machine: every state that it can have. The first one begins with `Trying`. So does a
/// [`Link`] that was lost, or with `Waiting` when it did not live long after the last way back. `Trying`
/// becomes `Connected`, `Waiting`, or `Over`, and `Waiting` becomes `Trying`. The other two are the end of
/// this way.
pub enum Status {
    /// The try with this number, from 1 on.
    Trying(u32),
    /// The try with this number failed, or its connection was lost soon. The next one begins after the pause.
    Waiting {
        tried: u32,
        pause: Duration,
        why: Error,
    },
    Connected(Link),
    /// No try can help: another Kea is there now, or one side needs an update.
    Over(Error),
}

/// A connection to another machine that can come back, always to the same Kea. It counts the tries, also
/// over several ways back, so that nothing asks a far side that is sick again and again.
pub struct Link {
    machine: Machine,
    role: Role,
    connection: Connection,
    since: Instant,
    /// The tries since the last connection that lived. The first one of all has none.
    tried: u32,
}

/// Which Kea a new connection has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Contact {
    /// The first one that was met there. It is remembered from now on.
    First,
    /// The one that is remembered.
    Known,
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
    pub(crate) from: From,
    /// The pane that this program runs in, which each new connection says. `None`: a person.
    pub(crate) caller: Option<Box<There>>,
}

/// Where a machine is from.
#[derive(Clone)]
pub(crate) enum From {
    /// The settings file.
    Settings,
    /// Only its name, which `ssh` gets as the one address.
    Name,
}

impl Machine {
    pub fn all(profile: &Profile) -> Result<Vec<Machine>, String> {
        settings::machines(profile)
    }

    /// The machine of the settings with this name, else the one that `ssh` knows by it. `None`:
    /// the name is in no settings and is nothing that `ssh` takes.
    pub fn named(profile: &Profile, name: &str) -> Result<Option<Machine>, String> {
        let mut all = Machine::all(profile)?.into_iter();
        match all.find(|machine| machine.name == name) {
            Some(machine) => Ok(Some(machine)),
            None => settings::by_ssh_name(profile, name),
        }
    }

    /// The pane that this program says it runs in.
    pub fn caller(&self) -> Option<&There> {
        self.caller.as_deref()
    }

    /// Each connection from now on says that this program runs in that pane.
    pub fn calls_from(&mut self, there: There) {
        self.caller = Some(Box::new(there));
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
    pub async fn connect(&self, role: Role, start: Start) -> Result<(Connection, Contact), Error> {
        let known = self.identity().map_err(Error::Unreachable)?;
        let met = self.meet(role, start, known.as_ref()).await?;
        let contact = match known {
            Some(_) => Contact::Known,
            None => self.remember(&met.machine)?,
        };
        Ok((self.introduce(met).await?, contact))
    }

    /// The first request of a pane. An older server does not know it, and could not hold the pane to what it may
    /// do, so nothing else is asked there.
    async fn introduce(&self, met: Met) -> Result<Connection, Error> {
        let connection = met.begin();
        let Some(there) = self.caller.as_deref().cloned() else {
            return Ok(connection);
        };
        match connection.calls_from(there).await {
            Ok(()) => Ok(connection),
            Err(Error::Refused(refused)) if refused.reason == Reason::UnknownMessage => {
                Err(Error::Unreachable(format!(
                    "the Kea on {} is too old to know which pane calls. Update it there",
                    self.name
                )))
            }
            Err(Error::Ended(why)) => Err(Error::Unreachable(format!(
                "lost {} before anything was asked there: {why}",
                self.name
            ))),
            Err(error) => Err(error),
        }
    }

    /// Connects as [`Machine::connect`] does, for as long as it takes, and tells each state. For a program
    /// that stays open: the machine can sleep now and come later. It starts no server there.
    pub async fn wait(&self, role: Role, mut tell: impl FnMut(&Status)) -> Result<Link, Error> {
        self.reach(&role, Status::Trying(1), None, &mut tell).await
    }

    /// The way to it, from this state to its end. `only`: the one Kea that is right, whatever is remembered.
    async fn reach(
        &self,
        role: &Role,
        mut status: Status,
        only: Option<&MachineId>,
        tell: &mut impl FnMut(&Status),
    ) -> Result<Link, Error> {
        loop {
            tell(&status);
            status = match status {
                Status::Trying(tried) => {
                    let connection = match only {
                        Some(_) => match self.meet(role.clone(), Start::Never, only).await {
                            Ok(met) => self.introduce(met).await,
                            Err(error) => Err(error),
                        },
                        None => (self.connect(role.clone(), Start::Never).await)
                            .map(|(connection, _)| connection),
                    };
                    match connection {
                        Ok(connection) => Status::Connected(Link {
                            tried,
                            ..Link::new(self.clone(), role.clone(), connection)
                        }),
                        Err(why) if why.needs_update() || matches!(why, Error::WrongMachine(_)) => {
                            Status::Over(why)
                        }
                        // Also a refused key: after a sleep, a program that keeps keys can be locked.
                        Err(why) => Status::Waiting {
                            tried,
                            pause: pause(tried),
                            why,
                        },
                    }
                }
                Status::Waiting { tried, pause, .. } => {
                    sleep(pause).await;
                    Status::Trying(tried.saturating_add(1))
                }
                Status::Connected(link) => return Ok(link),
                Status::Over(why) => return Err(why),
            }
        }
    }

    /// `expected`: the only Kea that is right.
    async fn meet(
        &self,
        role: Role,
        start: Start,
        expected: Option<&MachineId>,
    ) -> Result<Met, Error> {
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
                    // Before anything is sent to it.
                    let error = match (met, expected) {
                        (Ok(met), Some(right)) if met.machine != *right => another(&met.machine, right),
                        (Ok(met), _) => return Ok(met),
                        (Err(error), _) => error,
                    };
                    failed.push((address, error));
                    next = Instant::now();
                }
            }
        }
    }

    async fn over(&self, address: &str, role: Role, start: Start) -> Result<Met, Error> {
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
                return Err(match ssh.failed(address, &buffer).await {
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
        Ok(Met {
            stream,
            buffer,
            ssh,
            machine,
        })
    }

    /// The first Kea that was met. Another command can have been first meanwhile.
    fn remember(&self, met: &MachineId) -> Result<Contact, Error> {
        let is_new = remember(&self.known, met).map_err(|e| {
            let path = self.known.display();
            Error::Unreachable(format!("cannot remember it in {path}: {e}"))
        })?;
        if is_new {
            return Ok(Contact::First);
        }
        match self.identity().map_err(Error::Unreachable)? {
            Some(known) if known != *met => Err(another(met, &known)),
            _ => Ok(Contact::Known),
        }
    }

    /// One error for all addresses. An update helps whatever the others said. It is only then "wrong" when no
    /// address can still turn out to be the right one.
    fn no_way(&self, mut failed: Vec<(String, Error)>) -> Error {
        if let Some(at) = failed.iter().position(|(_, e)| e.needs_update()) {
            return failed.swap_remove(at).1;
        }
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
                "\nThe other Kea was asked nothing. When no server ran there, one can have been started. If \
                 the one on {0} is a new one, remember it with: kea machine forget {0}",
                self.name
            );
        }
        if matches!(self.from, From::Name) {
            why += &format!(
                "\n'{}' is in no settings file, so ssh got it as it is. See 'kea machine --help'",
                self.name
            );
        }
        match all {
            true => Error::WrongMachine(format!("this is not the {} from before:{why}", self.name)),
            false => Error::Unreachable(format!("cannot reach {}:{why}", self.name)),
        }
    }
}

/// A server that said hello, and nobody asked anything yet. When it is dropped, its `ssh` ends.
struct Met {
    stream: UnixStream,
    buffer: Vec<u8>,
    ssh: Ssh,
    machine: MachineId,
}

impl Met {
    /// Only for the right one: from now on, something is sent.
    fn begin(mut self) -> Connection {
        self.ssh.works();
        let carrier = Carrier::Ssh(self.ssh);
        Connection::begin(self.stream, self.buffer, carrier, self.machine)
    }
}

impl Link {
    pub fn new(machine: Machine, role: Role, connection: Connection) -> Link {
        Link {
            machine,
            role,
            connection,
            since: Instant::now(),
            tried: 0,
        }
    }

    pub fn machine(&self) -> &Machine {
        &self.machine
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Connects again, for as long as it takes, and tells each state. It starts no server there, and only the
    /// Kea of before is right, whatever is remembered by now. What was asked on the connection before is
    /// not asked again: only the caller knows if it may be.
    pub async fn again(self, lost: Error, mut tell: impl FnMut(&Status)) -> Result<Link, Error> {
        let Link {
            machine,
            role,
            connection,
            since,
            tried,
        } = self;
        let status = match tried {
            1.. if since.elapsed() < LIVES => Status::Waiting {
                tried,
                pause: pause(tried),
                why: lost,
            },
            _ => Status::Trying(1),
        };
        let only = Some(&connection.machine);
        machine.reach(&role, status, only, &mut tell).await
    }
}

fn another(met: &MachineId, expected: &MachineId) -> Error {
    let [met, expected] = [met, expected].map(|id| String::from(id.clone()));
    Error::WrongMachine(format!("another Kea answered: {met}, and not {expected}"))
}

/// Half a second, and then each time twice as long.
fn pause(tried: u32) -> Duration {
    let pause = Duration::from_millis(250).saturating_mul(1 << tried.min(10));
    pause.min(LONGEST_PAUSE)
}

/// Whole or not at all, and never in the place of one that is there. Whether it is there only now.
fn remember(path: &Path, id: &MachineId) -> io::Result<bool> {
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
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
        linked => linked.map(|()| true),
    };
    fs::remove_file(&new)?;
    linked
}
