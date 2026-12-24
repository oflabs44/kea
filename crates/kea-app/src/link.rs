//! The connection of the window, on a thread of its own. It follows the state of the server, reads the
//! terminals of the panes that the window shows, and calls commands.

use std::sync::Arc;

use kea_client::{
    Changes, Connection, Error, PaneId, PaneName, PaneStatus, Profile, Project, Role, StateCopy,
};
use serde_json::{Map, Value};
use tokio::sync::oneshot::error::TryRecvError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use crate::pane::Reader;

/// Tells the window that there is something to draw.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The server as the window knows it. `Connecting` becomes one of the others.
#[derive(Debug, Clone, PartialEq)]
pub enum Server {
    Connecting,
    /// It stays when the connection ends. Then each pane says so.
    Known(Arc<Work>),
    /// There is no connection, for this reason.
    Unreachable(String),
}

/// What there is on the machine.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Work {
    pub projects: Vec<Project>,
    pub statuses: Vec<PaneStatus>,
}

/// What the window wants from the server.
pub enum Want {
    Show(PaneId, Box<Reader>),
    /// Calls a command. When the server refuses it, `failed` hears why.
    Call {
        command: &'static str,
        args: Map<String, Value>,
        failed: Box<dyn FnOnce(String) + Send>,
        /// Gets the result when the window has what the command did, or `None` when the server refused
        /// it. Goes when the connection ends.
        done: oneshot::Sender<Option<Map<String, Value>>>,
    },
}

/// Of a command. When it is in, the window has the state from after it.
pub struct Answer(pub oneshot::Receiver<Option<Map<String, Value>>>);

/// How a command ended.
pub enum Ended {
    Did(Map<String, Value>),
    Refused,
    /// The connection ended. Nobody knows if it was done.
    Lost,
}

impl Answer {
    /// `None`: not yet.
    pub fn take(&mut self) -> Option<Ended> {
        match self.0.try_recv() {
            Ok(Some(result)) => Some(Ended::Did(result)),
            Ok(None) => Some(Ended::Refused),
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
    pub fn open(profile: Profile, wake: Wake) -> Result<Link, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let (tell, server) = watch::channel(Server::Connecting);
        let (want, wanted) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            runtime.block_on(async {
                let mut readers = JoinSet::new();
                let end = follow(profile, wanted, &tell, &wake, &mut readers).await;
                if let Err(why) = end {
                    tell.send_if_modified(|server| match server {
                        Server::Known(_) => false,
                        Server::Connecting | Server::Unreachable(_) => {
                            *server = Server::Unreachable(format!("Not connected: {why}"));
                            true
                        }
                    });
                    wake();
                    // Each pane says it too.
                    while readers.join_next().await.is_some() {}
                }
            });
        });
        Ok(Link { server, want })
    }

    /// Without a server: the test says what the server has, and gets what the window wants.
    #[cfg(test)]
    pub fn fake() -> (Link, watch::Sender<Server>, mpsc::UnboundedReceiver<Want>) {
        let (tell, server) = watch::channel(Server::Connecting);
        let (want, wanted) = mpsc::unbounded_channel();
        (Link { server, want }, tell, wanted)
    }

    /// False: the connection has ended.
    pub fn want(&self, what: Want) -> bool {
        self.want.send(what).is_ok()
    }
}

/// Until the window is gone, or the connection, which is the error.
async fn follow(
    profile: Profile,
    mut wanted: mpsc::UnboundedReceiver<Want>,
    tell: &watch::Sender<Server>,
    wake: &Wake,
    readers: &mut JoinSet<()>,
) -> Result<(), String> {
    let connection = Connection::open(&profile.socket()?, Role::App).await;
    let connection = connection.map_err(|e| e.to_string())?;
    let changes = connection.subscribe(None).await;
    let mut changes: Changes = changes.map_err(|e| e.to_string())?;
    let mut copy = StateCopy::default();
    // The revision that the window has.
    let (has, _) = watch::channel(0);
    loop {
        tokio::select! {
            changed = changes.next() => {
                let applied = changed.and_then(|changed| copy.apply(changed));
                applied.map_err(|e| e.to_string())?;
                let now = Server::Known(Arc::new(Work {
                    projects: copy.projects().to_vec(),
                    statuses: copy.statuses().to_vec(),
                }));
                let is_new = tell.send_if_modified(|before| {
                    let is_new = *before != now;
                    *before = now;
                    is_new
                });
                if is_new {
                    wake();
                }
                has.send_replace(copy.position().map_or(0, |position| position.revision));
            }
            want = wanted.recv() => match want {
                None => return Ok(()),
                Some(Want::Show(pane, reader)) => {
                    readers.spawn(reader.run(connection.clone(), pane, wake.clone()));
                }
                Some(Want::Call { command, args, failed, done }) => {
                    let (connection, wake) = (connection.clone(), wake.clone());
                    let mut has = has.subscribe();
                    tokio::spawn(async move {
                        match connection.call(command.to_owned(), args).await {
                            Ok(called) => {
                                let has = has.wait_for(|has| *has >= called.revision).await;
                                if has.is_ok() {
                                    let _ = done.send(Some(called.result));
                                }
                            }
                            Err(why @ Error::Refused(_)) => {
                                failed(why.to_string());
                                let _ = done.send(None);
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

/// The arguments of a command about a pane.
pub fn about(pane: PaneId) -> Map<String, Value> {
    let pane = serde_json::json!(PaneName::Id(pane));
    Map::from_iter([("pane".to_owned(), pane)])
}
