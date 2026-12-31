//! Comments of the person on lines of files, which an agent gets in one message. They are in the project, so they
//! outlive every window and editor. The Neovim that has a file open says where its lines are now (`comments.lua`).
//!
//! The message and its quotes are adapted from Kea v1 (`src/annotation.rs`, see `NOTICE.md`).

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kea_nvim::Value;
use kea_protocol::client::PickRow;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Comment, CommentId, CommentState, Content, Holds, PaneId, ProjectId, Selected, Status, TabId,
    WorkerId,
};
use kea_protocol::text::Text;
use tokio::task::JoinSet;

use crate::commands;
use crate::core::Core;
use crate::disk;
use crate::editor::{Which, path, text};
use crate::engine::Typed;
use crate::link::Trouble;
use crate::model::{Model, PaneRef, ProjectRef, Refusal, refuse};
use crate::pick::preview::{self, Preview};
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
const FIX: &str = "Please fix this, or say why it should stay.";
const ASKS: &str = "Please go through all of them: answer a question, and else make the change. Say for each number what you did.";
/// In bytes, of the messages for all agents together. A window gets no more rows of a question at once.
const MOST_SHOWN: usize = 1 << 20;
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

/// Of one that waits to be sent, until an editor says more.
fn fresh(old: Option<u64>) -> CommentState {
    match old {
        Some(_) => CommentState::LinesGone,
        None => CommentState::Open,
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

/// Whole lines, as long as there is more than one.
fn shortened(mut quote: String) -> String {
    if quote.len() > LONGEST_QUOTE {
        quote.truncate(quote.floor_char_boundary(LONGEST_QUOTE));
        quote.truncate(quote.rfind('\n').unwrap_or(quote.len()));
    }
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
            c.old.map_or(Value::Nil, Value::from),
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
        /// Its ID
        comment: u64,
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
    all.add_work("comment.remove", "Remove a comment", remove);
    all.add_wait(
        SEND,
        "Show the person the message with all comments, and paste it into the prompt of the agent that they choose, without \
         Enter. Only the window can call it",
        |core, args: Send| send(core, args.pane, None),
    );
    all.add_wait(
        "editor.give",
        "Show the person what is wrong in the line with the cursor, or in the card that is open, as a message, and paste \
         it into the prompt of the agent that they choose, without Enter",
        give,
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
        remove(core, Remove { comment: old }).await?;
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
    // The old text of a file in a review.
    let said = editor.asks_only("old_place", vec![pane.0.into()]).await?;
    if let Some(place) = old_place(&said) {
        return keep(&core, pane, place, says);
    }
    let view = editor.see(pane).await?;
    let Holds::File { file } = view.holds else {
        return refuse(
            Reason::NoEditor,
            "only the lines of a file can have a comment",
        );
    };
    let (first, last, quote) = match view.selection {
        Some(selected) => {
            editor.tells("end_selection", vec![]);
            // Two corners of a block can be the other way round.
            let (a, b) = (selected.range.start.line, selected.range.end.line);
            let (first, last) = (a.min(b), a.max(b));
            // A part of each line stands nowhere in the file as one text.
            let quote = match selected.range.kind {
                Selected::Block => {
                    let read = editor.read(Which::Pane(pane), first, Some(last)).await?;
                    read.map_or(String::new(), |read| read.text)
                }
                Selected::Chars | Selected::Lines => selected.text,
            };
            (first, last, quote)
        }
        None => {
            let line = view.cursor.line;
            let read = editor.read(Which::Pane(pane), line, Some(line)).await?;
            (line, line, read.map_or(String::new(), |read| read.text))
        }
    };
    let place = Place {
        file,
        first,
        last,
        quote,
        old: None,
    };
    keep(&core, pane, place, says)
}

/// What a new comment is about: see [`Comment`].
struct Place {
    file: Text,
    first: u64,
    last: u64,
    quote: String,
    old: Option<u64>,
}

/// What `old_place` of `review.lua` gave. `None`: the pane shows no old text.
fn old_place(said: &Value) -> Option<Place> {
    let [file, first, last, quote, old] = said.as_array()?.as_slice() else {
        return None;
    };
    Some(Place {
        file: crate::editor::file(file)?,
        first: first.as_u64()?,
        last: last.as_u64()?,
        quote: text(quote)?,
        old: old.as_u64(),
    })
}

fn keep(
    core: &Arc<Core>,
    pane: PaneId,
    place: Place,
    says: String,
) -> Result<Answer<Added>, Refusal> {
    let quote = shortened(place.quote.trim_end_matches('\n').to_owned());
    let comment = core.act(|draft| {
        let id = draft.model.id();
        let project = draft.model.project_with(pane)?;
        let project = Arc::make_mut(&mut draft.model.projects[project]);
        if project.comments.iter().filter(|one| waits(one)).count() >= MOST {
            let why = "a project can have 100 comments. Send or remove some";
            return refuse(Reason::NoRoom, why);
        }
        project.comments.push(Comment {
            id: CommentId(id),
            file: place.file,
            first: place.first,
            last: place.last,
            quote,
            text: says,
            old: place.old,
            state: fresh(place.old),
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
    let is_it = |one: &Comment| one.id.0 == args.comment && waits(one);
    let comments = change(&core, is_it, |all| {
        all.extract_if(.., |one| is_it(one)).collect()
    })?;
    Ok(Listed { comments }.into())
}

/// What the disk says of a path.
#[derive(Clone)]
struct OnDisk {
    /// Its real name.
    path: PathBuf,
    /// Of the repository around it.
    root: Option<PathBuf>,
}

/// Each path that a disk says something of. One that is not there is on a disk that does not answer.
async fn on_disk(paths: impl Iterator<Item = PathBuf>) -> HashMap<PathBuf, OnDisk> {
    let mut looks = JoinSet::new();
    for path in paths.collect::<HashSet<_>>() {
        looks.spawn(async {
            let of = path.clone();
            let look = move || OnDisk {
                path: of.canonicalize().unwrap_or_else(|_| of.clone()),
                root: changed::root(&of),
            };
            disk::look(look).await.map(|found| (path, found))
        });
    }
    looks.join_all().await.into_iter().flatten().collect()
}

/// A comment as every agent gets it: `file` is its real name, and `says` what stands behind the place.
struct Sees {
    file: PathBuf,
    says: &'static str,
    /// The most lines of its quote.
    most: usize,
}

async fn sees(core: &Core, one: &Comment, file: PathBuf) -> Sees {
    let read = commands::read_file(core, one.file.clone(), one.first, Some(one.last)).await;
    // Then the agent cannot read the lines on the disk.
    let (says, most) = match read {
        _ if one.state == CommentState::LinesGone => (" (these lines are deleted now)", usize::MAX),
        Ok((read, _)) if read.unsaved => (" (not saved yet, so this is all of it)", usize::MAX),
        Ok(_) => ("", QUOTED),
        // No editor followed the lines.
        Err(_) if is_on_disk(one.clone()).await => ("", QUOTED),
        Err(_) => (" (the file is different now)", usize::MAX),
    };
    Sees { file, says, most }
}

/// Which repository it is, and its branch.
async fn about(core: &Core, root: Option<&Path>) -> String {
    let Some(root) = root else {
        return String::new();
    };
    let (env, _) = core.login.get().await;
    let branch = changed::branch(&env, root).await;
    let branch = branch.map_or(String::new(), |branch| format!(", branch {branch}"));
    let name = root.file_name().unwrap_or_default().display();
    format!(" on {name}{branch}")
}

/// The message for an agent that works in `folder`, whose real name is `real`.
fn message(
    comments: &[(Comment, Sees)],
    about: &str,
    is_fault: bool,
    folder: &Path,
    real: &Path,
) -> String {
    let (what, asks) = match is_fault {
        true => ("Problems", FIX),
        false => ("Comments", ASKS),
    };
    let mut parts = vec![format!(
        "{what}{about}. The paths begin at {}.",
        folder.display()
    )];
    for (nth, (one, sees)) in comments.iter().enumerate() {
        parts.push(format!("{}. {}", nth + 1, written(one, sees, real)));
    }
    parts.push(asks.to_owned());
    // Else a text could end the paste, or look different from what goes out.
    let text = parts.join("\n\n").replace('\t', "    ");
    text.lines().map(harmless).collect::<Vec<_>>().join("\n")
}

/// Whether its lines are in the file where it says.
async fn is_on_disk(one: Comment) -> bool {
    let read = move || {
        let Ok(Preview::Lines { first, rows }) =
            preview::of(&crate::pick::path(&one.file), one.first)
        else {
            return false;
        };
        let rows = rows.iter().skip(one.first.saturating_sub(first) as usize);
        let quote = preview::text(&one.quote);
        rows.clone().next().is_some()
            && (quote.lines().zip(rows)).all(|(line, row)| row.contains(line.trim()))
    };
    disk::look(read).await.unwrap_or(false)
}

fn written(one: &Comment, sees: &Sees, folder: &Path) -> String {
    let Sees { file, says, most } = sees;
    let name = file.strip_prefix(folder).unwrap_or(file).display();
    let last = (one.last > one.first).then(|| format!("-{}", one.last));
    let mut rows = vec![format!(
        "{name}:{}{}{says}",
        one.first,
        last.unwrap_or_default()
    )];
    // What stands in a `.env` is mostly a secret, also when a link with another name leads there. The place is enough
    // for an agent that may read the file.
    let is_env = |path: &Path| {
        let name = path.file_name();
        name.is_some_and(|name| name.as_encoded_bytes().starts_with(b".env"))
    };
    let is_secret = is_env(file) || is_env(&crate::pick::path(&one.file));
    let most = if is_secret { 0 } else { *most };
    let quote = one.quote.trim_matches('\n').lines();
    rows.extend(quote.clone().take(most).map(|line| format!("   > {line}")));
    rows.extend(quote.clone().nth(most).map(|_| "   > …".to_owned()));
    rows.extend(one.text.lines().map(|line| format!("   {line}")));
    rows.join("\n")
}

/// What is wrong in a line goes out as a comment on it that nobody keeps.
async fn give(core: Arc<Core>, args: Send) -> Result<Answer<Sent>, Refusal> {
    let (pane, editor) = commands::the_editor_of(&core, &args.pane).await?;
    let holds = editor.see(pane).await?.holds;
    let said = editor.asks_only("faults", vec![pane.0.into()]).await?;
    let part = |at: usize| said.as_array()?.get(at);
    let (line, quote) = (part(0).and_then(Value::as_u64), part(1).and_then(text));
    let (Holds::File { file }, Some(line), Some(quote), Some(says)) =
        (holds, line, quote, part(2).and_then(text))
    else {
        return refuse(
            Reason::InvalidParams,
            "nothing is wrong in this line of a file",
        );
    };
    let fault = Comment {
        id: CommentId(0),
        file,
        first: line,
        last: line,
        quote: shortened(quote),
        text: says,
        old: None,
        state: CommentState::Open,
    };
    send(core, args.pane, Some(fault)).await
}

/// The person sees the message as each agent would get it, and Enter sends it. Without a `fault`, it has all comments.
async fn send(
    core: Arc<Core>,
    pane: PaneRef,
    fault: Option<Comment>,
) -> Result<Answer<Sent>, Refusal> {
    let is_fault = fault.is_some();
    let (at, project, sent, agents, meant, reviewed) = core.look(|model| {
        let runs = |pane| commands::terminal(model, &PaneRef::Id(pane)).ok();
        let at = model.resolve(&pane)?;
        let project = model.projects[model.project_with(at)?].id;
        let mut agents = Vec::new();
        for agent in model.agents() {
            let pane = agent.status.pane;
            // An editor or a shell with a question is no agent.
            if let (Some(program), true) = (runs(pane), model.says_status(pane)) {
                let folder = crate::pick::path(&model.look(pane)?.0.folder);
                agents.push((agent.project != project, folder, agent, program));
            }
        }
        let sent = fault.map_or_else(|| model.comments(project), |fault| vec![fault]);
        let reviewed = match &model.look(at)?.0.content {
            Content::Editor(editor) if editor.review.is_some() => {
                Some(crate::pick::path(&editor.file))
            }
            _ => None,
        };
        Ok::<_, Refusal>((at, project, sent, agents, model.agent_meant(), reviewed))
    })?;
    // Not in the model: a disk that does not answer would stop the server.
    let files = sent.iter().map(|one| crate::pick::path(&one.file));
    let folders = agents.iter().map(|(_, folder, ..)| folder.clone());
    let found = on_disk(files.chain(folders).chain(reviewed.clone())).await;
    let silent = || {
        let why = "the disk of a file does not answer. Nothing was sent, and nothing is lost";
        refuse(Reason::NoAnswer, why)
    };
    let mut commented = Vec::new();
    for one in sent {
        let there = found.get(&crate::pick::path(&one.file));
        // From a review go only those of its repository: who works in another worktree cannot change these lines.
        if let Some(reviewed) = &reviewed {
            let Some(review) = found.get(reviewed) else {
                return silent();
            };
            if there.is_none_or(|there| there.root != review.root) {
                continue;
            }
        }
        let Some(there) = there else {
            return silent();
        };
        commented.push((one, there.clone()));
    }
    if commented.is_empty() || agents.is_empty() {
        let why = match is_fault {
            true => "no agent runs",
            false => "there is no comment to send, or no agent runs",
        };
        return refuse(Reason::InvalidParams, why);
    }
    // Who works in the worktree of the lines comes first.
    let root = commented[0].1.root.clone();
    let about = about(&core, root.as_deref()).await;
    let mut agents: Vec<_> = (agents.into_iter())
        .map(|(is_far, folder, agent, program)| {
            let there = found.get(&folder).cloned();
            let is_there = root.is_some() && there.as_ref().is_some_and(|there| there.root == root);
            let real = there.map_or_else(|| folder.clone(), |there| there.path);
            let place = (!is_there, Some(agent.status.pane) != meant, is_far);
            (place, (folder, real), agent, program)
        })
        .collect();
    agents.sort_by_key(|(place, ..)| *place);
    let mut seen = Vec::new();
    for (one, there) in commented {
        let sees = sees(&core, &one, there.path).await;
        seen.push((one, sees));
    }
    let (mut rows, mut texts) = (Vec::new(), Vec::new());
    for (_, (folder, real), agent, _) in &agents {
        let text = message(&seen, &about, is_fault, folder, real);
        let name = agent.pane_name.as_ref().map(|name| name.as_str());
        let name = name.or(agent.status.reported.app.as_deref());
        rows.push(PickRow {
            text: name.unwrap_or("agent").to_owned(),
            detail: Some(agent.name.clone()),
            row: Some(rows.len() as u64 + 1),
            preview: Some(text.clone()),
            ..PickRow::default()
        });
        texts.push(text);
    }
    if texts.iter().map(String::len).sum::<usize>() > MOST_SHOWN / 2 {
        let why = "this is too long for one message. Remove some comments, or make them shorter";
        return refuse(Reason::NoRoom, why);
    }
    let sent: Vec<_> = seen.into_iter().map(|(one, _)| one).collect();
    let title = match sent.len() {
        _ if is_fault => "Which agent gets this?".to_owned(),
        1 => "Which agent gets your comment?".to_owned(),
        many => format!("Which agent gets your {many} comments?"),
    };
    let Some(nth) = questions::which(&core, at, title, rows).await? else {
        let (pane, tab) = (None, None);
        return Ok(Sent { pane, tab }.into());
    };
    let (_, _, chosen, saw) = agents.swap_remove(nth);
    let (pane, tab) = (chosen.status.pane, chosen.tab);
    // The person can take their time, and another program can run there now.
    let is_free = core.look(|model| {
        let mut agents = model.agents().into_iter();
        let now = agents.find(|one| one.status.pane == pane);
        now.is_some_and(|now| {
            let is_blocked = matches!(now.status.reported.status, Status::Blocked { .. });
            let runs = commands::terminal(model, &PaneRef::Id(pane)).ok();
            runs.as_ref() == Some(&saw)
                && now.status.reported.app == chosen.status.reported.app
                && !is_blocked
        })
    });
    if !is_free {
        let why =
            "the agent asks something now, or it ended. Nothing was sent, and nothing is lost";
        return refuse(Reason::NoAnswer, why);
    }
    let (text, enter) = (texts.swap_remove(nth), false);
    let typed = Typed::Text { text, enter };
    let ((worker, program), bytes) = commands::encoded(&core, &PaneRef::Id(pane), typed).await?;
    // Else each line would be an Enter.
    if !bytes.starts_with(PASTE) {
        let why = "this program takes no paste now. Nothing was sent, and nothing is lost";
        return refuse(Reason::NoAnswer, why);
    }
    let link = core.link(&worker).ok_or(Trouble::Gone)?;
    if is_fault {
        link.send(program, bytes).await?;
        let pane = Some(pane);
        return Ok(Sent { pane, tab }.into());
    }
    let is_it = |one: &Comment| sent.iter().any(|sent| sent.id == one.id);
    // Before the paste: another window can send the same ones now, and only one of the two may.
    core.act(|draft| {
        let project = draft.model.project(&ProjectRef::Id(project))?;
        let same = |one: &&Comment| {
            waits(one)
                && sent
                    .iter()
                    .any(|sent| sent.id == one.id && sent.text == one.text)
        };
        if project.comments.iter().filter(same).count() != sent.len() {
            let why = "somebody sent or changed the comments meanwhile. Look at them again";
            return refuse(Reason::NoAnswer, why);
        }
        let own = project.comments.iter_mut().filter(|one| is_it(one));
        own.for_each(|one| one.state = CommentState::Sent);
        Ok(())
    })?;
    let pasted = link.send(program, bytes).await;
    core.act(|draft| {
        let project = draft.model.project(&ProjectRef::Id(project))?;
        match pasted {
            // Only the last message comes back.
            Ok(()) => project.comments.retain(|one| waits(one) || is_it(one)),
            Err(_) => {
                let own = project.comments.iter_mut().filter(|one| is_it(one));
                own.for_each(|one| one.state = fresh(one.old));
            }
        }
        Ok(())
    })?;
    pasted?;
    let pane = Some(pane);
    Ok(Sent { pane, tab }.into())
}

async fn restore(core: Arc<Core>, args: InProject) -> Result<Answer<Listed>, Refusal> {
    let project = project(&core, &args)?;
    core.act(|draft| {
        let project = draft.model.project(&ProjectRef::Id(project))?;
        for one in project.comments.iter_mut().filter(|one| !waits(one)) {
            one.state = fresh(one.old);
        }
        Ok(())
    })?;
    let comments = core.look(|model| model.comments(project));
    Ok(Listed { comments }.into())
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json};

    use super::*;

    #[test]
    fn a_secret_does_not_go_along() {
        let of = |file: &str| {
            let one = json!({"id": 1, "file": file, "first": 2, "last": 2, "quote": "KEY=abc", "text": "why?", "state": "open"});
            let sees = Sees {
                file: Path::new(file).canonicalize().unwrap_or(file.into()),
                says: "",
                most: usize::MAX,
            };
            written(&from_value(one).unwrap(), &sees, Path::new("/shop"))
        };
        assert_eq!(of("/shop/.env.local"), ".env.local:2\n   > …\n   why?");
        assert_eq!(of("/shop/a.env"), "a.env:2\n   > KEY=abc\n   why?");

        let folder = std::env::temp_dir().join(format!("kea-comments-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(".env"), "").unwrap();
        let link = folder.join("config");
        std::os::unix::fs::symlink(folder.join(".env"), &link).unwrap();
        let said = of(link.to_str().unwrap());
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(!said.contains("KEY=abc"), "{said}");
    }
}
