//! What an agent and the person said and did, read from the agent's own file into the common form
//! ([`kea_protocol::conversation`]), and what Kea saved of it ([`store`], [`saver`]).
//!
//! These files hold secrets. So no error and no log has a text of them.

mod claude;
pub mod images;
mod saver;
mod store;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use kea_protocol::client::{Turn, TurnEnd};
use kea_protocol::conversation::Saved;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Content, PaneId, ProjectId, TabId, Terminal};
use kea_protocol::text::Text;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::commands;
use crate::core::Core;
use crate::messages::Caller;
use crate::model::{Model, PaneRef, ProjectRef, Refusal, refuse};
use crate::opening;
use crate::registry::{Answer, Lines, Registry, choices, fields};
use crate::resume::{self, Again, KEEPS, is_id};
use claude::{Index, Unreadable};
use store::{Mark, Trouble, Unread, Which};

pub use saver::{Saves, changed, look, name, start};
pub use store::{Named, Store, Whose};

/// The most text of one answer. In JSON it can take twice as much, and that still fits in a message.
const MOST_TEXT: usize = 1 << 20;
/// A file of 300 MB takes a second or two. A disk that does not answer takes for ever.
const READS: Duration = Duration::from_secs(60);
/// A file that nobody wrote to for so long has the whole turn.
const RESTS: Duration = Duration::from_millis(300);
const LONGEST_REST: Duration = Duration::from_secs(3);
/// To find a file.
const LOOKS: Duration = Duration::from_secs(5);

/// So many read at the same time, so that many large ones do not take all disks and processors. A disk that does not
/// answer holds one place.
const MOST_READERS: usize = 4;
/// So many rows does a list have when nobody asks for more: agents read it.
const LISTED: u64 = 20;

/// Every terminal, with its project and its pane.
pub type Terminals = [(ProjectId, PaneId, Terminal)];

/// Of so many conversations the server knows where the lines are, while somebody reads them part by part.
const MOST_KEPT: usize = 8;

/// Who reads a conversation now, and where the lines are of those that nobody has read to the end yet. The one that was
/// asked for last is at the end.
#[derive(Clone)]
pub struct Reads {
    places: Arc<Semaphore>,
    kept: Arc<Mutex<Vec<Index>>>,
    images: Arc<Mutex<Vec<Arc<images::Images>>>>,
}

impl Default for Reads {
    fn default() -> Reads {
        Reads {
            places: Arc::new(Semaphore::new(MOST_READERS)),
            kept: Arc::default(),
            images: Arc::default(),
        }
    }
}

impl Reads {
    fn take(&self, is_it: impl Fn(&Index) -> bool) -> Option<Index> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let at = kept.iter().position(is_it)?;
        Some(kept.remove(at))
    }

    fn keep(&self, index: Index) {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.len() == MOST_KEPT {
            kept.remove(0);
        }
        kept.push(index);
    }
}

pub fn add(all: &mut Registry) {
    all.add_wait(
        "conversation.show",
        "Print what the person and an agent said and did, in one form for each agent: all of it, also long outputs, so \
         send it to a file or `less`. With `--json`, each line is one JSON object. Only for Claude Code now",
        show,
    );
    all.add_wait(
        "conversation.list",
        "Show the conversations of a project that Kea saved, the last one at the end. It saves each one after each turn, \
         only for Claude Code now",
        list,
    );
    all.add_work(
        "conversation.open",
        "Open a saved conversation again, in a new tab of its project. When the agent deleted its own file, Kea puts it \
         back, and never over another one",
        open,
    );
    all.add_wait(
        "agent.turn",
        "For the link in an agent: says that its turn ended, or that it leaves its conversation",
        turn,
    );
}

fields! {
    struct Nothing {}

    struct Says {
        /// How the turn ended. `left`: no turn, the agent leaves this conversation
        ended: Ended,
        /// The agent's own ID of the conversation
        conversation: String,
        /// The agent's own file with the conversation
        file: Text,
    }

    struct Wanted {
        /// The pane with the agent. Without it, an ID, or a file, in a pane of Kea: that pane
        pane: Option<PaneRef>,
        /// The agent's own ID of the conversation, also of one that no pane has
        id: Option<String>,
        /// The agent's own file with the conversation
        file: Option<Text>,
        /// With `id`: only what Kea saved of it in this project
        project: Option<ProjectRef>,
        /// For a program: `next` of the answer before
        after: Option<String>,
    }

    struct Shown {
        /// The next part of the form, as lines of JSON. The end of a part can be in the middle of a line
        text: Lines,
        /// Where the next part begins. Without it: that was all
        next: Option<String>,
    }

    struct List {
        /// The project
        project: Option<ProjectRef>,
        /// A pane of the project. In a pane of Kea, it is that one
        from: Option<PaneRef>,
        /// How many, the newest ones. Without it: 20
        last: Option<u64>,
    }

    struct Listed {
        /// Each with its ID, its size, and the pane that has it now
        conversations: Vec<Saved>,
    }

    struct Open {
        /// The agent's own ID of the conversation
        id: String,
        /// Only a conversation of this project. Without it: of any
        project: Option<ProjectRef>,
        /// The folder of the pane. Without it: where the conversation began
        folder: Option<Text>,
    }

    struct Opened {
        /// The new tab
        tab: TabId,
        /// The pane in it
        pane: PaneId,
    }
}

/// Where a part begins: so much of the file counts, and so many steps and bytes of the next one were given.
#[derive(Debug, Clone, PartialEq)]
struct Place {
    len: u64,
    step: usize,
    byte: usize,
    /// Of the conversation. A pane can have another one by now.
    id: String,
}

impl Place {
    fn read(text: &str) -> Option<Place> {
        let mut parts = text.splitn(4, '.');
        Some(Place {
            len: parts.next()?.parse().ok()?,
            step: parts.next()?.parse().ok()?,
            byte: parts.next()?.parse().ok()?,
            id: parts.next()?.to_owned(),
        })
    }

    fn write(self) -> String {
        format!("{}.{}.{}.{}", self.len, self.step, self.byte, self.id)
    }
}

/// What `after` says.
enum From {
    /// In the file of the agent.
    Own(Place),
    /// In what Kea saved of the conversation with this ID.
    Saved(Mark, String),
}

/// Before the place in what Kea saved. That in the file of an agent begins with a number.
const SAVED: &str = "saved.";

impl From {
    fn read(text: &str) -> Option<From> {
        let Some(mark) = text.strip_prefix(SAVED) else {
            return Place::read(text).map(From::Own);
        };
        let mut parts = mark.splitn(3, '.');
        let mark = Mark {
            part: parts.next()?.parse().ok()?,
            at: parts.next()?.parse().ok()?,
        };
        Some(From::Saved(mark, parts.next()?.to_owned()))
    }
}

/// What somebody wants to read.
enum Source {
    /// The conversation with this ID: the file of the agent, or else what Kea saved of it in this project, or in any.
    Id(String, Option<Named>),
    /// Only what Kea saved of it in this project.
    Saved(String, Named),
    File(PathBuf),
}

async fn show(core: Arc<Core>, args: Wanted) -> Result<Answer<Shown>, Refusal> {
    let from = args.after.as_deref().map(|after| match From::read(after) {
        Some(from) => Ok(from),
        None => refuse(Reason::InvalidParams, "`after` is not from an answer"),
    });
    let from = from.transpose()?;
    let wanted = (args.pane, args.id, args.file, args.project);
    if !matches!(wanted, (Some(_), None, None, None)) && Caller::is_limited() {
        let why = "the settings of this machine allow yours only the conversation of a pane";
        return refuse(Reason::NotAllowed, why);
    }
    let source = match wanted {
        (Some(pane), None, None, None) => of_pane(&core, &pane)?,
        (None, Some(id), None, _) if !is_id(&id) => return no_id(),
        // An account window can only ask so, and `hears.rs` looks only at the project. So nothing else may answer.
        (None, Some(id), None, Some(project)) => Source::Saved(id, project_of(&core, &project)?),
        (None, Some(id), None, None) => Source::Id(id, None),
        (None, None, Some(file), None) => {
            Source::File(PathBuf::from(std::ffi::OsString::from(file)))
        }
        _ => {
            let why = "say one of these: a pane, `id`, or `file`. `project` goes only with `id`";
            return refuse(Reason::InvalidParams, why);
        }
    };
    let (home, reads) = (core.home.clone(), core.conversations.clone());
    let store = core.saves.store.clone();
    on_the_disk(&core, move || {
        let (file, notices) = match source {
            Source::Saved(id, project) => return saved(&store, Some(&project), &id, from),
            Source::Id(id, project) => match find(&home, &id) {
                Some(found) if !matches!(from, Some(From::Saved(..))) => found,
                _ => return saved(&store, project.as_ref(), &id, from),
            },
            Source::File(file) => (file, Vec::new()),
        };
        let id = file.file_stem().unwrap_or_default().to_string_lossy();
        let place = match from {
            None => None,
            Some(From::Own(place)) if place.id == id => Some(place),
            Some(_) => return another(),
        };
        let result = part(&reads, &file, &id, place).or_else(|why| match why {
            Unreadable::System(why) => {
                refuse(Reason::System, format!("cannot read the file: {why}"))
            }
            Unreadable::NotKnown(why) => refuse(
                Reason::System,
                format!("cannot read the conversation: {why}"),
            ),
            Unreadable::Changed => refuse(
                Reason::System,
                "the file of the agent changed while it was read. Ask again",
            ),
        })?;
        Ok(Answer { result, notices })
    })
    .await
}

fn no_id<T>() -> Result<T, Refusal> {
    refuse(Reason::InvalidParams, "`id` is no ID")
}

fn another<T>() -> Result<T, Refusal> {
    let why = "this is another conversation than the one that `after` is from. Begin again without `after`";
    refuse(Reason::InvalidParams, why)
}

/// Takes one of the places for a reader, and gives up on a disk that does not answer.
async fn on_the_disk<T: Send + 'static>(
    core: &Core,
    work: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    let places = core.conversations.places.clone();
    let work = async {
        let place = places.acquire_owned().await;
        tokio::task::spawn_blocking(move || {
            let _until_the_end = place;
            work()
        })
        .await
    };
    match timeout(READS, work).await {
        Ok(done) => done.unwrap_or_else(|_| refuse(Reason::System, "the reader failed")),
        Err(_) => refuse(Reason::NoAnswer, "the disk does not answer"),
    }
}

impl std::convert::From<Trouble> for Refusal {
    fn from(why: Trouble) -> Refusal {
        Refusal::new(Reason::System, why.to_string())
    }
}

/// A part of what Kea saved.
fn saved(
    store: &Store,
    project: Option<&Named>,
    id: &str,
    from: Option<From>,
) -> Result<Answer<Shown>, Refusal> {
    let mark = match from {
        None => None,
        Some(From::Saved(mark, of)) if of == id => Some(mark),
        Some(_) => return another(),
    };
    let Some(saved) = store.find(project, id)? else {
        return not_saved(project);
    };
    let (text, next) = store.form(&saved, mark.as_ref(), MOST_TEXT)?;
    let lacks = Store::form_lacks(&saved);
    if text.is_empty() {
        let why = lacks.unwrap_or("nothing of it is saved yet");
        return refuse(
            Reason::System,
            format!("cannot read the conversation: {why}"),
        );
    }
    let next = next.map(|Mark { part, at }| format!("{SAVED}{part}.{at}.{id}"));
    let lacks = lacks.filter(|_| next.is_none());
    let notices = lacks.map(|why| format!("the end of it is missing here: {why}"));
    let result = Shown {
        text: Lines(text),
        next,
    };
    Ok(Answer {
        result,
        notices: notices.into_iter().collect(),
    })
}

fn not_saved<T>(project: Option<&Named>) -> Result<T, Refusal> {
    let why = match project {
        Some(_) => "Kea saved no conversation with this ID in this project",
        None => {
            "this machine has no conversation with this ID: the agent has no file of it, and Kea saved none"
        }
    };
    refuse(Reason::InvalidParams, why)
}

fn project_of(core: &Core, project: &ProjectRef) -> Result<Named, Refusal> {
    core.look(|model| {
        let project = &model.projects[model.position(project)?];
        Ok(Named::of(&model.projects, project, &core.machine))
    })
}

fn project_with(model: &Model, pane: PaneId) -> Result<ProjectId, Refusal> {
    Ok(model.projects[model.project_with(pane)?].id)
}

async fn list(core: Arc<Core>, args: List) -> Result<Answer<Listed>, Refusal> {
    let project = match (args.project, args.from) {
        (Some(project), _) => project_of(&core, &project)?,
        (None, Some(pane)) => {
            let project = core.look(|model| project_with(model, model.resolve(&pane)?))?;
            project_of(&core, &ProjectRef::Id(project))?
        }
        (None, None) => return refuse(Reason::InvalidParams, "<project> is missing"),
    };
    let store = core.saves.store.clone();
    let mut all = on_the_disk(&core, move || Ok(store.all(Some(&project)))).await?;
    all.sort_by_key(|saved| {
        saved
            .as_ref()
            .map_or_else(|unread| unread.at, |saved| saved.at)
    });
    let (last, count) = (args.last.unwrap_or(LISTED) as usize, all.len());
    let panes = saver::of_panes(&core);
    let row = |saved: Result<store::Saved, Unread>| {
        let saved = match saved {
            Ok(saved) => saved,
            Err(Unread {
                agent, id, at, why, ..
            }) => {
                let (title, folder, pane, bytes, packed) = Default::default();
                let lacks = Some(why.to_string());
                return Saved {
                    id,
                    agent,
                    title,
                    folder,
                    at,
                    bytes,
                    packed,
                    pane,
                    lacks,
                };
            }
        };
        let (bytes, packed) = saved.sizes();
        let mut panes = panes.values().filter(|_| !saved.is_second());
        Saved {
            pane: panes.find_map(|(which, pane)| pane.filter(|_| which.id == saved.id)),
            lacks: saved.lacks(),
            id: saved.id,
            agent: saved.agent,
            title: saved.title,
            folder: saved.folder,
            at: saved.at,
            bytes,
            packed,
        }
    };
    let newest = all.into_iter().skip(count.saturating_sub(last));
    let result = Listed {
        conversations: newest.map(row).collect(),
    };
    let notices = match count > last {
        true => vec![format!("the last {last} of {count}. '--last' gives more")],
        false => Vec::new(),
    };
    Ok(Answer { result, notices })
}

async fn open(core: Arc<Core>, args: Open) -> Result<Answer<Opened>, Refusal> {
    let Open {
        id,
        project,
        folder,
    } = args;
    if !is_id(&id) {
        return no_id();
    }
    let project = project.map(|project| project_of(&core, &project));
    let project = project.transpose()?;
    core.look(|model| is_free(model, &core, &id))?;
    let (store, home, own) = (core.saves.store.clone(), core.home.clone(), id.clone());
    let projects = saver::projects(&core);
    let saved = on_the_disk(&core, move || {
        let Some(saved) = store.find(project.as_ref(), &own)? else {
            return not_saved(project.as_ref());
        };
        let project = project.map(|project| project.id);
        let Some(project) = project.or_else(|| store.project_with(&saved, &projects)) else {
            let why = "the project of this conversation is not in Kea any more. 'kea conversation show --id' prints it";
            return refuse(Reason::NoSuchProject, why);
        };
        store.put_back(&saved, &home)?;
        Ok((saved, project))
    });
    let (saved, project) = saved.await?;
    let is_there = |folder: &Text| PathBuf::from(std::ffi::OsString::from(folder.clone())).is_dir();
    // Such as a worktree that was removed. An agent goes on in any folder.
    let gone = saved.folder.as_ref().filter(|folder| !is_there(folder));
    let notice = gone.filter(|_| folder.is_none()).map(|_| {
        "the folder where it began is gone, so it goes on in the one of the project".to_owned()
    });
    let folder = folder.or(saved.folder.clone().filter(is_there));
    let Some(again) = Again::with(&saved.agent, &id, folder.clone()) else {
        let why = format!("Kea cannot open a conversation of {} yet", saved.agent);
        return refuse(Reason::NoLink, why);
    };
    // Looked at again in the step that makes the pane: two in one conversation would write over each other.
    let check = {
        let core = core.clone();
        move |model: &Model| is_free(model, &core, &id)
    };
    let mut answer = commands::tab_with(core, project, folder, again, check).await?;
    answer.notices.extend(notice);
    let (tab, pane) = answer.result;
    Ok(Answer {
        result: Opened { tab, pane },
        notices: answer.notices,
    })
}

/// Whether no agent that runs has this conversation, or gets it just now.
fn is_free(model: &Model, core: &Core, id: &str) -> Result<(), Refusal> {
    let mut all = saver::of_terminals(&model.all_terminals(), &core.resumes).into_values();
    let pane = all.find_map(|(which, pane)| pane.filter(|_| which.id == id));
    // In this order: when it is open there, it is with the link before it goes from the others.
    let pane = pane.or_else(|| opening::pane_for(core, id));
    match pane.or_else(|| core.messages.read(model).panes_with(id).next()) {
        Some(PaneId(pane)) => {
            let why = format!("the agent in pane {pane} has this conversation now");
            refuse(Reason::InvalidParams, why)
        }
        None => Ok(()),
    }
}

/// The conversation in a pane, also of an agent that has ended.
fn of_pane(core: &Core, pane: &PaneRef) -> Result<Source, Refusal> {
    let (project, terminal) = core.look(|model| {
        let id = model.resolve(pane)?;
        let project = project_with(model, id)?;
        match &model.look(id)?.0.content {
            Content::Terminal(terminal) => Ok((project, terminal.clone())),
            _ => refuse(Reason::NoTerminal, "the pane has no terminal"),
        }
    })?;
    let again = core.resumes.of(&terminal);
    match again.as_ref().and_then(|again| again.conversation()) {
        Some((agent, id)) if KEEPS.iter().any(|keeps| keeps.agent == agent) => {
            let project = project_of(core, &ProjectRef::Id(project))?;
            Ok(Source::Id(id.to_owned(), Some(project)))
        }
        Some((agent, _)) => {
            let why = format!("Kea cannot read a conversation of {agent} yet");
            refuse(Reason::NoLink, why)
        }
        None => {
            let why = "no agent in this pane said which conversation it has. Claude Code says it with its first \
                       message, when it has the plugin of 'kea guide claude'. Or take `--id`";
            refuse(Reason::NoLink, why)
        }
    }
}

/// Each file with this ID: its agent, when it was written, and where it is.
fn files(home: &Path, id: &str) -> Vec<(&'static str, Option<SystemTime>, PathBuf)> {
    let mut found = Vec::new();
    for keeps in &KEEPS {
        let folders = fs::read_dir(home.join(keeps.folder));
        for folder in folders.into_iter().flatten().flatten() {
            let file = folder.path().join(format!("{id}.{}", keeps.ending));
            if let Ok(about) = file.metadata()
                && about.is_file()
            {
                found.push((keeps.agent, about.modified().ok(), file));
            }
        }
    }
    found
}

/// The file of this agent with this ID that this path leads to, as [`files`] has it.
fn is_one(home: &Path, agent: &str, id: &str, file: &Path) -> Option<PathBuf> {
    let file = file.canonicalize().ok()?;
    let is_it = |found: &Path| found.canonicalize().is_ok_and(|found| found == file);
    let found = is_id(id).then(|| files(home, id))?.into_iter();
    (found.filter(|(of, ..)| *of == agent)).find_map(|(.., found)| is_it(&found).then_some(found))
}

choices! {
    Ended { Done = "done", Stopped = "stopped", Failed = "failed", Left = "left" }
}

#[derive(Clone, Copy)]
enum Ended {
    Done,
    Stopped,
    Failed,
    Left,
}

/// Only an agent itself says it, and only of its own pane: so no pane is named. It is no proof:
/// see [`resume::agent_that_calls`].
async fn turn(core: Arc<Core>, args: Says) -> Result<Answer<Nothing>, Refusal> {
    let Some((pane, agent)) = resume::agent_that_calls(&core) else {
        let why = "only an agent in a pane of Kea can say this, of itself";
        return refuse(Reason::NoLink, why);
    };
    let Says {
        ended,
        conversation,
        file,
    } = args;
    let (home, id) = (core.home.clone(), conversation.clone());
    let path = PathBuf::from(std::ffi::OsString::from(file.clone()));
    // The pane can be gone when the turn is saved, and its project too.
    let project = core.look(|model| {
        saver::see(&core, model);
        project_with(model, pane)
    })?;
    let look = tokio::task::spawn_blocking(move || is_one(&home, agent, &id, &path));
    let own = match timeout(LOOKS, look).await {
        Ok(Ok(Some(own))) => own,
        Ok(_) => {
            let why = format!("this is no file of a conversation of {agent} with this ID");
            return refuse(Reason::InvalidParams, why);
        }
        Err(_) => return refuse(Reason::NoAnswer, "the disk does not answer"),
    };
    let which = Which {
        project,
        agent,
        id: conversation.clone(),
    };
    let turn = Turn {
        pane,
        agent: agent.to_owned(),
        conversation,
        file,
        ended: match ended {
            Ended::Done => TurnEnd::Done,
            Ended::Stopped => TurnEnd::Stopped,
            Ended::Failed => TurnEnd::Failed,
            Ended::Left => TurnEnd::Left,
        },
    };
    // The agent can end now, and with it the program that asks.
    tokio::task::spawn_blocking(move || {
        rest(&own);
        core.tell_turn(turn);
        core.saves.want(which, Some(own));
    });
    Ok(Nothing {}.into())
}

/// Claude Code writes the last answer some 80 ms after it says that the turn ended. The next turn can write on for long,
/// so this has an end.
fn rest(file: &Path) {
    let len = || file.metadata().map(|about| about.len()).ok();
    let (begun, mut before) = (Instant::now(), len());
    while begun.elapsed() < LONGEST_REST {
        sleep(RESTS);
        let now = len();
        if now == before {
            return;
        }
        before = now;
    }
}

/// The file with this ID, and what the caller should know about it.
fn find(home: &Path, id: &str) -> Option<(PathBuf, Vec<String>)> {
    let mut found: Vec<_> = files(home, id)
        .into_iter()
        .map(|(_, modified, file)| (modified, file))
        .collect();
    found.sort();
    let count = found.len();
    let (_, file) = found.pop()?;
    let notices = match count {
        1 => Vec::new(),
        _ => vec![format!(
            "{count} files have this ID. This is the one that was written last"
        )],
    };
    Some((file, notices))
}

fn part(reads: &Reads, file: &Path, id: &str, from: Option<Place>) -> Result<Shown, Unreadable> {
    let len = from.as_ref().map(|from| from.len);
    let index = match len.and_then(|len| reads.take(|index| index.is_of(file, len))) {
        Some(index) => index,
        None => Index::of(file, len)?,
    };
    let len = index.len();
    let mut place = from.unwrap_or(Place {
        len,
        step: 0,
        byte: 0,
        id: id.to_owned(),
    });
    let mut text = String::new();
    let next = loop {
        let Some(lines) = index.step(place.step)? else {
            break None;
        };
        let rest = lines.get(place.byte..).ok_or(Unreadable::Changed)?;
        let room = MOST_TEXT - text.len();
        if rest.len() <= room {
            text += rest;
            place.step += 1;
            place.byte = 0;
            continue;
        }
        // One that fits in the next part stays whole, so it is read once more and not cut.
        if text.is_empty() {
            let end = rest.floor_char_boundary(room);
            text += &rest[..end];
            place.byte += end;
        }
        break Some(place.write());
    };
    if next.is_some() {
        reads.keep(index);
    }
    Ok(Shown {
        text: Lines(text),
        next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An output that is larger than a part, with characters of several bytes, while the agent writes on.
    #[test]
    fn the_parts_together_are_the_whole() {
        let said = |id: &str, text: &str| {
            format!(
                "{{\"type\":\"user\",\"uuid\":\"{id}\",\"message\":{{\"content\":\"{text}\"}}}}\n"
            )
        };
        let later = said("p2", "Later");
        let (begun, rest) = later.split_at(20);
        let long = "aé漢".repeat(MOST_TEXT / 2);
        let folder = std::env::temp_dir();
        let file = folder.join(format!("kea-talk-{}-parts.jsonl", std::process::id()));
        fs::write(&file, said("p1", &long) + begun).unwrap();
        let reads = Reads::default();
        let (mut text, mut place, mut parts) = (String::new(), None, 0);
        loop {
            let Shown {
                text: Lines(more),
                next,
            } = part(&reads, &file, "own.1", place).unwrap();
            assert!(more.len() <= MOST_TEXT);
            (text, parts) = (text + &more, parts + 1);
            fs::write(&file, said("p1", &long) + begun + rest).unwrap();
            // As when many others read something else meanwhile.
            reads.take(|_| true);
            match next {
                Some(next) => place = Some(Place::read(&next).unwrap()),
                None => break,
            }
        }
        assert!(parts > 3);
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[1]["text"] == *long);
        assert_eq!(lines[2]["kind"], "line that is not whole");
    }

    /// Finding the lines of a large one takes a second. With one place for all, two readers did it again for each part.
    #[test]
    fn readers_do_not_push_each_other_out() {
        let long = "a".repeat(MOST_TEXT);
        let line = format!(r#"{{"type":"user","uuid":"p1","message":{{"content":"{long}"}}}}"#);
        let folder = std::env::temp_dir();
        let files = ["one", "two"]
            .map(|name| folder.join(format!("kea-talk-{}-{name}.jsonl", std::process::id())));
        let reads = Reads::default();
        let begin = |file: &PathBuf| {
            fs::write(file, format!("{line}\n")).unwrap();
            part(&reads, file, "own", None).unwrap().next.unwrap()
        };
        let next = files.each_ref().map(begin);
        for (file, next) in files.iter().zip(next) {
            // Now nobody can find its lines again.
            fs::remove_file(file).unwrap();
            assert!(part(&reads, file, "own", Place::read(&next)).is_ok());
        }
    }
}
