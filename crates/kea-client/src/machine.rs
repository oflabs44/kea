//! Another machine: its addresses, which Kea it is, and the way to it.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_protocol::client::{
    ALIVE_EVERY, ALIVE_MISSED, Ask, Connections, Event, FromServer, MachineLink,
    QUIET_AFTER_REFUSAL, RequestId, Role, Tell, same_host,
};
use kea_protocol::frame::TooLong;
use kea_protocol::hello::{Hello, MachineId};
use kea_protocol::rpc::Reason;
use kea_protocol::state::There;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, sleep_until, timeout};

use crate::ssh::{Failed, Ssh, login};
use crate::task::Carrier;
use crate::{Connection, Error, Expects, Profile, first, greet, settings};

/// How long an address has until the server there says hello.
const LIMIT: Duration = Duration::from_secs(10);
/// And when a server may start first.
const LIMIT_WITH_START: Duration = Duration::from_secs(30);
/// The next address begins after this, when the one before did not answer yet. So a dead one costs this and
/// not its whole time. The idea is that of RFC 8305 ("Happy Eyeballs"), with a longer time: the order
/// is a wish of the person, and SSH needs several round trips.
const HEAD_START: Duration = Duration::from_secs(1);
/// The most that a connection waits for the server here to hear of it.
const HEARS: Duration = Duration::from_millis(500);

/// The longest pause between two tries.
const LONGEST_PAUSE: Duration = Duration::from_secs(10);

/// So often a pause after a refused sign-in looks whether the server here got through.
const LOOKS: Duration = Duration::from_secs(5);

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
    Connected(Box<Link>),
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
    /// Whether the server here stays connected to it.
    pub(crate) connects: bool,
    /// The socket of the server here, which may have a connection from that machine.
    pub(crate) through: Option<PathBuf>,
    /// The `SSH_AUTH_SOCK` for `ssh`, when that of this process is not the person's.
    pub(crate) agent: Option<OsString>,
    /// Ends the pause before the next try of [`Machine::wait`] and [`Link::again`].
    pub(crate) hurry: Arc<Notify>,
}

/// Where a machine is from.
#[derive(Clone)]
pub(crate) enum From {
    /// The settings file. The server of this socket stays connected to it.
    Settings { server: PathBuf },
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

    /// Another computer of the person's account, with the name that it says it has, which can be any text. It is
    /// reached only over a connection that it made to the server here, so [`Machine::wait_for`] must say which Kea it
    /// is.
    pub fn of_account(profile: &Profile, host: &str, id: &MachineId) -> Result<Machine, String> {
        let mut machine = settings::by_name(profile, host, &String::from(id.clone()))?;
        machine.through(profile.socket()?);
        Ok(machine)
    }

    /// The pane that this program says it runs in.
    pub fn caller(&self) -> Option<&There> {
        self.caller.as_deref()
    }

    /// Each connection from now on says that this program runs in that pane.
    pub fn calls_from(&mut self, there: There) {
        self.caller = Some(Box::new(there));
    }

    /// From now on, a connection that this machine made to the server of this socket is taken first.
    pub fn through(&mut self, socket: PathBuf) {
        self.through = Some(socket);
    }

    /// It is reached only over a connection that it made to here.
    pub fn never_dials(&mut self) {
        self.addresses.clear();
    }

    /// This address is tried first, when it is one of them.
    pub fn first_over(&mut self, address: &str) {
        self.addresses.sort_by_key(|one| one != address);
    }

    /// The program that keeps the keys of the person.
    pub fn uses_agent(&mut self, socket: OsString) {
        self.agent = Some(socket);
    }

    /// A person does not want to wait: a pause ends at once. During a try, the pause after it.
    ///
    /// After a refused sign-in, only this ends the pause before [`QUIET_AFTER_REFUSAL`] is over, and a connection
    /// that the server here gets.
    pub fn hurry(&self) {
        self.hurry.notify_one();
    }

    /// The server here tries at once to connect with it too, if it does not have a connection.
    pub async fn wake_server(&self) {
        if let Some(home) = self.at_home() {
            home.got_through().await;
        }
    }

    fn at_home(&self) -> Option<AtHome> {
        let From::Settings { server } = &self.from else {
            return None;
        };
        Some(AtHome {
            server: server.clone(),
            name: self.name.clone(),
        })
    }

    /// Whether the server here stays connected to it.
    pub fn connects(&self) -> bool {
        self.connects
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
        let home = match met.carrier {
            Carrier::Ssh(_) => self.at_home(),
            Carrier::Socket | Carrier::Back => None,
        };
        if let Some(home) = &home {
            home.got_through().await;
        }
        let connection = met.begin(home);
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

    /// The same, but only this Kea is right, and nothing is remembered.
    pub async fn wait_for(
        &self,
        only: &MachineId,
        role: Role,
        mut tell: impl FnMut(&Status),
    ) -> Result<Link, Error> {
        (self.reach(&role, Status::Trying(1), Some(only), &mut tell)).await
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
                        Ok(connection) => Status::Connected(Box::new(Link {
                            tried,
                            ..Link::new(self.clone(), role.clone(), connection)
                        })),
                        Err(why) if why.needs_update() || matches!(why, Error::WrongMachine(_)) => {
                            Status::Over(why)
                        }
                        // Also a refused key: after a sleep, a program that keeps keys can be locked.
                        Err(why) => Status::Waiting {
                            tried,
                            pause: match why {
                                // The next try can ask the person for their key again.
                                Error::SignInRefused(_) => QUIET_AFTER_REFUSAL,
                                _ => pause(tried),
                            },
                            why,
                        },
                    }
                }
                Status::Waiting { tried, pause, why } => {
                    self.rest(pause, &why).await;
                    Status::Trying(tried.saturating_add(1))
                }
                Status::Connected(link) => return Ok(*link),
                Status::Over(why) => return Err(why),
            }
        }
    }

    /// The pause before the next try.
    async fn rest(&self, pause: Duration, why: &Error) {
        let through = async {
            match self.at_home() {
                Some(home) if matches!(why, Error::SignInRefused(_)) => home.gets_through().await,
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = timeout(pause, self.hurry.notified()) => {}
            () = through => {}
        }
    }

    /// `expected`: the only Kea that is right.
    async fn meet(
        &self,
        role: Role,
        start: Start,
        expected: Option<&MachineId>,
    ) -> Result<Met, Error> {
        let back = match &self.through {
            Some(socket) => self.back(socket, role.clone(), expected).await,
            None => Back::NotAsked,
        };
        let no_back = match back {
            Back::Met(met) => return Ok(*met),
            Back::NotAsked => None,
            Back::None(why) => Some(why),
        };
        let mut left = self.addresses.iter();
        let mut tries = JoinSet::new();
        let mut failed = Vec::new();
        let mut next = Instant::now();
        // The others end with `tries`.
        loop {
            if left.len() == 0 && tries.is_empty() {
                let error = self.no_way(failed, no_back);
                return Err(match self.away(role).await {
                    // It is only known from the way back, so what `ssh` said of its name helps nobody.
                    Some(since) if matches!(error, Error::Unreachable(_)) => {
                        Error::Unreachable(format!(
                            "{} is not connected at the moment: its connection to here was lost {} ago",
                            self.name,
                            lasted(since)
                        ))
                    }
                    _ => error,
                });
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

    /// Since when the server here has no connection from a machine that it knows only by that.
    async fn away(&self, role: Role) -> Option<u64> {
        let (From::Name, Some(socket)) = (&self.from, &self.through) else {
            return None;
        };
        let server = Connection::open(socket, role).await.ok()?;
        // Not of all: that would wake the tries to every other machine, each with its question of `ssh` for a key.
        let reached = Some(self.name.clone());
        let connections: Result<Connections, _> = server.ask(Ask::Connections { reached }).await;
        let from = connections.ok()?.from;
        let it = from.iter().find(|one| same_host(&one.host, &self.name))?;
        match it.link {
            MachineLink::Away { since, .. } => Some(since),
            _ => None,
        }
    }

    /// Over a connection that the machine made to the server here.
    async fn back(&self, socket: &Path, role: Role, expected: Option<&MachineId>) -> Back {
        match timeout(LIMIT_WITH_START, self.join(socket, role, expected)).await {
            Ok(Ok(met)) => Back::Met(Box::new(met)),
            // No server here, or one from before an update.
            Ok(Err(Error::NoServer)) => Back::NotAsked,
            Ok(Err(Error::Refused(refused))) if refused.reason == Reason::UnknownMessage => {
                Back::NotAsked
            }
            Ok(Err(error)) => Back::None(error.to_string()),
            Err(_) => Back::None("it did not answer".to_owned()),
        }
    }

    async fn join(
        &self,
        socket: &Path,
        role: Role,
        expected: Option<&MachineId>,
    ) -> Result<Met, Error> {
        let mut stream = UnixStream::connect(socket)
            .await
            .map_err(|_| Error::NoServer)?;
        let mut buffer = Vec::new();
        greet(
            &mut stream,
            &mut buffer,
            role.clone(),
            Expects::Hello,
            false,
        )
        .await?;
        let ask = Ask::Join {
            name: self.name.clone(),
            machine: expected.cloned(),
        };
        request(&mut stream, &mut buffer, ask).await?;
        // The server there says nothing before our hello.
        let Hello { machine, .. } =
            greet(&mut stream, &mut buffer, role, Expects::Hello, false).await?;
        if expected.is_some_and(|right| machine != *right) {
            return Err(Error::Unreachable("it is another Kea".to_owned()));
        }
        Ok(Met {
            stream,
            buffer,
            carrier: Carrier::Back,
            machine,
            address: None,
        })
    }

    /// Connects to this one Kea, and remembers nothing: for a server that has a line for a pane there.
    pub async fn connect_to(&self, role: Role, only: &MachineId) -> Result<Connection, Error> {
        let met = self.meet(role, Start::Never, Some(only)).await?;
        self.introduce(met).await
    }

    /// Connects over SSH and lends the connection to the server there, which it says to be `own`. It starts no server
    /// there.
    pub async fn lend(&self, own: There) -> Result<Lent, Error> {
        let known = self.identity().map_err(Error::Unreachable)?;
        let role = Role::Server {
            machine: own.machine.clone(),
        };
        let mut met = self.meet(role, Start::Never, known.as_ref()).await?;
        if known.is_none() {
            self.remember(&met.machine)?;
        }
        if met.machine != own.machine {
            request(&mut met.stream, &mut met.buffer, Ask::Lend(own)).await?;
        }
        Ok(Lent { met })
    }

    async fn over(&self, address: &str, role: Role, start: Start) -> Result<Met, Error> {
        let cannot = |e: io::Error| Error::Unreachable(format!("cannot run ssh: {e}"));
        let shares = match (&role, &self.from) {
            // Only what a server lends. It is the one that ends a dead login.
            (Role::Server { .. }, From::Settings { server }) => {
                server.parent().and_then(|folder| login(folder, address))
            }
            _ => None,
        };
        let (mut stream, mut ssh) = Ssh::start(self, address, start, shares).map_err(cannot)?;
        let mut buffer = Vec::new();
        let limit = match start {
            Start::Never => LIMIT,
            Start::IfNone => LIMIT_WITH_START,
        };
        let greeted = greet(&mut stream, &mut buffer, role, Expects::Noise, false);
        let Hello { machine, .. } = match timeout(limit, greeted).await {
            Ok(Ok(hello)) => hello,
            Ok(Err(Error::Ended(_))) => {
                return Err(match ssh.failed(address, &buffer).await {
                    Failed::NoServer => Error::NoServer,
                    Failed::SignIn(why) => Error::SignInRefused(why),
                    Failed::Other(why) => Error::Unreachable(why),
                });
            }
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                ssh.leave_login().await;
                let why = format!("no answer in {} seconds. {}", limit.as_secs(), ssh.said());
                return Err(Error::Unreachable(why.trim_end().to_owned()));
            }
        };
        Ok(Met {
            stream,
            buffer,
            carrier: Carrier::Ssh(ssh),
            machine,
            address: Some(address.to_owned()),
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
    fn no_way(&self, mut failed: Vec<(String, Error)>, no_back: Option<String>) -> Error {
        if let Some(at) = failed.iter().position(|(_, e)| e.needs_update()) {
            return failed.swap_remove(at).1;
        }
        if failed.iter().any(|(_, e)| matches!(e, Error::NoServer)) {
            return Error::NoServer;
        }
        let is_wrong = |(_, e): &(String, Error)| matches!(e, Error::WrongMachine(_));
        let any = failed.iter().any(is_wrong);
        // One without an address can still make a connection to here.
        let all = any && failed.iter().all(is_wrong);
        let refused = |(_, e): &(String, Error)| matches!(e, Error::SignInRefused(_));
        let refused = failed.iter().any(refused);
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
        if let Some(no_back) = no_back {
            why += &format!("\n  a connection from there to here: {no_back}");
        }
        if matches!(self.from, From::Name) && !self.addresses.is_empty() {
            why += &format!(
                "\n'{}' is in no settings file, so ssh got it as it is. See 'kea machine --help'",
                self.name
            );
        }
        match all {
            true => Error::WrongMachine(format!("this is not the {} from before:{why}", self.name)),
            false if refused => Error::SignInRefused(format!("cannot reach {}:{why}", self.name)),
            false => Error::Unreachable(format!("cannot reach {}:{why}", self.name)),
        }
    }
}

/// A server that said hello, and nobody asked anything yet. When it is dropped, its `ssh` ends.
struct Met {
    stream: UnixStream,
    buffer: Vec<u8>,
    carrier: Carrier,
    machine: MachineId,
    /// Which one of the settings answered. None for a connection that came from there.
    address: Option<String>,
}

/// The server of this computer, which stays connected to the machine with this name.
#[derive(Clone)]
pub(crate) struct AtHome {
    server: PathBuf,
    name: String,
}

impl AtHome {
    /// Returns when the server gets a connection to the machine that it did not have. So the keys can be used now. One
    /// that it had all along does not say that: it shares one sign-in.
    async fn gets_through(&self) {
        let mut was = None;
        loop {
            let is = self.is_connected().await;
            if was == Some(false) && is == Some(true) {
                return;
            }
            was = is.or(was);
            sleep(LOOKS).await;
        }
    }

    /// `None`: nobody can say, such as without a server.
    async fn is_connected(&self) -> Option<bool> {
        let server = Connection::open(&self.server, Role::CommandLine)
            .await
            .ok()?;
        let name = self.name.clone();
        let found: Connections = server.ask(Ask::Peek { name }).await.ok()?;
        let link = &found.to.first()?.link;
        Some(matches!(link, MachineLink::Connected { .. }))
    }

    /// Tells it that it can reach the machine now. It can have given up for a while, such as when the program that
    /// keeps the keys was locked. No server here is fine too.
    pub async fn got_through(&self) {
        let says = async {
            let mut stream = UnixStream::connect(&self.server).await?;
            let mut buffer = Vec::new();
            greet(
                &mut stream,
                &mut buffer,
                Role::CommandLine,
                Expects::Hello,
                false,
            )
            .await?;
            let reached = Some(self.name.clone());
            request(&mut stream, &mut buffer, Ask::Connections { reached }).await
        };
        let _ = timeout(HEARS, says).await;
    }
}

/// What the server here had for another machine.
enum Back {
    Met(Box<Met>),
    /// No server here can be asked.
    NotAsked,
    /// It has no connection from there, and why.
    None(String),
}

/// A connection that is lent to the server of another machine. When it is dropped, its `ssh` ends.
pub struct Lent {
    met: Met,
}

impl Lent {
    /// Which Kea it was lent to.
    pub fn machine(&self) -> &MachineId {
        &self.met.machine
    }

    /// The address that it goes over.
    pub fn address(&self) -> Option<&str> {
        self.met.address.as_deref()
    }

    /// Waits until somebody there uses it. Then the stream is a connection from that server, and whoever holds it
    /// holds the second value too. The third one: so many more wait there for another connection.
    pub async fn begun(mut self) -> Result<(UnixStream, Box<dyn Send>, usize), Error> {
        let Met {
            stream,
            buffer,
            carrier,
            ..
        } = &mut self.met;
        let mut alive = interval(ALIVE_EVERY);
        alive.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Turns and not time: while this process sleeps, nobody can be heard.
        let mut missed = 0;
        let waits = loop {
            tokio::select! {
                message = first(stream, buffer, Expects::Hello) => {
                    missed = 0;
                    if let FromServer::Event(Event::Begin { waits }) = message? {
                        break waits;
                    }
                }
                _ = alive.tick() => {
                    missed += 1;
                    if missed > ALIVE_MISSED {
                        if let Carrier::Ssh(ssh) = carrier {
                            ssh.leave_login().await;
                        }
                        return Err(Error::Lost("it said nothing".to_owned()));
                    }
                    send(stream, Tell::Alive {}.encode()).await?;
                }
            }
        };
        send(stream, Tell::Begun {}.encode()).await?;
        if let Carrier::Ssh(ssh) = carrier {
            ssh.works();
        }
        Ok((self.met.stream, Box::new(self.met.carrier), waits))
    }
}

async fn send(stream: &mut UnixStream, frame: Result<Vec<u8>, TooLong>) -> Result<(), Error> {
    let frame = frame.map_err(|e| Error::Lost(e.to_string()))?;
    Ok(stream.write_all(&frame).await?)
}

/// One request, before there is a task.
async fn request(stream: &mut UnixStream, buffer: &mut Vec<u8>, ask: Ask) -> Result<(), Error> {
    send(stream, ask.encode(&RequestId::Number(1))).await?;
    loop {
        match first(stream, buffer, Expects::Hello).await? {
            FromServer::Answer { .. } => return Ok(()),
            FromServer::Refused(refused) => return Err(Error::Refused(refused)),
            _ => {}
        }
    }
}

impl Met {
    /// Only for the right one: from now on, something is sent.
    fn begin(mut self, home: Option<AtHome>) -> Connection {
        if let Carrier::Ssh(ssh) = &mut self.carrier {
            ssh.works();
        }
        Connection::begin(self.stream, self.buffer, self.carrier, self.machine, home)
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

/// How long it is since then, in seconds since 1970, such as `5 min`.
pub fn lasted(since: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    match now.map_or(0, |now| now.as_secs()).saturating_sub(since) {
        seconds @ ..120 => format!("{seconds} s"),
        seconds @ ..7200 => format!("{} min", seconds / 60),
        seconds => format!("{} h", seconds / 3600),
    }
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
