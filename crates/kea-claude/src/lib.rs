//! The live link for Claude Code: it connects to Kea as to an editor, so it knows the open file and the selection
//! of the person without a question, and what the language servers say.
//!
//! **It only translates.** Which editor counts, the text of a selection, its limits, when a cursor rests, and what
//! a list of diagnostics is worth are in the core, the same for every agent ([`Kea`]). What would have to be
//! written again for another agent does not belong here.
//!
//! How Claude Code finds and asks an editor is no documented contract. `docs/decisions/12-claude-link.md` has what
//! the version of today does, and how to find that out for another one.
//!
//! Adapted from Kea v1 (`src/ide.rs`, see `NOTICE.md`), which had one port for each pane.

mod door;
mod label;
mod lock;
mod talk;
mod words;

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::state::{Diagnosis, EditorView, PaneId, Seen};
use kea_protocol::text::Text;
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::label::Panes;
pub use crate::label::Shown;
use crate::lock::Lock;

/// The variable that leads a Claude Code to the port of its Kea.
pub const VARIABLE: &str = "CLAUDE_CODE_SSE_PORT";
/// The list of the folders with plugins (also called mods) that a Claude Code loads when it starts.
pub const PLUGINS: &str = "CLAUDE_CODE_PLUGIN_DIRS";

/// All that the link can ask. Each answer is one that every agent gets by a command, and nothing here starts,
/// types, or writes anything.
pub trait Kea: Send + Sync + 'static {
    /// Which editor the person sees in the project of this pane, thinned by the core.
    fn seen_from(&self, agent: PaneId) -> Option<Seen>;

    /// Wakes up when that can be another one.
    fn changes(&self) -> watch::Receiver<u64>;

    /// `kea editor show` for this editor.
    fn show(self: Arc<Self>, editor: PaneId) -> impl Future<Output = Option<EditorView>> + Send;

    /// `kea editor diagnostics`, with what is said beside the list. `wait`: the time of the core without it.
    fn diagnostics(
        self: Arc<Self>,
        of: Checked,
        wait: Option<Duration>,
    ) -> impl Future<Output = Result<(Diagnosis, Vec<String>), String>> + Send;

    /// The pane that a process runs in.
    fn pane_of(&self, process: u32) -> Option<PaneId>;
}

/// What to list the diagnostics of.
pub enum Checked {
    File(Text),
    /// The project of a pane.
    ProjectOf(PaneId),
}

/// The open port, until [`Link::close`].
pub struct Link {
    lock: Lock,
    door: AbortHandle,
    panes: Panes,
}

impl Link {
    /// Opens the port in the runtime of the caller. `home`: the home folder of the person. `folder`: the one of the
    /// profile, which keeps the port for the next server, so that a Claude Code that runs finds that one again.
    pub fn open<K: Kea>(
        kea: Arc<K>,
        home: &Path,
        folder: &Path,
        token: String,
    ) -> io::Result<Link> {
        let (listener, lock) = Lock::take(home, folder, token)?;
        let panes = Panes::default();
        let shared = Arc::new(Shared {
            kea,
            panes: panes.clone(),
            port: lock.port,
            token: lock.token.clone(),
        });
        let door = tokio::spawn(door::open(listener, shared)).abort_handle();
        Ok(Link { lock, door, panes })
    }

    /// For each program that starts in a pane: the value of [`VARIABLE`]. Writes the lock file again when somebody
    /// removed it, or when Claude Code had no folder before.
    pub fn port(&self) -> u16 {
        self.lock.keep();
        self.lock.port
    }

    /// For the plugin that `kea guide claude` writes: what it shows above the input of a Claude Code in this pane.
    /// `known`: the label that it shows. Then this waits for another one, or for a minute, and Claude Code shows none
    /// meanwhile.
    pub async fn sees<K: Kea>(&self, kea: &K, pane: PaneId, known: Option<String>) -> Shown {
        self.panes.sees(kea, pane, known).await
    }

    /// Nobody new comes in, and the lock file goes. Who is inside leaves with the server.
    pub fn close(&self) {
        self.door.abort();
        self.lock.remove();
    }
}

/// Removes what a server left that had the link and was killed.
pub fn tidy(home: &Path, folder: &Path) {
    lock::tidy(home, folder);
}

struct Shared<K> {
    kea: Arc<K>,
    panes: Panes,
    port: u16,
    token: String,
}
