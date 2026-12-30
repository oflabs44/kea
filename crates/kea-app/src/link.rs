//! The connection of the window to one machine, on a thread of its own, so that no machine holds up another.
//! It follows the state of the server, reads the terminals of the panes that the window shows, and calls
//! commands. The way to another machine, and back to it, is that of `kea-client`.

use std::borrow::Cow;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use kea_client::dropped::What;
use kea_client::{
    Command, Computer, Connection, Error, FooterWord, Goes, ImageStep, LinkIs, Look, Machine,
    MachineId, Notification, PaneId, PaneName, PaneStatus, PluginView, ProgramId, Project,
    ProjectKey, Question, Reason, Refused, Role, Stage, StateCopy, Status, Task, Text,
};
use kea_term::Name;
use serde_json::{Map, Value};
use tokio::sync::oneshot::error::TryRecvError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::sleep;

use crate::editor::stream as editor;
use crate::footer;
use crate::had;
use crate::pane::{self, Half, Reader};
use crate::search;

/// Tells the window that there is something to draw.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The pause between two tries to reach the server of this machine. It does not grow, as the pauses for another
/// machine do: a try here is one look at a socket, and signs in nowhere.
const PAUSE_HERE: Duration = Duration::from_secs(1);

/// Where the server is.
pub enum Way {
    /// The socket, and the `kea` that starts its server when the window opens.
    Here {
        socket: PathBuf,
        kea: PathBuf,
        profile: String,
    },
    There {
        machine: Box<Machine>,
        /// For one that the window knows only from the account. `None`: it is in the settings.
        account: Option<OfAccount>,
        /// The folder for what it had: see [`had`].
        had: PathBuf,
    },
}

/// Such a computer says nothing of its local projects, but for the work there of those that are here.
#[derive(Clone)]
pub struct OfAccount {
    /// The only Kea that is right.
    pub machine: MachineId,
    pub here: MachineId,
}

/// The server of a machine as the window knows it. `Connecting` becomes one of the others. `Known` and
/// `Silent` take turns, and become `Away` or `Over` when the connection ends. `Away` becomes `Known`, or
/// `Over`, which is the end. The window starts a server only as it opens: one that is gone later can be one that
/// somebody ended. Each of them becomes `Left` when the computer leaves the account, and `Connecting` when it is there
/// again.
#[derive(Debug, Clone, PartialEq)]
pub enum Server {
    /// The first try, with what it had when an earlier window or this one was connected last.
    Connecting(Option<Arc<Work>>),
    Known(Arc<Work>),
    /// Connected, but nothing has come for 2 seconds: the line is slow, or cut.
    Silent(Arc<Work>),
    /// Not connected, and it tries again by itself.
    Away {
        /// In seconds since 1970.
        since: u64,
        why: String,
        /// As it was last.
        work: Option<Arc<Work>>,
        /// A person wanted a try now, and nobody knows yet what becomes of it.
        is_hurried: bool,
    },
    /// Not connected, and no try can help.
    Over {
        end: End,
        why: String,
        work: Option<Arc<Work>>,
    },
    /// It is not in the account any more, and nothing shows it.
    Left,
}

/// Why no try can help.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum End {
    AnotherKea,
    NeedsUpdate,
}

/// Without the places for guests that have no pane: they are there only for the reports of their tasks.
/// Those that the person sees, and those that they put away. One that they removed is in neither, also while a part of it
/// is left.
fn shown(projects: &[Project]) -> (Vec<Project>, Vec<Project>) {
    let shown = projects.iter().filter(|one| one.stage != Stage::Removed);
    let shown = shown.filter(|one| !one.is_empty_guest_place());
    shown.cloned().partition(|one| one.stage != Stage::Archived)
}

/// What there is on the machine.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Work {
    /// Which Kea it is. A place for guests elsewhere names it.
    pub machine: Option<MachineId>,
    pub projects: Vec<Project>,
    /// Those that are put away. Nothing else here is about them.
    pub archived: Vec<Project>,
    /// How the person ordered the projects. The window follows that of its own machine.
    pub order: Vec<ProjectKey>,
    /// Those that are fixed to the top of the sidebar, in their order there.
    pub top: Vec<ProjectKey>,
    /// The same at the bottom.
    pub bottom: Vec<ProjectKey>,
    /// Those that are folded at the top and in the list.
    pub folded: Vec<ProjectKey>,
    pub statuses: Vec<PaneStatus>,
    /// Those that wait for the person.
    pub questions: Vec<Question>,
    /// The oldest first.
    pub tasks: Vec<Task>,
    /// The newest last.
    pub notifications: Vec<Notification>,
    /// What plugins say in the footer.
    pub footer: Vec<FooterWord>,
    /// What the plugins that run can show in a pane.
    pub views: Vec<PluginView>,
    /// The other computers of the account, as this machine knows them.
    pub computers: Vec<Computer>,
}

impl Server {
    /// What there is now. `None`: nobody knows.
    pub fn now(&self) -> Option<&Arc<Work>> {
        match self {
            Server::Known(work) | Server::Silent(work) => Some(work),
            Server::Connecting(_) | Server::Away { .. } | Server::Over { .. } | Server::Left => {
                None
            }
        }
    }

    /// What there is now, or was when the connection ended.
    pub fn last(&self) -> Option<&Arc<Work>> {
        match self {
            Server::Connecting(work) | Server::Away { work, .. } | Server::Over { work, .. } => {
                work.as_ref()
            }
            _ => self.now(),
        }
    }

    /// What is wrong with the connection, in two words.
    pub fn trouble(&self) -> Option<&'static str> {
        Some(match self {
            Server::Known(_) | Server::Left => return None,
            Server::Connecting(_)
            | Server::Away {
                is_hurried: true, ..
            } => "Connecting…",
            Server::Silent(_) => "No answer",
            Server::Away { .. } => "Not connected",
            Server::Over { end, .. } => match end {
                End::AnotherKea => "Another Kea",
                End::NeedsUpdate => "Needs an update",
            },
        })
    }

    /// The same with the reason. `time`: as [`footer::time`].
    pub fn reason(&self, time: u64) -> Option<String> {
        match self {
            Server::Known(_) | Server::Connecting(_) | Server::Left => None,
            Server::Silent(_) => Some("Nothing has come from it for 2 seconds.".to_owned()),
            Server::Away { since, why, .. } => {
                let passed = footer::passed(*since, time);
                Some(format!(
                    "Not connected for {passed}. Kea tries again by itself.\n{why}"
                ))
            }
            Server::Over { why, .. } => Some(why.clone()),
        }
    }
}

/// The connection as a pane needs it.
#[derive(Clone)]
pub enum Line {
    Up(Connection),
    /// A new one comes. This is for the person.
    Down(String),
    /// None comes any more, for this reason.
    Over(String),
}

/// What the window wants from the server.
pub enum Want {
    Show(PaneId, Box<Reader>),
    /// The same for a pane with an editor.
    Edit(PaneId, Box<editor::Reader>),
    /// Searches until the panel closes.
    Pick(Box<search::Reader>),
    Copy(Copies),
    /// Gets a file of the machine.
    Fetch(Fetch),
    /// Connects with the machine now, without a pause. When the window is connected, the server of this computer does.
    Connect,
    /// Calls a command. When the server refuses it, `failed` hears why.
    Call {
        command: Cow<'static, str>,
        args: Map<String, Value>,
        failed: Box<dyn FnOnce(String) + Send>,
        /// Gets the result when the window has what the command did, or why the server refused it. Goes when the connection ends.
        done: oneshot::Sender<Result<Map<String, Value>, Refused>>,
    },
}

/// What a person dropped or pasted on a terminal, and what its machine does not have as a file yet.
pub struct Copies {
    pub pane: PaneId,
    /// The one that the pane had at the drop.
    pub program: ProgramId,
    pub what: What,
    /// The name of the machine of the pane.
    pub there: String,
    /// How much is there. It goes at the end, also after a failure.
    pub percent: watch::Sender<u64>,
    /// Hears why, for the person.
    pub failed: Box<dyn FnOnce(String) + Send>,
}

/// What becomes of a file of the machine here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gets {
    /// The window keeps it with the other images.
    Image,
    /// A copy, for an app of this computer.
    Document,
}

#[derive(Debug)]
pub enum Got {
    Image(Name),
    Document(PathBuf),
}

/// A file for a link that somebody opened.
pub struct Fetch {
    pub file: PathBuf,
    pub gets: Gets,
    /// How much is here. It goes at the end, also after a failure.
    pub percent: watch::Sender<u64>,
    /// An error is for the person.
    pub done: oneshot::Sender<Result<Got, String>>,
}

/// Of a command. When it is in, the window has the state from after it.
pub struct Answer(pub oneshot::Receiver<Result<Map<String, Value>, Refused>>);

/// How a command ended.
pub enum Ended {
    Did(Map<String, Value>),
    /// And why.
    Refused(Refused),
    /// The connection ended. Nobody knows if it was done.
    Lost,
}

impl Answer {
    /// `None`: not yet.
    pub fn take(&mut self) -> Option<Ended> {
        match self.0.try_recv() {
            Ok(Ok(result)) => Some(Ended::Did(result)),
            Ok(Err(why)) => Some(Ended::Refused(why)),
            Err(TryRecvError::Closed) => Some(Ended::Lost),
            Err(TryRecvError::Empty) => None,
        }
    }

    pub fn is_in(&mut self) -> bool {
        self.take().is_some()
    }
}

pub struct Link {
    pub server: watch::Receiver<Server>,
    /// The commands of the server. `None`: it did not say them yet.
    pub commands: watch::Receiver<Option<Arc<Vec<Command>>>>,
    /// The home folder of the person on another machine. `None`: its server did not say it yet.
    pub home: watch::Receiver<Option<PathBuf>>,
    /// Where the server wants the window to go. A tab stays unseen until the state has it.
    pub shows: watch::Receiver<Option<Goes>>,
    /// What commands want of the large image in the window.
    pub images: mpsc::UnboundedReceiver<ImageStep>,
    /// What commands want to open here.
    pub links: mpsc::UnboundedReceiver<(String, Option<LinkIs>)>,
    want: mpsc::UnboundedSender<Want>,
}

impl Link {
    /// `look`: how the window looks, for the programs that ask.
    pub fn open(way: Way, look: watch::Receiver<Look>, wake: Wake) -> Result<Link, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let (tell, server) = watch::channel(Server::Connecting(None));
        let (list, commands) = watch::channel(None);
        let (goes, shows) = watch::channel(None);
        let (step, images) = mpsc::unbounded_channel();
        let (opens, links) = mpsc::unbounded_channel();
        let (is_home, home) = watch::channel(None);
        let (want, wanted) = mpsc::unbounded_channel();
        let follower = Follower {
            goes,
            step,
            opens,
            wanted,
            look,
            tell,
            commands: list,
            home: is_home,
            line: watch::Sender::new(Line::Down("Connecting…".to_owned())),
            wake,
            copy: StateCopy::default(),
            readers: JoinSet::new(),
            machine: match &way {
                Way::Here { .. } => None,
                Way::There { machine, .. } => Some(Machine::clone(machine)),
            },
            had: None,
            account: match &way {
                Way::There { account, .. } => account.clone(),
                Way::Here { .. } => None,
            },
        };
        std::thread::spawn(move || runtime.block_on(follower.run(way)));
        Ok(Link {
            server,
            commands,
            home,
            shows,
            images,
            links,
            want,
        })
    }

    /// Without a server: the test says what the server has, and gets what the window wants.
    #[cfg(test)]
    pub fn fake() -> (Link, watch::Sender<Server>, mpsc::UnboundedReceiver<Want>) {
        let (tell, server) = watch::channel(Server::Connecting(None));
        let (want, wanted) = mpsc::unbounded_channel();
        let commands = watch::channel(None).1;
        let link = Link {
            server,
            commands,
            home: watch::channel(None).1,
            shows: watch::channel(None).1,
            images: mpsc::unbounded_channel().1,
            links: mpsc::unbounded_channel().1,
            want,
        };
        (link, tell, wanted)
    }

    /// Ends the connection and all tries.
    pub fn close(&mut self) {
        self.want = mpsc::unbounded_channel().0;
    }

    /// False: the connection has ended, and none comes any more.
    pub fn want(&self, what: Want) -> bool {
        self.want.send(what).is_ok()
    }
}

/// The side of the thread.
struct Follower {
    wanted: mpsc::UnboundedReceiver<Want>,
    look: watch::Receiver<Look>,
    tell: watch::Sender<Server>,
    commands: watch::Sender<Option<Arc<Vec<Command>>>>,
    home: watch::Sender<Option<PathBuf>>,
    goes: watch::Sender<Option<Goes>>,
    step: mpsc::UnboundedSender<ImageStep>,
    opens: mpsc::UnboundedSender<(String, Option<LinkIs>)>,
    line: watch::Sender<Line>,
    wake: Wake,
    copy: StateCopy,
    readers: JoinSet<()>,
    /// `None`: this one.
    machine: Option<Machine>,
    /// Of another machine, once the window knows which Kea it is.
    had: Option<had::File>,
    account: Option<OfAccount>,
}

/// The window is gone.
struct Closed;

impl Follower {
    async fn run(mut self, way: Way) {
        let end = match way {
            Way::Here {
                socket,
                kea,
                profile,
            } => match self.meanwhile(start(&kea, &profile)).await {
                Ok(not_started) => self.here(&socket, not_started).await,
                Err(closed) => Err(closed),
            },
            Way::There { machine, had, .. } => self.there(&machine, &had).await,
        };
        let Ok((end, why)) = end else { return };
        let why = clean(&why);
        self.line
            .send_replace(Line::Over(format!("Not connected: {why}")));
        let work = self.tell.borrow().last().cloned();
        self.says(Server::Over { end, why, work });
        let Follower {
            wanted,
            line: _line,
            mut readers,
            ..
        } = self;
        drop(wanted);
        // Each pane says it too.
        while readers.join_next().await.is_some() {}
    }

    /// Again and again, but only to the Kea of before: in another one, the same numbers are other panes.
    /// `not_started`: why the start as the window opened failed. It says more than that no server runs.
    async fn here(
        &mut self,
        socket: &Path,
        mut not_started: Option<String>,
    ) -> Result<(End, String), Closed> {
        let mut known = None;
        let mut since = footer::time();
        loop {
            let opens = Connection::open(socket, Role::App);
            let error = match self.meanwhile(opens).await? {
                Ok(connection) => {
                    let met = connection.identity();
                    if *known.get_or_insert_with(|| met.clone()) != *met {
                        let why = "another Kea runs on this machine now. Open a new window for it";
                        return Ok((End::AnotherKea, why.to_owned()));
                    }
                    not_started = None;
                    let lost = self.follow(&connection).await?;
                    since = footer::time();
                    let says = "Lost the Kea server. The window connects again when it runs";
                    self.line.send_replace(Line::Down(says.to_owned()));
                    lost
                }
                Err(error) => error,
            };
            if let Some(end) = end(&error) {
                return Ok((end, error.to_string()));
            }
            let error = match (error, &not_started) {
                (Error::NoServer, Some(why)) => Error::Unreachable(why.clone()),
                (error, _) => error,
            };
            away(&self.tell, &self.wake, since, &error);
            self.meanwhile(sleep(PAUSE_HERE)).await?;
        }
    }

    async fn there(&mut self, machine: &Machine, folder: &Path) -> Result<(End, String), Closed> {
        let account = self.account.clone();
        let only = account.as_ref().map(|account| &account.machine);
        let known = only.cloned().or(machine.identity().ok().flatten());
        self.had = known.map(|known| had::File::new(folder, &known));
        // From when it was in the settings, it can have local projects.
        let may_show = |work: &Work| match &account {
            Some(OfAccount { here, .. }) => {
                (work.projects.iter()).all(|project| project.is_shown_to(Some(here)))
            }
            None => true,
        };
        let before = self.had.as_mut().and_then(had::File::read);
        let before = before.filter(|(_, work)| may_show(work));
        if before.is_none() {
            self.had.iter_mut().for_each(had::File::remove);
        }
        let start = before.as_ref().map_or_else(footer::time, |(seen, _)| *seen);
        if let Some((_, work)) = before {
            self.says(Server::Connecting(Some(Arc::new(work))));
        }
        let (tell, wake, line) = (self.tell.clone(), self.wake.clone(), self.line.clone());
        let says = format!(
            "{} is not connected. Kea connects by itself",
            machine.name()
        );
        let tries = move |status: &Status| {
            if let Status::Waiting { why, .. } = status {
                // A row that is only remembered can be open already.
                line.send_replace(Line::Down(says.clone()));
                away(&tell, &wake, start, why);
            }
        };
        let first = async {
            match only {
                Some(only) => machine.wait_for(only, Role::App, tries).await,
                None => machine.wait(Role::App, tries).await,
            }
        };
        let mut link = self.meanwhile(first).await?;
        loop {
            let lost = match link {
                Ok(ref link) => {
                    self.asks_home(link.connection().clone());
                    let met = link.connection().identity();
                    if !self.had.as_ref().is_some_and(|had| had.is_of(met)) {
                        self.had = Some(had::File::new(folder, met));
                    }
                    self.follow(link.connection()).await?
                }
                Err(error) => {
                    let end = end(&error).expect("else kea-client tries again");
                    return Ok((end, error.to_string()));
                }
            };
            let name = machine.name();
            let says = format!("Lost the connection to {name}. Kea connects again by itself");
            self.line.send_replace(Line::Down(says));
            match &lost {
                // That computer limits this one now, so nothing of it may show.
                Error::Refused(refused) if refused.reason == Reason::NotAllowed => self.forget(),
                _ => self.had.iter_mut().for_each(had::File::ends),
            }
            let now = footer::time();
            away(&self.tell, &self.wake, now, &lost);
            let (tell, wake) = (self.tell.clone(), self.wake.clone());
            let tries = move |status: &Status| {
                if let Status::Waiting { why, .. } = status {
                    away(&tell, &wake, now, why);
                }
            };
            link = match link {
                Ok(link) => self.meanwhile(link.again(lost, tries)).await?,
                Err(error) => Err(error),
            };
        }
    }

    /// Waits for a connection. A command that the window calls until then is lost, and the window hears it.
    async fn meanwhile<T>(&mut self, connects: impl Future<Output = T>) -> Result<T, Closed> {
        tokio::pin!(connects);
        loop {
            tokio::select! {
                link = &mut connects => return Ok(link),
                want = self.wanted.recv() => match want {
                    None => return Err(Closed),
                    Some(Want::Show(pane, reader)) => self.show(pane, *reader),
                    Some(Want::Edit(pane, reader)) => self.show(pane, *reader),
                    Some(Want::Pick(reader)) => self.pick(*reader),
                    Some(Want::Call { .. } | Want::Fetch(_)) => (self.wake)(),
                    Some(Want::Connect) => self.hurry(),
                    Some(Want::Copy(Copies { there, failed, percent, .. })) => {
                        failed(format!("{there} is not connected, so nothing was pasted."));
                        drop(percent);
                        (self.wake)();
                    }
                },
            }
        }
    }

    fn forget(&mut self) {
        self.had.iter_mut().for_each(had::File::remove);
        self.copy = StateCopy::default();
        // Whoever comes next says what is wrong.
        self.tell.send_if_modified(|now| {
            *now = Server::Connecting(None);
            false
        });
    }

    fn hurry(&self) {
        let Some(machine) = &self.machine else {
            return;
        };
        machine.hurry();
        let mut now = self.tell.borrow().clone();
        if let Server::Away { is_hurried, .. } = &mut now {
            *is_hurried = true;
            self.says(now);
        }
    }

    fn show(&mut self, pane: PaneId, reader: impl Half) {
        let (line, wake) = (self.line.subscribe(), self.wake.clone());
        self.readers.spawn(pane::keep(reader, line, pane, wake));
    }

    fn pick(&mut self, reader: search::Reader) {
        let (line, wake) = (self.line.subscribe(), self.wake.clone());
        self.readers.spawn(search::keep(reader, line, wake));
    }

    fn says(&self, now: Server) {
        says(&self.tell, &self.wake, now);
    }

    /// The list of folders begins at home, and says where that is.
    fn asks_home(&self, connection: Connection) {
        let (home, wake) = (self.home.clone(), self.wake.clone());
        tokio::spawn(async move {
            let found = connection.call("pick.folders".to_owned(), Map::new()).await;
            let folder = found.ok().map(|mut found| found.result["folder"].take());
            let folder = folder.and_then(|folder| serde_json::from_value::<Text>(folder).ok());
            if let Some(folder) = folder {
                home.send_replace(Some(OsString::from(folder).into()));
                wake();
            }
        });
    }

    /// Until the connection ends, which is the error.
    async fn follow(&mut self, connection: &Connection) -> Result<Error, Closed> {
        connection.looks(self.look.borrow_and_update().clone());
        let after = self.copy.position().cloned();
        let changes = match self.account.is_some() {
            true => connection.subscribe_account(after).await,
            false => connection.subscribe(after).await,
        };
        let mut changes = match changes {
            Ok(changes) => changes,
            // It would say more than it may, so the window does not ask in another way.
            Err(Error::Refused(refused)) if refused.reason == Reason::UnknownMessage => {
                let why =
                    "the Kea there is too old to show its projects of the account. Update it there";
                return Ok(Error::Unreachable(why.to_owned()));
            }
            Err(error) => return Ok(error),
        };
        self.line.send_replace(Line::Up(connection.clone()));
        let (asks, commands, wake) = (connection.clone(), self.commands.clone(), self.wake.clone());
        tokio::spawn(async move {
            if let Ok(all) = asks.commands().await {
                commands.send_replace(Some(Arc::new(all)));
                wake();
            }
        });
        let mut silent = connection.silent();
        let mut shows = connection.shows();
        let mut images = connection.image_steps();
        let mut links = connection.links();
        // The revision that the window has. Of this connection only: after a new start of the server, the
        // numbers mean something else.
        let (has, _) = watch::channel(0);
        loop {
            tokio::select! {
                changed = changes.next() => {
                    let changed = match changed {
                        Ok(changed) => changed,
                        Err(error) => return Ok(error),
                    };
                    if let Err(error) = self.copy.apply(changed) {
                        self.copy = StateCopy::default();
                        return Ok(error);
                    }
                    let (projects, archived) = shown(self.copy.projects());
                    let tasks = self.copy.tasks().iter();
                    let away = self.copy.projects().iter();
                    let away: Vec<_> = away.filter(|one| one.stage.is_away()).collect();
                    let is_seen = |task: &&Task| away.iter().all(|one| one.id != task.project);
                    let tasks = tasks.filter(is_seen).cloned().collect();
                    let work = Arc::new(Work {
                        machine: Some(connection.identity().clone()),
                        projects,
                        archived,
                        order: self.copy.order().to_vec(),
                        top: self.copy.top().to_vec(),
                        bottom: self.copy.bottom().to_vec(),
                        folded: self.copy.folded().to_vec(),
                        statuses: self.copy.statuses().to_vec(),
                        questions: self.copy.questions().to_vec(),
                        tasks,
                        notifications: self.copy.notifications().to_vec(),
                        footer: self.copy.footer().to_vec(),
                        views: self.copy.views().to_vec(),
                        computers: self.copy.computers().to_vec(),
                    });
                    if let Some(had) = &mut self.had {
                        had.has(&work);
                    }
                    self.says(Server::Known(work));
                    has.send_replace(self.copy.position().map_or(0, |position| position.revision));
                }
                Ok(()) = self.look.changed() => {
                    connection.looks(self.look.borrow_and_update().clone());
                }
                Ok(()) = shows.changed() => {
                    self.goes.send_replace(shows.borrow_and_update().clone());
                    (self.wake)();
                }
                Ok(step) = images.recv() => {
                    let _ = self.step.send(step);
                    (self.wake)();
                }
                Ok(target) = links.recv() => {
                    let _ = self.opens.send(target);
                    (self.wake)();
                }
                Ok(()) = silent.changed() => {
                    let is_silent = *silent.borrow_and_update();
                    let work = self.tell.borrow().now().cloned();
                    if let Some(work) = work {
                        self.says(match is_silent {
                            true => Server::Silent(work),
                            false => Server::Known(work),
                        });
                    }
                }
                want = self.wanted.recv() => match want {
                    None => return Err(Closed),
                    Some(Want::Show(pane, reader)) => self.show(pane, *reader),
                    Some(Want::Edit(pane, reader)) => self.show(pane, *reader),
                    Some(Want::Pick(reader)) => self.pick(*reader),
                    Some(Want::Connect) => {
                        if let Some(machine) = self.machine.clone() {
                            tokio::spawn(async move { machine.wake_server().await });
                        }
                    }
                    Some(Want::Copy(copies)) => {
                        tokio::spawn(copy(connection.clone(), copies, self.wake.clone()));
                    }
                    Some(Want::Fetch(wanted)) => {
                        tokio::spawn(fetch(connection.clone(), wanted, self.wake.clone()));
                    }
                    Some(Want::Call { command, args, failed, done }) => {
                        let (connection, wake) = (connection.clone(), self.wake.clone());
                        let mut has = has.subscribe();
                        tokio::spawn(async move {
                            match connection.call(command.into_owned(), args).await {
                                Ok(called) => {
                                    let has = has.wait_for(|has| *has >= called.revision).await;
                                    if has.is_ok() {
                                        let _ = done.send(Ok(called.result));
                                    }
                                }
                                Err(Error::Refused(refused)) => {
                                    failed(refused.why.clone());
                                    let _ = done.send(Err(refused));
                                }
                                // The connection ended, and each pane says so.
                                Err(_) => drop(done),
                            }
                            wake();
                        });
                    }
                },
            }
        }
    }
}

async fn copy(connection: Connection, copies: Copies, wake: Wake) {
    let Copies {
        pane,
        program,
        what,
        there,
        percent,
        failed,
    } = copies;
    let says = |now| {
        if percent.send_if_modified(|before| std::mem::replace(before, now) != now) {
            wake();
        }
    };
    let to = (PaneName::Id(pane), Some(program));
    if let Err(why) = kea_client::dropped::copy(&connection, to, what, &there, says).await {
        failed(why);
    }
    drop(percent);
    wake();
}

async fn fetch(connection: Connection, wanted: Fetch, wake: Wake) {
    let Fetch {
        file,
        gets,
        percent,
        done,
    } = wanted;
    let says = |now| {
        if percent.send_if_modified(|before| std::mem::replace(before, now) != now) {
            wake();
        }
    };
    let path = Text::from(file.clone().into_os_string());
    let got = match connection.file(path, says).await {
        Err(why) => Err(why),
        Ok(bytes) => {
            // Both can take a while, and all panes have this thread.
            let keeps = spawn_blocking(move || match gets {
                Gets::Image => crate::image::keep_file(&bytes).map(Got::Image),
                Gets::Document => {
                    let name = file.file_name().and_then(|name| name.to_str());
                    let name = name.ok_or("its name is no text")?;
                    let copy = crate::links::keep_copy(name, &bytes);
                    copy.map(Got::Document).map_err(|e| e.to_string())
                }
            });
            keeps.await.unwrap_or_else(|e| Err(e.to_string()))
        }
    };
    let _ = done.send(got);
    drop(percent);
    wake();
}

/// `kea server start`, which does nothing when a server runs. `Some`: why there is none.
async fn start(kea: &Path, profile: &str) -> Option<String> {
    let ran = tokio::process::Command::new(kea)
        .args(["--profile", profile, "server", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .await;
    match ran {
        Ok(ran) if ran.status.success() => None,
        Ok(ran) => Some(String::from_utf8_lossy(&ran.stderr).trim().to_owned()),
        Err(e) => Some(format!("cannot run {}: {e}", kea.display())),
    }
}

fn says(tell: &watch::Sender<Server>, wake: &Wake, now: Server) {
    let is_new = tell.send_if_modified(|before| {
        let is_new = *before != now;
        *before = now;
        is_new
    });
    if is_new {
        wake();
    }
}

fn away(tell: &watch::Sender<Server>, wake: &Wake, since: u64, why: &Error) {
    let work = tell.borrow().last().cloned();
    let why = clean(&why.to_string());
    let is_hurried = false;
    says(
        tell,
        wake,
        Server::Away {
            since,
            why,
            work,
            is_hurried,
        },
    );
}

/// `None`: another try can help.
fn end(error: &Error) -> Option<End> {
    match error {
        Error::WrongMachine(_) => Some(End::AnotherKea),
        Error::ServerTooOld(_) | Error::ServerTooNew(_) => Some(End::NeedsUpdate),
        _ => None,
    }
}

/// What a terminal would obey has no place in the window.
pub fn plain(why: &str) -> String {
    why.replace(|c: char| c.is_control() && c != '\n', "\u{fffd}")
}

/// `ssh` and the other machine can say anything.
pub fn clean(why: &str) -> String {
    let why = plain(why);
    let mut letters = why.chars();
    // It begins a sentence here.
    (letters.next().into_iter().flat_map(char::to_uppercase))
        .chain(letters)
        .collect()
}

/// The arguments of a command about a pane.
pub fn about(pane: PaneId) -> Map<String, Value> {
    let pane = serde_json::json!(PaneName::Id(pane));
    Map::from_iter([("pane".to_owned(), pane)])
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Instant;

    use kea_client::theme::Colours;
    use kea_term::{MouseAction, MouseButton, MouseEvent};

    use super::*;
    use crate::layout::{self, Rect};
    use crate::pane::{Contact, INPUT_DROPPED, Pane, Tell};
    use crate::theme::{Theme, look};

    const LIMIT: Duration = Duration::from_secs(20);

    fn eventually(what: &str, is: impl Fn() -> bool) {
        let until = Instant::now() + LIMIT;
        while !is() {
            assert!(Instant::now() < until, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A server of this machine that says what the test wants.
    struct Fake {
        folder: PathBuf,
        link: Link,
    }

    impl Fake {
        /// The window is there before the server.
        fn new(name: &str) -> Fake {
            let folder = std::env::temp_dir().join(format!("kea-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            let link = Link::open(
                Way::Here {
                    socket: folder.join("socket"),
                    // There is none: the test brings the server.
                    kea: folder.join("kea"),
                    profile: "dev".to_owned(),
                },
                watch::channel(look(&Colours::of_kea())).1,
                Arc::new(|| {}),
            )
            .unwrap();
            let fake = Fake { folder, link };
            fake.until(|server| matches!(server, Server::Away { .. }));
            fake
        }

        fn until(&self, is: impl Fn(&Server) -> bool) {
            eventually("the window knows it", || is(&self.link.server.borrow()));
        }

        /// It starts, the window comes, and both say hello.
        fn starts(&self, machine: char) -> UnixStream {
            let socket = self.folder.join("socket");
            let _ = std::fs::remove_file(&socket);
            let listener = UnixListener::bind(&socket).unwrap();
            listener.set_nonblocking(true).unwrap();
            let came = std::cell::OnceCell::new();
            eventually("the window comes", || {
                listener
                    .accept()
                    .is_ok_and(|(stream, _)| came.set(stream).is_ok())
            });
            let mut stream = came.into_inner().unwrap();
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(LIMIT)).unwrap();
            hears(&mut stream).unwrap();
            let machine = machine.to_string().repeat(32);
            let hello = format!(
                r#"{{"versions":{{"version":1,"oldest":1}},"role":"server","machine":"{machine}","build":"7.7.7"}}"#
            );
            says(&mut stream, 1, &hello);
            stream
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.folder.join("socket"));
            let _ = std::fs::remove_dir(&self.folder);
        }
    }

    fn says(stream: &mut UnixStream, kind: u8, text: &str) {
        let len = u32::try_from(text.len() + 1).unwrap().to_be_bytes();
        let frame = [&len[..], &[kind], text.as_bytes()].concat();
        stream.write_all(&frame).unwrap();
    }

    /// The next message. An error: there is none.
    fn hears(stream: &mut UnixStream) -> std::io::Result<Vec<u8>> {
        let mut len = [0; 4];
        stream.read_exact(&mut len)?;
        let mut frame = vec![0; u32::from_be_bytes(len) as usize];
        stream.read_exact(&mut frame)?;
        Ok(frame.split_off(1))
    }

    /// Answers the next question, which is this one. Gives what was asked.
    fn answers(stream: &mut UnixStream, method: &str, with: &str) -> Value {
        let asked: Value = serde_json::from_slice(&hears(stream).unwrap()).unwrap();
        assert_eq!(asked["method"], method);
        let id = &asked["id"];
        says(
            stream,
            2,
            &format!(r#"{{"jsonrpc":"2.0","id":{id},{with}}}"#),
        );
        asked
    }

    const DONE: &str = r#""result":{}"#;

    /// The window says how it looks, and follows the state.
    fn follows(stream: &mut UnixStream) {
        let look: Value = serde_json::from_slice(&hears(stream).unwrap()).unwrap();
        assert_eq!(look["method"], "window.look");
        answers(stream, "events.subscribe", DONE);
    }

    #[test]
    fn the_window_comes_back_to_the_server_of_this_machine_but_not_to_another_kea() {
        let fake = Fake::new("back");
        for _ in 0..2 {
            follows(&mut fake.starts('1'));
        }
        assert!(hears(&mut fake.starts('2')).is_err(), "it asks another Kea");
        let is_another = |server: &Server| {
            matches!(
                server,
                Server::Over {
                    end: End::AnotherKea,
                    ..
                }
            )
        };
        fake.until(is_another);
    }

    /// The server is back, and does not have the worker of the pane yet.
    #[test]
    fn what_one_types_in_a_lost_pane_does_not_come_later() {
        let fake = Fake::new("late");
        let (pane, reader) = Pane::new(Theme::default().terminal()).unwrap();
        let at = Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        };
        pane.resize(layout::size(at, layout::ROOM, (10.0, 20.0), 1.0));
        assert!(fake.link.want(Want::Show(PaneId(1), Box::new(reader))));
        let mut server = fake.starts('1');
        follows(&mut server);
        answers(&mut server, "stream.attach", DONE);
        drop(server);
        eventually("it is lost", || {
            matches!(pane.shown().contact, Contact::Lost(_))
        });
        let mut server = fake.starts('1');
        follows(&mut server);
        let no = r#""error":{"code":109,"message":"not yet","data":{"reason":"no_answer"}}"#;
        answers(&mut server, "stream.attach", no);
        pane.tell(Tell::Input(Box::new(|_| Ok(b"late".to_vec()))));
        eventually("it is dropped", || {
            pane.shown().trouble.as_deref() == Some(INPUT_DROPPED)
        });
    }

    #[test]
    fn files_for_an_older_server_are_refused_in_plain_words() {
        let fake = Fake::new("dropped");
        let mut server = fake.starts('1');
        follows(&mut server);
        let file = std::env::temp_dir().join(format!("kea-drop-{}.png", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        let (hears_why, said) = std::sync::mpsc::channel();
        let copies = Copies {
            pane: PaneId(1),
            program: ProgramId(1),
            what: What::Files(vec![file.clone()]),
            there: "pc".to_owned(),
            percent: watch::Sender::new(0),
            failed: Box::new(move |why| hears_why.send(why).unwrap()),
        };
        assert!(fake.link.want(Want::Copy(copies)));
        let no = r#""error":{"code":-32601,"message":"no such method","data":{"reason":"unknown_message"}}"#;
        // The list of the commands and the home can be asked for before it.
        let id = loop {
            let asked: Value = serde_json::from_slice(&hears(&mut server).unwrap()).unwrap();
            if asked["method"] == "drop.begin" {
                break asked["id"].clone();
            }
        };
        let no = format!(r#"{{"jsonrpc":"2.0","id":{id},{no}}}"#);
        says(&mut server, 2, &no);
        let why = said.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            why.contains("pc is too old") && why.contains("Nothing was pasted"),
            "{why}"
        );
        std::fs::remove_file(file).unwrap();
    }

    /// Else the program believes for ever that the button is down.
    #[test]
    fn a_program_gets_a_release_again_that_the_server_did_not_take() {
        let fake = Fake::new("release");
        let (mut pane, reader) = Pane::new(Theme::default().terminal()).unwrap();
        let at = Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        };
        pane.resize(layout::size(at, layout::ROOM, (10.0, 20.0), 1.0));
        assert!(fake.link.want(Want::Show(PaneId(1), Box::new(reader))));
        // The pane shows a program that asked for the mouse.
        let shows = || {
            let mut server = fake.starts('1');
            follows(&mut server);
            let asked = answers(&mut server, "stream.attach", DONE);
            let stream = asked["params"]["stream"].as_u64().unwrap();
            let asks = "\x1b[?1002h\x1b[?1006h";
            let screen = format!(
                r#"{{"jsonrpc":"2.0","method":"stream.screen","params":{{"stream":{stream},"size":{{"cols":80,"rows":24,"cell_width":0,"cell_height":0}},"bytes":{},"lost":false}}}}"#,
                asks.len()
            );
            says(&mut server, 2, &screen);
            let id = String::from_utf8(stream.to_be_bytes().to_vec()).unwrap();
            says(&mut server, 6, &(id + asks));
            (server, stream)
        };
        // The next input, without its stream. Between them, the window says what it took.
        let typed = |server: &mut UnixStream| loop {
            let frame = hears(server).unwrap();
            if frame.first() != Some(&b'{') {
                break String::from_utf8(frame[8..].to_vec()).unwrap();
            }
        };
        let mut mouse = |action| {
            let event = MouseEvent {
                action,
                at: (2.5, 1.5),
                shift: false,
                ctrl: false,
                alt: false,
            };
            pane.mouse(vec![event]);
        };
        let release = "\x1b[<0;3;2m";
        let (mut server, _) = shows();
        mouse(MouseAction::Press(MouseButton::Left));
        assert_eq!(typed(&mut server), "\x1b[<0;3;2M");
        mouse(MouseAction::Release(MouseButton::Left));
        assert_eq!(typed(&mut server), release);
        drop(server);
        let (mut server, stream) = shows();
        assert_eq!(typed(&mut server), release);
        let taken = format!(
            r#"{{"jsonrpc":"2.0","method":"stream.taken","params":{{"stream":{stream},"bytes":{}}}}}"#,
            release.len()
        );
        says(&mut server, 2, &taken);
        drop(server);
        // It has it now.
        let (mut server, _) = shows();
        mouse(MouseAction::Press(MouseButton::Right));
        assert_eq!(typed(&mut server), "\x1b[<2;3;2M");
    }
}
