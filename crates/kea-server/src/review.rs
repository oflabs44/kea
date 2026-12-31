//! The review of what changed: finds the files by Git, and opens the first one. Neovim does the rest (`review.lua`).

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use kea_nvim::Value;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Content, PaneId, TabId};

use crate::commands;
use crate::core::Core;
use crate::editor::{on_path, path};
use crate::model::{PaneRef, Refusal, refuse};
use crate::pick::changed;
use crate::registry::{Answer, Registry, fields};

fields! {
    struct Open {
        /// The pane of the agent, or an editor: its folder says which repository, also when that is a worktree
        pane: PaneRef,
        /// A commit or a branch to compare with. Without it: where this branch left the main one. `HEAD`: only what is not committed
        since: Option<String>,
    }

    struct Opened {
        /// The new pane
        pane: PaneId,
        /// Its tab
        tab: TabId,
        /// How many files changed
        files: u64,
        /// The commit that it is compared with
        base: String,
    }
}

pub fn add(all: &mut Registry) {
    all.add_wait(
        "editor.review",
        "Show the person what changed in the repository of a pane, one file after the other in an editor, with the old \
         lines between the new ones. `]c` goes to the next change, and `go` to the old text",
        open,
    );
}

async fn open(core: Arc<Core>, args: Open) -> Result<Answer<Opened>, Refusal> {
    let (beside, folder) = core.look(|model| {
        let pane = model.resolve(&args.pane)?;
        let shown = model.look(pane)?.0;
        let folder = crate::pick::path(&shown.folder);
        Ok::<_, Refusal>((
            pane,
            match &shown.content {
                Content::Editor(editor) => {
                    let file = crate::pick::path(&editor.file);
                    file.parent().map_or(folder, Path::to_owned)
                }
                _ => folder,
            },
        ))
    })?;
    let root = folder
        .ancestors()
        .find(|root| root.join(".git").exists())
        .map(Path::to_owned);
    let Some(root) = root else {
        return refuse(
            Reason::Folder,
            "the folder of this pane is in no Git repository",
        );
    };
    let look = |env: &_| on_path(env, "git").map(|git| (git, Clone::clone(env)));
    let found = core.login.find("git", look).await;
    let ((git, env), _) = found.or_else(|why| refuse(Reason::Command, why))?;
    let (base, files) = changed::since(&git, &env, &root, args.since.as_deref()).await?;
    let first = files.iter().find(|(_, kind)| **kind != "deleted");
    let Some((first, _)) = first.or(files.first_key_value()) else {
        return refuse(Reason::InvalidParams, "nothing changed here");
    };
    let text = |path: &Path| OsString::from(path).into();
    let (tab, pane) = commands::open_review(core.clone(), beside, text(&root), text(first)).await?;
    let (_, editor) = commands::the_editor_of(&core, &PaneRef::Id(pane)).await?;
    let one = |(file, kind): (&std::path::PathBuf, &&'static str)| {
        Value::Array(vec![path(text(file)), (*kind).into()])
    };
    let all: Vec<_> = files.iter().map(one).collect();
    let asks = vec![
        pane.0.into(),
        path(text(&root)),
        base.as_str().into(),
        Value::Array(all),
    ];
    editor.asks_only("review", asks).await?;
    let files = files.len() as u64;
    Ok(Opened {
        pane,
        tab,
        files,
        base,
    }
    .into())
}
