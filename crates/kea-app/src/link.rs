//! The connection of the window, on a thread of its own. It follows the tab in the state of the server,
//! reads the terminals of its panes, and calls commands.

use std::sync::Arc;

use kea_client::{Changes, Connection, Layout, PaneId, PaneName, Profile, Role, StateCopy, TabId};
use serde_json::{Map, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use crate::layout::has;
use crate::pane::Reader;

/// Tells the window that there is something to draw.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The tab that the window shows. `Connecting` becomes one of the others. `Showing` becomes `Nothing`
/// when the tab goes, and `Nothing` becomes `Showing` when a hidden pane comes back.
#[derive(Debug, Clone, PartialEq)]
pub enum Tab {
    Connecting,
    /// It stays when the connection ends. Then each pane says so.
    Showing {
        layout: Layout,
        /// `None`: from an older server.
        focus: Option<PaneId>,
    },
    /// There is nothing to show, for this reason.
    Nothing(String),
}

/// What the window wants from the server.
pub enum Want {
    Show(PaneId, Box<Reader>),
    /// Calls a command. When that fails, `failed` hears why.
    Call {
        command: &'static str,
        args: Map<String, Value>,
        failed: Box<dyn FnOnce(String) + Send>,
        /// Goes when the command failed, or when the tab has what it did.
        done: oneshot::Sender<()>,
    },
}

pub struct Link {
    pub tab: watch::Receiver<Tab>,
    want: mpsc::UnboundedSender<Want>,
}

impl Link {
    /// Shows the tab that has this pane.
    pub fn open(profile: Profile, pane: PaneId, wake: Wake) -> Result<Link, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let (tell, tab) = watch::channel(Tab::Connecting);
        let (want, wanted) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            runtime.block_on(async {
                let mut readers = JoinSet::new();
                let end = follow(profile, pane, wanted, &tell, &wake, &mut readers).await;
                if let Err(why) = end {
                    tell.send_if_modified(|tab| match tab {
                        Tab::Showing { .. } => false,
                        Tab::Connecting | Tab::Nothing(_) => {
                            *tab = Tab::Nothing(format!("Not connected: {why}"));
                            true
                        }
                    });
                    wake();
                    // Each pane says it too.
                    while readers.join_next().await.is_some() {}
                }
            });
        });
        Ok(Link { tab, want })
    }

    /// Without a server: the test says what the tab is, and gets what the window wants.
    #[cfg(test)]
    pub fn fake() -> (Link, watch::Sender<Tab>, mpsc::UnboundedReceiver<Want>) {
        let (tell, tab) = watch::channel(Tab::Connecting);
        let (want, wanted) = mpsc::unbounded_channel();
        (Link { tab, want }, tell, wanted)
    }

    /// False: the connection has ended.
    pub fn want(&self, what: Want) -> bool {
        self.want.send(what).is_ok()
    }
}

/// Until the window is gone, or the connection, which is the error.
async fn follow(
    profile: Profile,
    pane: PaneId,
    mut wanted: mpsc::UnboundedReceiver<Want>,
    tell: &watch::Sender<Tab>,
    wake: &Wake,
    readers: &mut JoinSet<()>,
) -> Result<(), String> {
    let connection = Connection::open(&profile.socket()?, Role::App).await;
    let connection = connection.map_err(|e| e.to_string())?;
    let changes = connection.subscribe(None).await;
    let mut changes: Changes = changes.map_err(|e| e.to_string())?;
    let (mut copy, mut shown) = (StateCopy::default(), None);
    // The revision that the window has.
    let (has, _) = watch::channel(0);
    loop {
        tokio::select! {
            changed = changes.next() => {
                let applied = changed.and_then(|changed| copy.apply(changed));
                applied.map_err(|e| e.to_string())?;
                let now = find(&copy, pane, &mut shown);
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
                            // When the connection ends, nobody waits for more.
                            Ok(called) => drop(has.wait_for(|has| *has >= called.revision).await),
                            Err(why) => failed(why.to_string()),
                        }
                        drop(done);
                        wake();
                    });
                }
            },
        }
    }
}

/// The tab in the state. `shown`: which one it is, from the first time on.
fn find(copy: &StateCopy, pane: PaneId, shown: &mut Option<TabId>) -> Tab {
    let mut tabs = copy.projects().iter().flat_map(|project| &project.tabs);
    let tab = tabs.find(|tab| match shown {
        Some(shown) => tab.id == *shown,
        None => has(&tab.layout, pane),
    });
    if let Some(tab) = tab {
        *shown = Some(tab.id);
        let (layout, focus) = (tab.layout.clone(), tab.focus);
        return Tab::Showing { layout, focus };
    }
    let mut hidden = copy.projects().iter().flat_map(|project| &project.hidden);
    Tab::Nothing(match shown {
        Some(_) => "The tab is closed.".to_owned(),
        None if hidden.any(|hidden| hidden.pane.id == pane) => {
            format!(
                "Pane {0} is hidden. Bring it back with 'kea pane show {0}'.",
                pane.0
            )
        }
        None => format!("There is no pane {}.", pane.0),
    })
}

/// The arguments of a command about a pane.
pub fn about(pane: PaneId) -> Map<String, Value> {
    let pane = serde_json::json!(PaneName::Id(pane));
    Map::from_iter([("pane".to_owned(), pane)])
}
