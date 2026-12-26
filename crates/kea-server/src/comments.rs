//! Comments of the person on lines of files, which an agent gets in one message. They are in the project, so they
//! outlive every window and editor. The Neovim that has a file open says where its lines are now (`comments.lua`).
//!
//! The message and its quotes are adapted from Kea v1 (`src/annotation.rs`, see `NOTICE.md`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kea_nvim::Value;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Comment, CommentId, CommentState, Holds, PaneId, ProjectId, Status, WorkerId,
};
use kea_protocol::text::Text;

use crate::commands;
use crate::core::Core;
use crate::editor::{Which, path, text};
use crate::engine::Typed;
use crate::model::{Model, PaneRef, ProjectRef, Refusal, refuse};
use crate::pick::changed;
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
        let mut all: Vec<_> = all
            .filter(|c| c.state != CommentState::Sent)
            .cloned()
            .collect();
        all.sort_by_key(|c| (OsString::from(c.file.clone()), c.first, c.id));
        all
    }

    /// For the editors of a project.
    pub fn comments_for(&self, worker: &WorkerId) -> Vec<Comment> {
        let own = self.projects.iter();
        let own = own.filter(|project| project.worker.as_ref() == Some(worker));
        own.flat_map(|project| self.comments(project.id)).collect()
    }

    /// What `say` of `comments.lua` gave.
    pub fn comments_moved(&mut self, worker: &WorkerId, said: &[Value]) {
        let read = |one: &Value| {
            let [id, first, last, quote, gone] = one.as_array()?.as_slice() else {
                return None;
            };
            let state = match gone.as_bool()? {
                true => CommentState::LinesGone,
                false => CommentState::Open,
            };
            let quote = shortened(text(quote)?);
            Some((
                CommentId(id.as_u64()?),
                first.as_u64()?,
                last.as_u64()?,
                quote,
                state,
            ))
        };
        let said: Vec<_> = (said.first().and_then(Value::as_array).into_iter().flatten())
            .filter_map(read)
            .collect();
        let own = self.projects.iter_mut();
        for project in own.filter(|project| project.worker.as_ref() == Some(worker)) {
            for (id, first, last, quote, state) in &said {
                let is_it = |c: &Comment| c.id == *id && c.state != CommentState::Sent;
                let Some(at) = project.comments.iter().position(is_it) else {
                    continue;
                };
                let now = Comment {
                    first: *first,
                    last: *last,
                    quote: quote.clone(),
                    state: *state,
                    ..project.comments[at].clone()
                };
                if project.comments[at] != now {
                    Arc::make_mut(project).comments[at] = now;
                }
            }
        }
    }
}

fn shortened(mut quote: String) -> String {
    quote.truncate(quote.floor_char_boundary(LONGEST_QUOTE));
    quote
}

/// For `comments` of `comments.lua`.
pub fn for_neovim(all: &[Comment]) -> Value {
    let one = |c: &Comment| {
        Value::Array(vec![
            c.id.0.into(),
            path(c.file.clone()),
            c.first.into(),
            c.quote.as_str().into(),
            c.last.into(),
            c.text.as_str().into(),
        ])
    };
    all.iter().map(one).collect()
}

fields! {
    struct Add {
        /// What you say about the lines
        text: String,
        /// The file. Without it: the one that the person sees, at their selection or at the line of their cursor
        file: Option<Text>,
        /// The first line that it is about, from 1
        first: Option<u64>,
        /// The last one. Without it: only the first
        last: Option<u64>,
        /// The editor that the person sees, when you give no file
        pane: Option<PaneRef>,
        /// A comment whose place this one takes, with its lines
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
        /// Those that wait to be sent, by file and line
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

    struct Written {
        /// The pane of the agent
        pane: PaneId,
        /// The whole message
        text: String,
    }

    struct Restored {
        /// The IDs of the comments that wait again
        comments: Vec<u64>,
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "comment.add",
        "Write a comment on lines of a file, for an agent. The person sees it below the lines, and sends all of them \
         together",
        write,
    );
    all.add_work(
        "comment.list",
        "Show the comments of a project that wait to be sent, with their files and lines as they are now",
        list,
    );
    all.add_work(
        "comment.remove",
        "Remove comments, such as those that you dealt with",
        remove,
    );
    all.add_work(
        "comment.message",
        "Print the message that an agent gets with all comments of the project. It sends nothing",
        show,
    );
    all.add_work(
        SEND,
        "Paste the message with all comments into the prompt of an agent, without Enter. Only the person does it, in the \
         window",
        send,
    );
    all.add_work(
        "comment.restore",
        "Bring the comments back that went out with the last message",
        restore,
    );
}

/// The project that somebody means.
fn project(
    core: &Core,
    given: Option<&ProjectRef>,
    from: Option<PaneRef>,
) -> Result<ProjectId, Refusal> {
    core.look(|model| {
        let at = match (given, from) {
            (Some(project), _) => model.position(project)?,
            (None, Some(pane)) => model.project_with(model.resolve(&pane)?)?,
            (None, None) => match model.seen() {
                Some(seen) => model.project_with(seen.pane)?,
                None => return refuse(Reason::InvalidParams, "say which project: '--project'"),
            },
        };
        Ok(model.projects[at].id)
    })
}

async fn write(core: Arc<Core>, args: Add) -> Result<Answer<Added>, Refusal> {
    let says = args.text.trim_end().to_owned();
    if says.trim().is_empty() || says.len() > LONGEST {
        return refuse(Reason::InvalidParams, "a comment has 1 to 10,000 bytes");
    }
    if let Some(old) = args.replaces.map(CommentId) {
        core.act(|draft| {
            for project in &mut draft.model.projects {
                if let Some(at) = project.comments.iter().position(|c| c.id == old) {
                    Arc::make_mut(project).comments[at].text = says;
                    return Ok(());
                }
            }
            refuse(Reason::InvalidParams, NO_COMMENT)
        })?;
        return Ok(Added { comment: old.0 }.into());
    }
    let (project, file, first, last, quote) = match args.file {
        Some(file) => {
            let project = project(&core, None, args.from)?;
            let Some(first) = args.first.filter(|first| *first > 0) else {
                return refuse(Reason::InvalidParams, "say which line: '--first 12'");
            };
            let last = args.last.unwrap_or(first).max(first);
            let quote = lines(&core, &file, first, last).await?.0;
            (project, file, first, last, quote)
        }
        None => {
            let by_window = args.pane.is_some();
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
            let view_selects = view.selection.is_some();
            let (first, last, quote) = match view.selection {
                Some(selected) => {
                    let (a, b) = (selected.range.start.line, selected.range.end.line);
                    (a.min(b), a.max(b), selected.text)
                }
                None => {
                    let line = view.cursor.line;
                    let read = editor.read(Which::Pane(pane), line, Some(line)).await?;
                    (line, line, read.map_or(String::new(), |read| read.text))
                }
            };
            // The card is done with it.
            if by_window && view_selects {
                editor.tells("end_selection", vec![]);
            }
            let project = project(&core, None, Some(PaneRef::Id(pane)))?;
            (project, file, first, last, quote)
        }
    };
    let quote = shortened(quote.trim_end_matches('\n').to_owned());
    let id = core.act(|draft| {
        let id = CommentId(draft.model.id());
        let project = draft.model.project(&ProjectRef::Id(project))?;
        if project.comments.len() >= MOST {
            return refuse(
                Reason::NoRoom,
                "a project can have 100 comments. Send or remove some",
            );
        }
        project.comments.push(Comment {
            id,
            file,
            first,
            last,
            quote,
            text: says,
            state: CommentState::Open,
        });
        Ok(id)
    })?;
    Ok(Added { comment: id.0 }.into())
}

const NO_COMMENT: &str = "no comment has this ID. 'kea comment list' has them";

/// Lines of a file as an editor has them, or else the disk, and whether they are not saved.
async fn lines(core: &Core, file: &Text, first: u64, last: u64) -> Result<(String, bool), Refusal> {
    match commands::read_file(core, file.clone(), first, Some(last)).await {
        Ok((read, _)) if first <= read.lines => return Ok((read.text, read.unsaved)),
        Ok(_) => return refuse(Reason::InvalidParams, "the file has no such line"),
        Err(refusal) if refusal.reason != Reason::NoEditor => return Err(refusal),
        Err(_) => {}
    }
    let from = PathBuf::from(OsString::from(file.clone()));
    let read = tokio::task::spawn_blocking(move || std::fs::read_to_string(from)).await;
    let Ok(Ok(all)) = read else {
        return refuse(Reason::InvalidParams, "Kea cannot read this file as text");
    };
    let (skip, count) = (first as usize - 1, (last - first) as usize + 1);
    let found: Vec<_> = all.lines().skip(skip).take(count).collect();
    match found.is_empty() {
        true => refuse(Reason::InvalidParams, "the file has no such line"),
        false => Ok((found.join("\n"), false)),
    }
}

async fn list(core: Arc<Core>, args: InProject) -> Result<Answer<Listed>, Refusal> {
    let project = project(&core, args.project.as_ref(), args.from)?;
    let comments = core.look(|model| model.comments(project));
    Ok(Listed { comments }.into())
}

async fn remove(core: Arc<Core>, args: Remove) -> Result<Answer<Listed>, Refusal> {
    let comments = core.act(|draft| {
        let mut gone = Vec::new();
        for project in &mut draft.model.projects {
            let is_it = |c: &Comment| args.comments.contains(&c.id.0);
            if project.comments.iter().any(is_it) {
                gone.extend(Arc::make_mut(project).comments.extract_if(.., |c| is_it(c)));
            }
        }
        match gone.len() == args.comments.len() {
            true => Ok(gone),
            false => refuse(Reason::InvalidParams, NO_COMMENT),
        }
    })?;
    Ok(Listed { comments }.into())
}

async fn show(core: Arc<Core>, args: Message) -> Result<Answer<Written>, Refusal> {
    Ok(message(&core, args).await?.0.into())
}

/// The message for an agent, and which comments of which project it has.
async fn message(
    core: &Core,
    args: Message,
) -> Result<(Written, ProjectId, Vec<CommentId>), Refusal> {
    let agent = match args.pane {
        Some(pane) => core.look(|model| model.resolve(&pane))?,
        None => core.look(Model::agent_meant).ok_or_else(|| {
            let why = "nobody knows which agent you mean. Type to it first, or name its pane: 'kea agents' has them";
            Refusal::new(Reason::NoSuchPane, why)
        })?,
    };
    let project = project(core, None, args.from.or(Some(PaneRef::Id(agent))))?;
    let (comments, folder) = core.look(|model| {
        let folder = model.look(agent)?.0.folder.clone();
        Ok::<_, Refusal>((
            model.comments(project),
            PathBuf::from(OsString::from(folder)),
        ))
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
        // The words of now, when somebody changed them since the editor said them last.
        let unsaved = match one.state {
            CommentState::Open => lines(core, &one.file, one.first, one.last)
                .await
                .is_ok_and(|(_, unsaved)| unsaved),
            CommentState::LinesGone | CommentState::Sent => false,
        };
        parts.push(written(nth + 1, one, unsaved, &folder));
    }
    parts.push(ASKS.to_owned());
    let ids = comments.iter().map(|one| one.id).collect();
    let text = parts.join("\n\n");
    Ok((Written { pane: agent, text }, project, ids))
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

async fn send(core: Arc<Core>, args: Message) -> Result<Answer<Written>, Refusal> {
    let (written, project, ids) = message(&core, args).await?;
    let agent = written.pane;
    let status = core.look(|model| {
        let agents = model.agents().into_iter();
        let mut own = agents.filter(|one| one.status.pane == agent);
        own.next().map(|one| one.status.reported.status)
    });
    if let Some(Status::Blocked { .. }) = status {
        let why = "the agent asks something now. Answer it first. Your comments are still here";
        return refuse(Reason::NoAnswer, why);
    }
    let (worker, program) = commands::until_connected(&core, &PaneRef::Id(agent)).await?;
    let typed = Typed::Text {
        text: written.text.clone(),
        enter: false,
    };
    let bytes = core.engine.encode((worker.clone(), program), typed).await;
    let bytes = bytes.or_else(|why| refuse(Reason::System, why))?;
    // Else each line would be an Enter.
    if !bytes.starts_with(PASTE) {
        let why = "this program takes no paste now. Your comments are still here";
        return refuse(Reason::NoAnswer, why);
    }
    let link = core.link(&worker).ok_or(crate::link::Trouble::Gone)?;
    link.send(program, bytes).await?;
    core.act(|draft| {
        let project = draft.model.project(&ProjectRef::Id(project))?;
        project
            .comments
            .retain(|one| one.state != CommentState::Sent);
        for one in project
            .comments
            .iter_mut()
            .filter(|one| ids.contains(&one.id))
        {
            one.state = CommentState::Sent;
        }
        Ok(())
    })?;
    Ok(written.into())
}

async fn restore(core: Arc<Core>, args: InProject) -> Result<Answer<Restored>, Refusal> {
    let project = project(&core, args.project.as_ref(), args.from)?;
    let comments = core.act(|draft| {
        let project = draft.model.project(&ProjectRef::Id(project))?;
        let sent = project
            .comments
            .iter_mut()
            .filter(|one| one.state == CommentState::Sent);
        let back = sent.map(|one| {
            one.state = CommentState::Open;
            one.id.0
        });
        Ok(back.collect())
    })?;
    Ok(Restored { comments }.into())
}
