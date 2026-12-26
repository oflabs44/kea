//! Comments of the person on lines of files, which an agent gets in one message. They are in the project, so they
//! outlive every window and editor. The Neovim that has a file open says where its lines are now (`comments.lua`).
//!
//! The message and its quotes are adapted from Kea v1 (`src/annotation.rs`, see `NOTICE.md`).

use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use kea_nvim::Value;
use kea_protocol::client::PickRow;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Comment, CommentId, CommentState, Holds, PaneId, ProjectId, SelectedText, Status, TabId,
    WorkerId,
};

use crate::commands;
use crate::core::Core;
use crate::editor::{Which, path, text};
use crate::engine::Typed;
use crate::link::Trouble;
use crate::model::{Model, PaneRef, ProjectRef, Refusal, refuse};
use crate::pick::{changed, harmless};
use crate::questions;
use crate::registry::{Answer, Registry, fields};

pub const SEND: &str = "comment.send";

/// In bytes. Its lines are found again by the words up to there.
const LONGEST_QUOTE: usize = 4000;
const LONGEST: usize = 10_000;
/// Of all projects together these fit well into the state.
const MOST: usize = 100;
/// So many lines of a file that is saved are in the message: the agent reads the others there.
const QUOTED: usize = 3;
const ASKS: &str = "Please go through all of them: answer a question, and else make the change. Say for each number what you did.";
/// In characters, for the view before it goes out.
const FOLD: usize = 58;
/// Where a terminal says that a paste begins.
const PASTE: &[u8] = b"\x1b[200~";

impl Model {
    /// Those that wait to be sent, by file and line.
    pub fn comments(&self, project: ProjectId) -> Vec<Comment> {
        let project = self.projects.iter().find(|one| one.id == project);
        let all = project.into_iter().flat_map(|project| &project.comments);
        let mut all: Vec<_> = all.filter(|one| waits(one)).cloned().collect();
        all.sort_by_key(|c| (OsString::from(c.file.clone()), c.first, c.id));
        all
    }

    /// For the editors of a project.
    pub fn comments_for(&self, worker: &WorkerId) -> Vec<Comment> {
        let own = self.projects.iter();
        let own = own.filter(|project| project.worker.as_ref() == Some(worker));
        own.flat_map(|project| self.comments(project.id)).collect()
    }

    /// What `say` of `comments.lua` gave: where the lines are now.
    pub fn comments_moved(&mut self, worker: &WorkerId, said: &[Value]) {
        let said = said.first().and_then(Value::as_array).into_iter().flatten();
        for (id, now) in said.filter_map(moved) {
            for project in &mut self.projects {
                let is_it = |one: &Comment| one.id == id && waits(one);
                if project.worker.as_ref() == Some(worker)
                    && let Some(at) = project.comments.iter().position(is_it)
                {
                    let old = project.comments[at].clone();
                    let now = now(old.clone());
                    if now != old {
                        Arc::make_mut(project).comments[at] = now;
                    }
                }
            }
        }
    }
}

fn waits(one: &Comment) -> bool {
    one.state != CommentState::Sent
}

fn moved(said: &Value) -> Option<(CommentId, impl Fn(Comment) -> Comment)> {
    let [id, first, last, quote, gone] = said.as_array()?.as_slice() else {
        return None;
    };
    let (first, last, quote) = (first.as_u64()?, last.as_u64()?, shortened(text(quote)?));
    let state = match gone.as_bool()? {
        true => CommentState::LinesGone,
        false => CommentState::Open,
    };
    let now = move |old| Comment {
        first,
        last,
        quote: quote.clone(),
        state,
        ..old
    };
    Some((CommentId(id.as_u64()?), now))
}

fn shortened(mut quote: String) -> String {
    quote.truncate(quote.floor_char_boundary(LONGEST_QUOTE));
    quote
}

/// For `comments` of `comments.lua`.
pub fn for_neovim(all: &[Comment]) -> Value {
    let one = |c: &Comment| {
        let (quote, says) = (c.quote.as_str().into(), c.text.as_str().into());
        let file = path(c.file.clone());
        Value::Array(vec![
            c.id.0.into(),
            file,
            c.first.into(),
            quote,
            c.last.into(),
            says,
        ])
    };
    all.iter().map(one).collect()
}

fields! {
    struct Add {
        /// What you say about the lines
        text: String,
        /// The editor. Without it: the one that the person sees
        pane: Option<PaneRef>,
        /// A comment that gets this text, and keeps its lines. Without a text, it goes away
        replaces: Option<u64>,
        /// Your own pane: it is for its project
        from: Option<PaneRef>,
    }

    struct Added {
        /// Its ID
        comment: u64,
    }

    struct InProject {
        /// The project. Without it: the one of your pane, or the one with the editor that the person sees
        project: Option<ProjectRef>,
        /// Your own pane
        from: Option<PaneRef>,
    }

    struct Listed {
        /// By file and line
        comments: Vec<Comment>,
    }

    struct Remove {
        /// The IDs of the comments
        comments: Vec<u64>,
    }

    struct Send {
        /// The pane where the person works: they choose the agent there
        pane: PaneRef,
    }

    struct Sent {
        /// The pane of the agent. Without it: the person sent nothing
        pane: Option<PaneId>,
        /// Its tab, when it is not hidden
        tab: Option<TabId>,
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "comment.add",
        "Write a comment for an agent on the selected lines of an editor, or on the line with the cursor. The person sees \
         it below the lines, and sends all of them together",
        write,
    );
    all.add_work(
        "comment.list",
        "Show the comments of a project that wait to be sent, with their files and lines as they are now",
        list,
    );
    all.add_work("comment.remove", "Remove comments", remove);
    all.add_wait(
        SEND,
        "Show the person the message with all comments, and paste it into the prompt of the agent that they choose, without \
         Enter. Only the window can call it",
        send,
    );
    all.add_work(
        "comment.restore",
        "Bring the comments back that went out with the last message",
        restore,
    );
}

/// The project that somebody means.
fn project(core: &Core, args: &InProject) -> Result<ProjectId, Refusal> {
    core.look(|model| {
        let at = match (&args.project, &args.from, model.seen()) {
            (Some(project), ..) => model.position(project)?,
            (None, Some(pane), _) => model.project_with(model.resolve(pane)?)?,
            (None, None, Some(seen)) => model.project_with(seen.pane)?,
            (None, None, None) => {
                return refuse(Reason::InvalidParams, "say which project: '--project'");
            }
        };
        Ok(model.projects[at].id)
    })
}

/// Changes the comments of all projects that it is about.
fn change<T>(
    core: &Arc<Core>,
    is_it: impl Fn(&Comment) -> bool,
    does: impl Fn(&mut Vec<Comment>) -> Vec<T>,
) -> Result<Vec<T>, Refusal> {
    core.act(|draft| {
        let all = draft.model.projects.iter_mut();
        let own = all.filter(|project| project.comments.iter().any(&is_it));
        let done: Vec<T> = own
            .flat_map(|project| does(&mut Arc::make_mut(project).comments))
            .collect();
        match done.is_empty() {
            true => refuse(
                Reason::InvalidParams,
                "there is no such comment. 'kea comment list' has them",
            ),
            false => Ok(done),
        }
    })
}

async fn write(core: Arc<Core>, args: Add) -> Result<Answer<Added>, Refusal> {
    let says = args.text.trim_end().to_owned();
    if let (Some(old), true) = (args.replaces, says.trim().is_empty()) {
        let comments = vec![old];
        remove(core, Remove { comments }).await?;
        return Ok(Added { comment: old }.into());
    }
    if says.trim().is_empty() || says.len() > LONGEST {
        return refuse(Reason::InvalidParams, "a comment has 1 to 10,000 bytes");
    }
    if let Some(old) = args.replaces {
        let is_it = |one: &Comment| one.id.0 == old && waits(one);
        change(&core, is_it, |all| {
            let mut own = all.iter_mut().filter(|one| is_it(one));
            own.by_ref().map(|one| one.text.clone_from(&says)).collect()
        })?;
        return Ok(Added { comment: old }.into());
    }
    let Some(pane) = commands::editor_meant(&core, args.pane, args.from)? else {
        return refuse(Reason::NoEditor, "no editor with a file is open");
    };
    let (pane, editor) = commands::the_editor_of(&core, &pane).await?;
    let view = editor.see(pane).await?;
    let Holds::File { file } = view.holds else {
        return refuse(
            Reason::NoEditor,
            "only the lines of a file can have a comment",
        );
    };
    let (first, last, quote) = match view.selection {
        Some(SelectedText { range, text, .. }) => {
            editor.tells("end_selection", vec![]);
            // Two corners of a block can be the other way round.
            let (a, b) = (range.start.line, range.end.line);
            (a.min(b), a.max(b), text)
        }
        None => {
            let line = view.cursor.line;
            let read = editor.read(Which::Pane(pane), line, Some(line)).await?;
            (line, line, read.map_or(String::new(), |read| read.text))
        }
    };
    let quote = shortened(quote.trim_end_matches('\n').to_owned());
    let comment = core.act(|draft| {
        let id = draft.model.id();
        let project = draft.model.project_with(pane)?;
        let project = Arc::make_mut(&mut draft.model.projects[project]);
        if project.comments.len() >= MOST {
            let why = "a project can have 100 comments. Send or remove some";
            return refuse(Reason::NoRoom, why);
        }
        project.comments.push(Comment {
            id: CommentId(id),
            file,
            first,
            last,
            quote,
            text: says,
            state: CommentState::Open,
        });
        Ok(id)
    })?;
    Ok(Added { comment }.into())
}

async fn list(core: Arc<Core>, args: InProject) -> Result<Answer<Listed>, Refusal> {
    let project = project(&core, &args)?;
    let comments = core.look(|model| model.comments(project));
    Ok(Listed { comments }.into())
}

async fn remove(core: Arc<Core>, args: Remove) -> Result<Answer<Listed>, Refusal> {
    let is_it = |one: &Comment| args.comments.contains(&one.id.0) && waits(one);
    let comments = change(&core, is_it, |all| {
        all.extract_if(.., |one| is_it(one)).collect()
    })?;
    Ok(Listed { comments }.into())
}

/// The message for an agent that works in `folder`.
async fn message(core: &Core, comments: &[Comment], folder: &Path) -> String {
    let file = comments
        .first()
        .map(|one| crate::pick::path(&one.file))
        .unwrap_or_default();
    let mut above = file.ancestors().skip(1);
    let about = match above.find(|folder| folder.join(".git").exists()) {
        None => String::new(),
        Some(root) => {
            let (env, _) = core.login.get().await;
            let branch = changed::branch(&env, root).await;
            let branch = branch.map_or(String::new(), |branch| format!(", branch {branch}"));
            let name = root.file_name().unwrap_or_default().display();
            format!(" on {name}{branch}")
        }
    };
    let mut parts = vec![format!(
        "Comments{about}. The paths begin at {}.",
        folder.display()
    )];
    for (nth, one) in comments.iter().enumerate() {
        let read = commands::read_file(core, one.file.clone(), one.first, Some(one.last)).await;
        // Then the agent cannot read the lines on the disk.
        let is_unsaved = read.is_ok_and(|(read, _)| read.unsaved);
        parts.push(format!("{}. {}", nth + 1, written(one, is_unsaved, folder)));
    }
    parts.push(ASKS.to_owned());
    // Else a text could end the paste, or look different from what goes out.
    let text = parts.join("\n\n").replace('\t', "    ");
    text.lines().map(harmless).collect::<Vec<_>>().join("\n")
}

fn written(one: &Comment, is_unsaved: bool, folder: &Path) -> String {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let file = real(&crate::pick::path(&one.file));
    let name = file.strip_prefix(real(folder)).unwrap_or(&file).display();
    let last = (one.last > one.first).then(|| format!("-{}", one.last));
    let (why, most) = match (one.state, is_unsaved) {
        (CommentState::LinesGone, _) => (" (these lines are deleted now)", usize::MAX),
        (_, true) => (" (not saved yet, so this is all of it)", usize::MAX),
        _ => ("", QUOTED),
    };
    let mut rows = vec![format!(
        "{name}:{}{}{why}",
        one.first,
        last.unwrap_or_default()
    )];
    let quote = one.quote.trim_matches('\n').lines();
    rows.extend(quote.clone().take(most).map(|line| format!("   > {line}")));
    rows.extend(quote.clone().nth(most).map(|_| "   > …".to_owned()));
    rows.extend(one.text.lines().map(|line| format!("   {line}")));
    rows.join("\n")
}

/// For the narrow view beside the agents, which cuts a long line.
fn folded(text: &str) -> String {
    let mut rows = String::new();
    for line in text.lines() {
        let mut across = 0;
        for word in line.split_inclusive(' ') {
            let long = word.chars().count();
            if across > 0 && across + long > FOLD {
                rows.push_str("\n   ");
                across = 3;
            }
            rows.push_str(word);
            across += long;
        }
        rows.push('\n');
    }
    rows
}

/// The person sees the message as each agent would get it, and Enter sends it.
async fn send(core: Arc<Core>, args: Send) -> Result<Answer<Sent>, Refusal> {
    let (at, sent, mut agents, meant) = core.look(|model| {
        let at = model.resolve(&args.pane)?;
        let project = model.projects[model.project_with(at)?].id;
        let mut agents = Vec::new();
        for agent in model.agents() {
            let folder = crate::pick::path(&model.look(agent.status.pane)?.0.folder);
            agents.push((agent.project != project, folder, agent));
        }
        Ok::<_, Refusal>((at, model.comments(project), agents, model.agent_meant()))
    })?;
    if sent.is_empty() || agents.is_empty() {
        return refuse(
            Reason::InvalidParams,
            "there is no comment to send, or no agent runs",
        );
    }
    agents.sort_by_key(|(is_far, _, one)| (Some(one.status.pane) != meant, *is_far));
    let (mut rows, mut texts) = (Vec::new(), Vec::new());
    for (_, folder, agent) in &agents {
        let text = message(&core, &sent, folder).await;
        let name = agent.pane_name.as_ref().map(|name| name.as_str());
        let name = name.or(agent.status.reported.app.as_deref());
        rows.push(PickRow {
            text: name.unwrap_or("agent").to_owned(),
            detail: Some(agent.name.clone()),
            row: Some(rows.len() as u64 + 1),
            preview: Some(folded(&text)),
            ..PickRow::default()
        });
        texts.push(text);
    }
    let title = match sent.len() {
        1 => "Which agent gets your comment?".to_owned(),
        many => format!("Which agent gets your {many} comments?"),
    };
    let Some(nth) = questions::which(&core, at, title, rows).await? else {
        let (pane, tab) = (None, None);
        return Ok(Sent { pane, tab }.into());
    };
    let chosen = &agents.swap_remove(nth).2;
    let (pane, tab) = (chosen.status.pane, chosen.tab);
    // The person can take their time, and another program can run there now.
    let is_free = core.look(|model| {
        let mut agents = model.agents().into_iter();
        let now = agents.find(|one| one.status.pane == pane);
        now.is_some_and(|now| {
            let is_blocked = matches!(now.status.reported.status, Status::Blocked { .. });
            now.status.reported.app == chosen.status.reported.app && !is_blocked
        })
    });
    if !is_free {
        let why = "the agent asks something now, or it ended. Your comments are still here";
        return refuse(Reason::NoAnswer, why);
    }
    let (text, enter) = (texts.swap_remove(nth), false);
    let typed = Typed::Text { text, enter };
    let ((worker, program), bytes) = commands::encoded(&core, &PaneRef::Id(pane), typed).await?;
    // Else each line would be an Enter.
    if !bytes.starts_with(PASTE) {
        let why = "this program takes no paste now. Your comments are still here";
        return refuse(Reason::NoAnswer, why);
    }
    let link = core.link(&worker).ok_or(Trouble::Gone)?;
    link.send(program, bytes).await?;
    let is_it = |one: &Comment| sent.iter().any(|sent| sent.id == one.id);
    change(&core, is_it, |all| {
        // Only the last message comes back.
        all.retain(waits);
        let own = all.iter_mut().filter(|one| is_it(one));
        own.map(|one| one.state = CommentState::Sent).collect()
    })?;
    let pane = Some(pane);
    Ok(Sent { pane, tab }.into())
}

async fn restore(core: Arc<Core>, args: InProject) -> Result<Answer<Listed>, Refusal> {
    let project = project(&core, &args)?;
    core.act(|draft| {
        let project = draft.model.project(&ProjectRef::Id(project))?;
        for one in project.comments.iter_mut().filter(|one| !waits(one)) {
            one.state = CommentState::Open;
        }
        Ok(())
    })?;
    let comments = core.look(|model| model.comments(project));
    Ok(Listed { comments }.into())
}
