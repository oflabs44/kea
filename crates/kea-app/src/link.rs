//! The connection of the window to one machine, on a thread of its own, so that no machine holds up another.
//! It follows the state of the server, reads the terminals of the panes that the window shows, and calls
//! commands. The way to another machine, and back to it, is that of `kea-client`.

use std::sync::Arc;

use kea_client::{
    Connection, Error, Machine, PaneId, PaneName, PaneStatus, Profile, Project, Refused, Role,
    StateCopy, Status,
};
use serde_json::{Map, Value};
use tokio::sync::oneshot::error::TryRecvError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use crate::editor::stream as editor;
use crate::footer;
use crate::pane::{self, Half, Reader};

/// Tells the window that there is something to draw.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Where the server is.
pub enum Way {
    Here(Profile),
    There(Machine),
}

/// The server of a machine as the window knows it. `Connecting` becomes one of the others. `Known` and
/// `Silent` take turns, and become `Away` or `Over` when the connection ends. `Away` becomes `Known`, or
/// `Over`, which is the end. The server of this machine is never `Away`: one that is gone there is one that
/// somebody ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Server {
    Connecting,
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
    },
    /// Not connected, and no try can help.
    Over {
        end: End,
        why: String,
        work: Option<Arc<Work>>,
    },
}

/// Why no try can help.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum End {
    AnotherKea,
    NeedsUpdate,
    /// The server of this machine does not run.
    NoServer,
}

/// What there is on the machine.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Work {
    pub projects: Vec<Project>,
    pub statuses: Vec<PaneStatus>,
}

impl Server {
    /// What there is now. `None`: nobody knows.
    pub fn now(&self) -> Option<&Arc<Work>> {
        match self {
            Server::Known(work) | Server::Silent(work) => Some(work),
            Server::Connecting | Server::Away { .. } | Server::Over { .. } => None,
        }
    }

    /// What there is now, or was when the connection ended.
    pub fn last(&self) -> Option<&Arc<Work>> {
        match self {
            Server::Away { work, .. } | Server::Over { work, .. } => work.as_ref(),
            _ => self.now(),
        }
    }

    /// What is wrong with the connection, in two words.
    pub fn trouble(&self) -> Option<&'static str> {
        Some(match self {
            Server::Known(_) => return None,
            Server::Connecting => "Connecting…",
            Server::Silent(_) => "No answer",
            Server::Away { .. } => "Not connected",
            Server::Over { end, .. } => match end {
                End::AnotherKea => "Another Kea",
                End::NeedsUpdate => "Needs an update",
                End::NoServer => "Not connected",
            },
        })
    }

    /// The same with the reason. `time`: as [`footer::time`].
    pub fn reason(&self, time: u64) -> Option<String> {
        match self {
            Server::Known(_) | Server::Connecting => None,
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
    /// Calls a command. When the server refuses it, `failed` hears why.
    Call {
        command: &'static str,
        args: Map<String, Value>,
        failed: Box<dyn FnOnce(String) + Send>,
        /// Gets the result when the window has what the command did, or why the server refused it. Goes when the connection ends.
        done: oneshot::Sender<Result<Map<String, Value>, Refused>>,
    },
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
    want: mpsc::UnboundedSender<Want>,
}

impl Link {
    pub fn open(way: Way, wake: Wake) -> Result<Link, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let (tell, server) = watch::channel(Server::Connecting);
        let (want, wanted) = mpsc::unbounded_channel();
        let follower = Follower {
            wanted,
            tell,
            line: watch::Sender::new(Line::Down("Connecting…".to_owned())),
            wake,
            copy: StateCopy::default(),
            readers: JoinSet::new(),
        };
        std::thread::spawn(move || runtime.block_on(follower.run(way)));
        Ok(Link { server, want })
    }

    /// Without a server: the test says what the server has, and gets what the window wants.
    #[cfg(test)]
    pub fn fake() -> (Link, watch::Sender<Server>, mpsc::UnboundedReceiver<Want>) {
        let (tell, server) = watch::channel(Server::Connecting);
        let (want, wanted) = mpsc::unbounded_channel();
        (Link { server, want }, tell, wanted)
    }

    /// False: the connection has ended, and none comes any more.
    pub fn want(&self, what: Want) -> bool {
        self.want.send(what).is_ok()
    }
}

/// The side of the thread.
struct Follower {
    wanted: mpsc::UnboundedReceiver<Want>,
    tell: watch::Sender<Server>,
    line: watch::Sender<Line>,
    wake: Wake,
    copy: StateCopy,
    readers: JoinSet<()>,
}

/// The window is gone.
struct Closed;

impl Follower {
    async fn run(mut self, way: Way) {
        let end = match way {
            Way::Here(profile) => self.here(&profile).await,
            Way::There(machine) => self.there(&machine).await,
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

    /// A connection that ends does not come back.
    async fn here(&mut self, profile: &Profile) -> Result<(End, String), Closed> {
        let connection = match profile.socket() {
            Ok(socket) => Connection::open(&socket, Role::App).await,
            Err(why) => return Ok((End::NoServer, why)),
        };
        let error = match connection {
            Ok(connection) => self.follow(&connection).await?,
            Err(error) => error,
        };
        Ok((end(&error), error.to_string()))
    }

    async fn there(&mut self, machine: &Machine) -> Result<(End, String), Closed> {
        let (tell, wake, start) = (self.tell.clone(), self.wake.clone(), footer::time());
        let tries = move |status: &Status| {
            if let Status::Waiting { why, .. } = status {
                away(&tell, &wake, start, why);
            }
        };
        let mut link = self.meanwhile(machine.wait(Role::App, tries)).await?;
        loop {
            let lost = match link {
                Ok(ref link) => self.follow(link.connection()).await?,
                Err(error) => return Ok((end(&error), error.to_string())),
            };
            let name = machine.name();
            let says = format!("Lost the connection to {name}. Kea connects again by itself");
            self.line.send_replace(Line::Down(says));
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
                    Some(Want::Call { .. }) => (self.wake)(),
                },
            }
        }
    }

    fn show(&mut self, pane: PaneId, reader: impl Half) {
        let (line, wake) = (self.line.subscribe(), self.wake.clone());
        self.readers.spawn(pane::keep(reader, line, pane, wake));
    }

    fn says(&self, now: Server) {
        says(&self.tell, &self.wake, now);
    }

    /// Until the connection ends, which is the error.
    async fn follow(&mut self, connection: &Connection) -> Result<Error, Closed> {
        let after = self.copy.position().cloned();
        let mut changes = match connection.subscribe(after).await {
            Ok(changes) => changes,
            Err(error) => return Ok(error),
        };
        self.line.send_replace(Line::Up(connection.clone()));
        let mut silent = connection.silent();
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
                    self.says(Server::Known(Arc::new(Work {
                        projects: self.copy.projects().to_vec(),
                        statuses: self.copy.statuses().to_vec(),
                    })));
                    has.send_replace(self.copy.position().map_or(0, |position| position.revision));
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
                    Some(Want::Call { command, args, failed, done }) => {
                        let (connection, wake) = (connection.clone(), self.wake.clone());
                        let mut has = has.subscribe();
                        tokio::spawn(async move {
                            match connection.call(command.to_owned(), args).await {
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
    says(tell, wake, Server::Away { since, why, work });
}

fn end(error: &Error) -> End {
    match error {
        Error::WrongMachine(_) => End::AnotherKea,
        Error::ServerTooOld(_) | Error::ServerTooNew(_) => End::NeedsUpdate,
        _ => End::NoServer,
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
