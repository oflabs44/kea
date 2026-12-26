//! The edge to the live link for Claude Code (`kea-claude`): what it can ask, answered by the commands that every
//! agent has.

use std::sync::Arc;
use std::time::Duration;

use kea_claude::{Checked, Kea, Link, Shown};
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Diagnosis, EditorView, PaneId, Seen};
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::sync::watch;

use crate::core::Core;
use crate::model::{PaneRef, Refusal, refuse};
use crate::registry::{Answer, Object, Registry, fields};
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

pub fn add(all: &mut Registry) {
    all.add_wait(
        "claude.sees",
        "For the plugin that `kea guide claude` writes: the file that a Claude Code in a pane hears of. The plugin \
         shows it above the input",
        sees,
    );
}

fields! {
    struct ClaudeSees {
        /// The pane of the Claude Code
        pane: PaneRef,
        /// The label that the plugin shows now. With it, this waits for another one, a minute at most, and Claude Code shows no label of its own
        known: Option<String>,
    }

    struct ShownLabel {
        /// The file, and the lines when some are selected, such as /srv/shop/cart.rs:12-20. Empty: there is nothing to show
        label: String,
        /// The file
        file: Option<String>,
        /// The line of the cursor, when nothing is selected
        line: Option<u64>,
    }
}

async fn sees(core: Arc<Core>, args: ClaudeSees) -> Result<Answer<ShownLabel>, Refusal> {
    let Claude::On(link) = core.claude() else {
        return refuse(Reason::System, "the link for Claude Code is not on");
    };
    let pane = core.look(|model| model.resolve(&args.pane))?;
    let Shown { label, file, line } = link.sees(&*core, pane, args.known).await;
    Ok(ShownLabel { label, file, line }.into())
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
