//! Comments of the person on lines of files, which an agent gets in one message. They are in the project, so they
//! outlive every window and editor. The Neovim that has a file open says where its lines are now (`comments.lua`).
//!
//! The message and its quotes are adapted from Kea v1 (`src/annotation.rs`, see `NOTICE.md`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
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
use crate::pick::changed;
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
        /// A comment that gets this text, and keeps its lines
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

    struct Message {
        /// The pane of the agent. Without it: the agent that the person typed to last, or the only one
        pane: Option<PaneRef>,
        /// Your own pane: the comments are those of its project
        from: Option<PaneRef>,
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

    struct Written {
        /// The pane of the agent
        pane: PaneId,
        /// The whole message
        text: String,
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
    all.add_work(
        "comment.message",
        "Print the message that an agent gets with all comments of the project. It sends nothing",
        show,
    );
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

async fn show(core: Arc<Core>, args: Message) -> Result<Answer<Written>, Refusal> {
    Ok(message(&core, args).await?.0.into())
}

/// The message for an agent, and the comments in it.
async fn message(core: &Core, args: Message) -> Result<(Written, Vec<Comment>), Refusal> {
    let agent = commands::agent_meant(core, args.pane)?;
    let from = args.from.or(Some(PaneRef::Id(agent)));
    let own = InProject {
        project: None,
        from,
    };
    let project = project(core, &own)?;
    let (comments, folder) = core.look(|model| {
        let folder = OsString::from(model.look(agent)?.0.folder.clone());
        Ok::<_, Refusal>((model.comments(project), PathBuf::from(folder)))
    })?;
    let Some(first) = comments.first() else {
        return refuse(Reason::InvalidParams, "the project has no comment to send");
    };
    let file = PathBuf::from(OsString::from(first.file.clone()));
    let root = file
        .ancestors()
        .skip(1)
        .find(|folder| folder.join(".git").exists());
    let about = match root {
        None => String::new(),
        Some(root) => {
            let (env, _) = core.login.get().await;
            let name = root.file_name().unwrap_or_default().to_string_lossy();
            let branch = changed::branch(&env, root).await;
            let branch = branch.map_or(String::new(), |branch| format!(", branch {branch}"));
            format!(" on {name}{branch}")
        }
    };
    let mut parts = vec![format!(
        "Comments{about}. The paths begin at {}.",
        folder.display()
    )];
    for (nth, one) in comments.iter().enumerate() {
        // An editor has the text of now, and only what is saved is on the disk.
        let (file, last) = (one.file.clone(), Some(one.last));
        let read = commands::read_file(core, file, one.first, last).await;
        let unsaved = read.is_ok_and(|(read, _)| read.unsaved);
        parts.push(written(nth + 1, one, unsaved, &folder));
    }
    parts.push(ASKS.to_owned());
    let text = parts.join("\n\n");
    Ok((Written { pane: agent, text }, comments))
}

/// One comment in the message. `unsaved`: the agent cannot read the lines on the disk.
fn written(number: usize, one: &Comment, unsaved: bool, folder: &Path) -> String {
    let file = PathBuf::from(OsString::from(one.file.clone()));
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let (full, folder) = (real(&file), real(folder));
    let name = full.strip_prefix(&folder).unwrap_or(&file).display();
    let at = match one.first == one.last {
        true => format!("{}", one.first),
        false => format!("{}-{}", one.first, one.last),
    };
    let why = match (one.state, unsaved) {
        (CommentState::LinesGone, _) => " (these lines are deleted now)",
        (_, true) => " (not saved yet, so this is all of it)",
        _ => "",
    };
    let is_all = !why.is_empty();
    let quote: Vec<_> = one.quote.trim_matches('\n').lines().collect();
    let most = if is_all { usize::MAX } else { QUOTED };
    let mut rows = vec![format!("{number}. {name}:{at}{why}")];
    rows.extend(quote.iter().take(most).map(|line| format!("   > {line}")));
    if quote.len() > most {
        rows.push("   > …".to_owned());
    }
    rows.extend(one.text.lines().map(|line| format!("   {line}")));
    rows.join("\n")
}

/// The person sees the message as each agent would get it, and Enter sends it.
async fn send(core: Arc<Core>, args: Send) -> Result<Answer<Sent>, Refusal> {
    let (at, project, mut agents, meant) = core.look(|model| {
        let at = model.resolve(&args.pane)?;
        let project = model.projects[model.project_with(at)?].id;
        Ok::<_, Refusal>((at, project, model.agents(), model.agent_meant()))
    })?;
    if agents.is_empty() {
        return refuse(
            Reason::NoSuchPane,
            "no agent runs that could get the comments",
        );
    }
    agents.sort_by_key(|one| (Some(one.status.pane) != meant, one.project != project));
    let (mut rows, mut sent) = (Vec::new(), Vec::new());
    for (nth, agent) in agents.iter().enumerate() {
        let args = Message {
            pane: Some(PaneRef::Id(agent.status.pane)),
            from: Some(PaneRef::Id(at)),
        };
        let (written, comments) = message(&core, args).await?;
        let app = agent
            .status
            .reported
            .app
            .clone()
            .unwrap_or("agent".to_owned());
        rows.push(PickRow {
            text: agent
                .pane_name
                .as_ref()
                .map_or(app, |name| name.as_str().to_owned()),
            detail: Some(agent.name.clone()),
            row: Some(nth as u64 + 1),
            preview: Some(written.text),
            ..PickRow::default()
        });
        sent = comments;
    }
    let texts: Vec<_> = rows.iter().filter_map(|row| row.preview.clone()).collect();
    let title = match sent.len() {
        1 => "Which agent gets your comment?".to_owned(),
        many => format!("Which agent gets your {many} comments?"),
    };
    let Some(nth) = questions::which(&core, at, title, rows).await? else {
        let (pane, tab) = (None, None);
        return Ok(Sent { pane, tab }.into());
    };
    let pane = agents[nth].status.pane;
    let asks = core.look(|model| {
        let mut agents = model.agents().into_iter();
        let agent = agents.find(|one| one.status.pane == pane);
        agent.is_some_and(|one| matches!(one.status.reported.status, Status::Blocked { .. }))
    });
    if asks {
        let why = "the agent asks something now. Answer it first. Your comments are still here";
        return refuse(Reason::NoAnswer, why);
    }
    let typed = Typed::Text {
        text: texts[nth].clone(),
        enter: false,
    };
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
    let (pane, tab) = (Some(pane), agents[nth].tab);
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
