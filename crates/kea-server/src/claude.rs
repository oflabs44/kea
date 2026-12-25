//! The edge to the live link for Claude Code (`kea-claude`): what it can ask, answered by the commands that every
//! agent has.

use std::sync::Arc;
use std::time::Duration;

use kea_claude::{Checked, Kea, Link};
use kea_protocol::state::{Diagnosis, EditorView, PaneId, Seen};
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::sync::watch;

use crate::core::Core;
use crate::registry::Object;
use crate::{file, sys};

/// Whether the server has the link. It is decided once, when the server starts.
pub enum Claude {
    /// The person does not want it.
    Off,
    On(Link),
    /// Why there is none.
    Failed(String),
}

impl Claude {
    /// `wanted`: what the settings say, or why nobody knows it. Then the port stays closed.
    pub fn start(core: &Arc<Core>, wanted: Result<bool, String>) -> Claude {
        let (home, folder) = (&core.home, &core.starter.folder);
        let opened = match wanted {
            Ok(true) => (file::random())
                .and_then(|one| Ok(one + &file::random()?))
                .and_then(|token| Link::open(core.clone(), home, folder, token))
                .map_err(|e| e.to_string()),
            Ok(false) => {
                kea_claude::tidy(home, folder);
                return Claude::Off;
            }
            Err(why) => {
                kea_claude::tidy(home, folder);
                Err(why)
            }
        };
        match opened {
            Ok(link) => Claude::On(link),
            Err(why) => Claude::Failed(why),
        }
    }

    pub fn port(&self) -> Option<u16> {
        match self {
            Claude::On(link) => Some(link.port()),
            Claude::Off | Claude::Failed(_) => None,
        }
    }

    pub fn close(&self) {
        match self {
            Claude::On(link) => link.close(),
            Claude::Off | Claude::Failed(_) => {}
        }
    }
}

impl Kea for Core {
    fn seen_from(&self, agent: PaneId) -> Option<Seen> {
        self.look(|model| model.seen_from(agent))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.revisions()
    }

    async fn show(self: Arc<Self>, editor: PaneId) -> Option<EditorView> {
        let mut args = Object::new();
        args.insert("pane".to_owned(), json!(editor));
        let (view, _) = ask(self, "editor.show", "editor", args).await.ok()?;
        view
    }

    async fn diagnostics(
        self: Arc<Self>,
        of: Checked,
        wait: Option<Duration>,
    ) -> Result<(Diagnosis, Vec<String>), String> {
        let mut args = Object::new();
        match of {
            Checked::File(file) => {
                args.insert("file".to_owned(), json!(file));
                // The command needs one, and with a file it does not matter which.
                args.insert("pane".to_owned(), json!(PaneId(0)));
            }
            Checked::ProjectOf(pane) => drop(args.insert("pane".to_owned(), json!(pane))),
        }
        if let Some(wait) = wait {
            args.insert("timeout".to_owned(), json!(wait.as_secs_f64()));
        }
        ask(self, "editor.diagnostics", "diagnosis", args).await
    }

    /// Each program of a pane leads a session of its own, which all that it starts is in, unless that leaves it on
    /// purpose, as `tmux` does.
    fn pane_of(&self, process: u32) -> Option<PaneId> {
        let leader = sys::session_of(process)?;
        self.look(|model| model.pane_of_process(leader))
    }
}

/// Calls a command as an agent does, and gives one field of its result, and the notices.
async fn ask<T: DeserializeOwned>(
    core: Arc<Core>,
    command: &str,
    field: &str,
    args: Object,
) -> Result<(T, Vec<String>), String> {
    let mut called = core.call(command, args).await.map_err(|no| no.why)?;
    let result = serde_json::from_value(called.result[field].take());
    result
        .map(|result| (result, called.notices))
        .map_err(|e| e.to_string())
}
