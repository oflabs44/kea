//! The review of what changed: Git says which files, and an editor in a tab of its own goes through them (`review.lua`).

use std::path::Path;
use std::sync::Arc;

use kea_nvim::Value;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{PaneId, TabId};
use kea_protocol::text::{Environment, Text};

use crate::commands;
use crate::core::Core;
use crate::editor::{on_path, path};
use crate::model::{PaneRef, Refusal, refuse};
use crate::pick::changed;
use crate::registry::{Answer, Registry, fields};

fields! {
    struct Open {
        /// Where the work is: the pane of an agent, a shell, or an editor. Its folder says which repository, also when that is a worktree
        pane: PaneRef,
        /// The commit or branch to compare with. Without it: where this branch left the main one. `HEAD`: only what is not committed
        since: Option<String>,
    }

    struct Opened {
        /// The new pane
        pane: PaneId,
        /// Its tab
        tab: TabId,
        /// How many files are different
        files: u64,
        /// The commit that they are compared with
        base: String,
    }
}

pub fn add(all: &mut Registry) {
    all.add_wait(
        "editor.review",
        "Show the person what changed in the repository of a pane, in an editor in a new tab, with the old lines between the \
         new ones. Keys there: `]c` and `[c` for the next and the previous change, also in the next file, `]f` and `[f` for \
         the file, and `go` for its old text and back. Past its last change, a file is seen. It changes no file",
        open,
    );
}

async fn open(core: Arc<Core>, args: Open) -> Result<Answer<Opened>, Refusal> {
    let beside = core.look(|model| model.resolve(&args.pane))?;
    let Some(root) = changed::root_of(&core, beside).await? else {
        return refuse(Reason::Folder, "this pane works in no Git repository");
    };
    let look = |env: &Environment| on_path(env, "git").map(|git| (git, env.clone()));
    let found = core.login.find("git", look).await;
    let ((git, env), _) = found.or_else(|why| refuse(Reason::Command, why))?;
    let changed::Since { base, files } =
        changed::since(&git, &env, &root, args.since.as_deref()).await?;
    // A deleted one would open as a new file.
    let there = files.iter().find(|(_, one)| one.kind != "deleted");
    let Some((first, _)) = there.or(files.first_key_value()) else {
        return refuse(Reason::InvalidParams, "nothing is different here");
    };
    let text = |path: &Path| Text::from(path.as_os_str().to_owned());
    let (tab, pane) = commands::edit_in_tab(core.clone(), beside, text(first), "Review").await?;
    let count = files.len() as u64;
    let texts = files.into_iter().map(|(file, one)| {
        let old = one.old.map_or(Value::Nil, Value::Binary);
        Value::Array(vec![path(text(&file)), one.kind.into(), old])
    });
    let asks = vec![pane.0.into(), path(text(&root)), texts.collect()];
    let (_, editor) = commands::the_editor_of(&core, &PaneRef::Id(pane)).await?;
    editor.asks_only("review", asks).await?;
    Ok(Opened {
        pane,
        tab,
        files: count,
        base,
    }
    .into())
}
