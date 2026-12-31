//! The model: what a server keeps and every client can read. `docs/architecture.md`, section 2,
//! says what each word means. The rules are in `kea-server`, which makes every change.

use std::collections::HashSet;

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::hello::MachineId;
use crate::text::Text;
use crate::worker::{Exit, Listed, ProgramId, Time};

/// IDs of one server never meet: a project, a tab, and a pane never have the same number, and a
/// number is never used again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TabId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PaneId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QuestionId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommentId(pub u64);

/// What the person wrote about some lines of a file, for an agent. The server has it, and the editor that has the file
/// open says where its lines are now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: CommentId,
    pub file: Text,
    /// Its first and last line, from 1, or where they were.
    pub first: u64,
    pub last: u64,
    /// The words that it is about, by which its lines are found again.
    pub quote: String,
    pub text: String,
    /// It is about lines that a change removed, which a review shows: the first of them in the old text, from 1. Then
    /// `first` and `last` say where they would be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<u64>,
    pub state: CommentState,
}

/// A broken comment, or one of a newer Kea, must not take the whole state with it.
fn known<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Comment>, D::Error> {
    let all = Vec::<Value>::deserialize(from)?.into_iter();
    Ok(all
        .filter_map(|one| serde_json::from_value(one).ok())
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentState {
    /// Its lines are in the file.
    Open,
    /// Somebody deleted its lines. It is `open` again when they come back.
    LinesGone,
    /// An agent got it with the last message, and no editor shows it. `comment restore` makes it `open` again.
    Sent,
}

/// A program in a pane of another machine, as that machine says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct There {
    pub machine: MachineId,
    /// The host name of the machine, only to show it.
    pub host: String,
    /// The pane that its server found the program in. `None`: it found none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<PaneId>,
    /// The name of that pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<Label>,
    /// The agent in it, as [`Reported::app`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The project of that pane. An older Kea can have `guest_of` in its place: the project that the pane helped.
    #[serde(default, alias = "guest_of", deserialize_with = "far_project")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<FarProject>,
}

fn far_project<'de, D: Deserializer<'de>>(from: D) -> Result<Option<FarProject>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Said {
        Own(FarProject),
        Helped { project: FarProject },
    }
    let said = Option::<Said>::deserialize(from)?;
    Ok(said.map(|(Said::Own(project) | Said::Helped { project })| project))
}

impl There {
    pub fn who(&self) -> Who {
        Who {
            name: self.name.clone(),
            app: self.app.clone(),
            is_private: false,
        }
    }

    /// Takes the name of a local project out, for each computer but its own, and who was in its pane. `None`: for all.
    pub fn hide_local(&mut self, to: Option<&MachineId>) {
        let is_own = to == Some(&self.machine);
        let is_hidden = |project: &mut FarProject| project.cloud.is_none() && !is_own;
        if self.project.take_if(is_hidden).is_some() {
            (self.name, self.app) = (None, None);
        }
    }
}

/// Who was in a pane, so that everybody can still see it when the pane is gone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    /// The name of the pane, or of a tab that had only this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<Label>,
    /// The agent in it, as [`Reported::app`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The pane is of another project than the task, and that one is local: no other computer hears of its panes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_private: bool,
}

impl Who {
    /// Such as in what an older Kea wrote.
    pub fn is_unknown(&self) -> bool {
        self.name.is_none() && self.app.is_none()
    }

    /// What another computer may hear.
    pub fn public(&self) -> Who {
        match self.is_private {
            true => Who::default(),
            false => self.clone(),
        }
    }

    /// With what only `other` knows.
    pub fn or(self, other: &Who) -> Who {
        Who {
            name: self.name.or_else(|| other.name.clone()),
            app: self.app.or_else(|| other.app.clone()),
            is_private: self.is_private || other.is_private,
        }
    }
}

/// A project of another machine, as that one says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FarProject {
    pub id: ProjectId,
    pub name: String,
    /// Its ID in the account, when it is not local. The machine that hears this can have the same project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<String>,
}

/// Where a project is, as the person chose it. In a message, one that is not local has `local: false` and `cloud`. A
/// local one has neither, as each project from before.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "PlaceFields", into = "PlaceFields")]
pub enum Place {
    /// Only on this computer.
    #[default]
    Local,
    /// In the Cloudflare account of the person, and so on each computer that is connected to it.
    Cloud {
        /// The same on each of them, unlike [`ProjectId`].
        id: String,
    },
}

#[derive(Serialize, Deserialize)]
struct PlaceFields {
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cloud: Option<String>,
}

fn yes() -> bool {
    true
}

fn is_yes(local: &bool) -> bool {
    *local
}

impl From<PlaceFields> for Place {
    fn from(fields: PlaceFields) -> Place {
        match fields.cloud {
            Some(id) if !fields.local => Place::Cloud { id },
            _ => Place::Local,
        }
    }
}

impl From<Place> for PlaceFields {
    fn from(place: Place) -> PlaceFields {
        let cloud = place.id().map(str::to_owned);
        PlaceFields {
            local: cloud.is_none(),
            cloud,
        }
    }
}

impl Place {
    pub fn is_local(&self) -> bool {
        *self == Place::Local
    }

    /// In the account.
    pub fn id(&self) -> Option<&str> {
        match self {
            Place::Local => None,
            Place::Cloud { id } => Some(id),
        }
    }
}

/// A text from a program in one pane to the agent in another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Never used again, also not by a later server.
    pub id: u64,
    /// The pane that the server found the sender in. `None`: the person, or a program in no pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<PaneId>,
    /// The name that this pane had then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<Label>,
    /// The plugin whose line in `run` sent it: the server started that program. `from` is not there then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    pub to: PaneId,
    /// The message that this one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<u64>,
    /// It is from Kea itself, about this task: what it waited for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    /// With `task`: it is no line of Kea, but the text of this entry in the thread of that task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<Wakes>,
    /// It is from Kea itself, about who is the orchestrator.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub about_role: bool,
    /// Who sent it from another machine. `from` and `name` are not there then: their panes are of this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub there: Option<There>,
    /// In seconds since 1970.
    pub since: u64,
    #[serde(flatten)]
    pub state: MessageState,
    /// Why one that waits does not arrive when the agent rests. Only `message.list` says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<String>,
    pub text: String,
}

impl Message {
    pub fn is_of_kea(&self) -> bool {
        self.task.is_some() && self.entry.is_none() || self.about_role
    }
}

/// The entry of a thread that a message brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wakes {
    pub number: u64,
    #[serde(flatten)]
    pub kind: EntryKind,
    /// The agent that gets it is the one that it is for, and not one that only follows.
    pub for_you: bool,
}

/// One text in the thread of a task. It never changes. `task.show` gives them, and the state has only their count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Of the same row as the numbers of tasks and messages.
    pub number: u64,
    /// Who wrote it, in the form of who gave a task.
    #[serde(flatten)]
    pub by: Giver,
    /// Who was in that pane of this machine then.
    #[serde(default, skip_serializing_if = "Who::is_unknown")]
    pub who: Who,
    /// In seconds since 1970.
    pub since: u64,
    #[serde(flatten)]
    pub kind: EntryKind,
    pub text: String,
}

impl Entry {
    /// See [`There::hide_local`].
    pub fn hide_local(&mut self, to: Option<&MachineId>) {
        self.by.hide_local(to);
        self.who = self.who.public();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntryKind {
    Note,
    /// It is open until an answer to it is there.
    Question,
    Answer {
        /// The number of the question.
        to: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MessageState {
    /// Until the agent is at its prompt. Then it is `taken`, or `not_delivered` when its pane ends before.
    Waiting,
    /// The agent has it in its conversation.
    Taken,
    /// The program of the pane ended, or somebody closed the pane.
    NotDelivered,
}

/// Something for the person, from Kea, an agent, a script, or a plugin. All of its texts are safe to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    /// Never used again. One that takes the place of an older one keeps its number.
    pub id: u64,
    /// The sender's own name for it. The next one with the same key takes its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `notify show` gives them. They are too long for each change of the state.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_details: bool,
    pub level: Level,
    pub from: Sender,
    /// That of its pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    /// In seconds since 1970.
    pub since: u64,
    /// So many times with the same words.
    pub times: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
    #[serde(flatten)]
    pub state: NotificationState,
}

/// The next one weighs more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Warning,
    Error,
}

/// What a plugin says in the header of the pane with the keys, or as a ring in the foot of the sidebar. The texts are
/// safe to show.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FooterWord {
    /// The name of the plugin.
    pub plugin: String,
    /// For this project only. Without one, it is for each project that the plugin has no own word for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    pub text: String,
    pub level: Level,
    /// It shows as a ring, and not in the header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring: Option<Ring>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Ring {
    /// How much of it is full, in 1/10,000.
    pub share: u16,
    /// Over the ring, in the place of the text. It can have several lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
}

/// The server finds it out itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "who", rename_all = "snake_case")]
pub enum Sender {
    Kea {
        /// The one that it is about.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<PaneId>,
        /// The task that it is about.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<u64>,
    },
    Pane {
        pane: PaneId,
        /// The name that it had then.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<Label>,
    },
    Plugin {
        name: String,
    },
    /// A program in no pane, or on another machine.
    Unknown,
}

/// What the person can do about it. Only they start it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub label: String,
    /// A command of Kea, as the words that one types after `kea`. No shell reads them.
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum NotificationState {
    New,
    /// It was in the list that the person opened.
    Seen,
    /// The person did this action, counted from 1.
    Done {
        action: u64,
    },
    /// The person closed it, or its sender took it back.
    Dismissed,
}

/// A row of `notify list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Notified {
    Notification(Notification),
    /// One of `pick show`, which waits for the person. It is not in the list of the server.
    Question {
        question: QuestionId,
        pane: PaneId,
        title: String,
        since: u64,
    },
}

/// A piece of work in a project. In the state it has no long texts: `task.show` gives them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// Never used again, also not for a message.
    pub id: u64,
    pub project: ProjectId,
    pub title: String,
    #[serde(flatten)]
    pub giver: Giver,
    /// Who is in the pane of this machine that gave it. When the task is done, who was.
    #[serde(default, skip_serializing_if = "Who::is_unknown")]
    pub gave: Who,
    /// The same of the pane that does it.
    #[serde(default, skip_serializing_if = "Who::is_unknown")]
    pub does: Who,
    /// When its state began, in seconds since 1970.
    pub since: u64,
    #[serde(flatten)]
    pub state: TaskState,
    /// The pane in `state` is one of another computer, for a project that is not local. This has it whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub does_there: Option<There>,
    /// Nothing runs any more in the pane that does it, so another one can take it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_agent: bool,
    /// What to do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// How one sees that it is done. A text: Kea never runs it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_when: Option<String>,
    /// How many entries its thread ever had, also those that fell out. It only grows.
    #[serde(default, skip_serializing_if = "no_count")]
    pub entries: u64,
    /// How many questions in its thread have no answer yet.
    #[serde(default, skip_serializing_if = "no_count")]
    pub questions: u64,
    /// The first line of its report, or else of the newest entry in its thread, cut. Only `task.list` gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    /// The end of what the command of its last [`Watch`] printed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// What the server said of an agent that is silent. The state has it not.
    #[serde(default, skip_serializing_if = "Told::is_nothing")]
    pub told: Told,
}

fn no_count(count: &u64) -> bool {
    *count == 0
}

/// Who gave a task. In a message it is the field `from`, or `from_there`, or neither: an older program reads the
/// second as neither.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Giver {
    /// A pane of another machine, as that one said it. It has its `pane`.
    There { from_there: There },
    /// A pane of this machine.
    Pane { from: PaneId },
    /// The person, or a program in no pane.
    Nobody {},
}

impl Default for Giver {
    fn default() -> Giver {
        Giver::Nobody {}
    }
}

impl Giver {
    /// The pane of this machine that gave it.
    pub fn pane(&self) -> Option<PaneId> {
        match self {
            Giver::Pane { from } => Some(*from),
            Giver::There { .. } | Giver::Nobody {} => None,
        }
    }

    /// See [`There::hide_local`].
    pub fn hide_local(&mut self, to: Option<&MachineId>) {
        if let Giver::There { from_there } = self {
            from_there.hide_local(to);
        }
    }
}

/// What the agent in a pane is to the other agents. Who types to it changes nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    /// It leads the work of its project.
    Orchestrator {
        /// It also has an open task of another agent, such as one of another project.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        helps: Option<Helps>,
    },
    /// It has a task of another agent, or had one last.
    Helper(Helps),
    #[default]
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Helps {
    pub task: u64,
    /// The pane that gave it. `None`: one of another machine, which the task names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<PaneId>,
}

impl AgentRole {
    /// The only place that decides it. `tasks`: all of them, the oldest first.
    pub fn of<'a>(
        pane: PaneId,
        projects: impl IntoIterator<Item = &'a Project>,
        tasks: &[Task],
    ) -> AgentRole {
        let (mut leads, mut there) = (false, HashSet::new());
        for project in projects {
            leads |= project.orchestrator == Some(pane);
            there.extend(project.panes().map(|pane| pane.id));
        }
        let helps = |task: &Task| {
            let from = match task.giver {
                // Nobody can hear of it any more.
                Giver::Pane { from } if from == pane || !there.contains(&from) => return None,
                Giver::Pane { from } => Some(from),
                Giver::There { .. } => None,
                Giver::Nobody {} => return None,
            };
            let helps = Helps {
                task: task.id,
                from,
            };
            (task.by() == Some(pane)).then_some((!task.is_done(), helps))
        };
        // An open one counts more than a newer one that is done, as in the sidebar.
        let newest = (tasks.iter().filter_map(helps)).max_by_key(|(open, _)| *open);
        match (leads, newest) {
            (true, newest) => AgentRole::Orchestrator {
                helps: newest.filter(|(open, _)| *open).map(|(_, helps)| helps),
            },
            (false, Some((_, helps))) => AgentRole::Helper(helps),
            (false, None) => AgentRole::None,
        }
    }

    fn is_none(&self) -> bool {
        *self == AgentRole::None
    }
}

/// It only goes forward, and each new [`TaskState`] begins with `Nothing`. So nobody hears a thing twice, also not
/// after a new start of the server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Told {
    #[default]
    Nothing,
    /// The agent itself was asked, at this second since 1970.
    Agent { at: u64 },
    /// The pane that gave the task heard that the agent rests, or waits for the person.
    Rests,
    /// It heard that the agent ended.
    Ended,
}

impl Told {
    pub fn is_nothing(&self) -> bool {
        *self == Told::Nothing
    }
}

impl Task {
    /// See [`There::hide_local`].
    pub fn hide_local(&mut self, to: Option<&MachineId>) {
        self.giver.hide_local(to);
        (self.gave, self.does) = (self.gave.public(), self.does.public());
        if let Some(there) = &mut self.does_there {
            there.hide_local(to);
        }
    }

    /// The pane of this machine that does it, or did when its program ended.
    pub fn pane(&self) -> Option<PaneId> {
        match self.state {
            _ if self.does_there.is_some() => None,
            TaskState::Working { pane } | TaskState::Waits { pane, .. } => Some(pane),
            TaskState::Next | TaskState::Done { .. } => None,
        }
    }

    /// The pane of this machine that does it, or that did it.
    pub fn by(&self) -> Option<PaneId> {
        match self.state {
            _ if self.does_there.is_some() => None,
            TaskState::Done { pane, .. } => pane,
            _ => self.pane(),
        }
    }

    pub fn is_done(&self) -> bool {
        matches!(self.state, TaskState::Done { .. })
    }

    /// The question that blocks it.
    pub fn blocked_by(&self) -> Option<u64> {
        match &self.state {
            TaskState::Waits {
                on: WaitsFor::Person(what) | WaitsFor::Outside(what),
                ..
            } => what.question,
            _ => None,
        }
    }

    pub fn watch(&self) -> Option<&Watch> {
        match &self.state {
            TaskState::Waits { on, .. } => match on {
                WaitsFor::Person(what) | WaitsFor::Outside(what) => what.watch.as_ref(),
                WaitsFor::Task { .. } => None,
            },
            _ => None,
        }
    }

    pub fn watch_mut(&mut self) -> Option<&mut Watch> {
        match &mut self.state {
            TaskState::Waits { on, .. } => match on {
                WaitsFor::Person(what) | WaitsFor::Outside(what) => what.watch.as_mut(),
                WaitsFor::Task { .. } => None,
            },
            _ => None,
        }
    }
}

/// ```text
/// Next <-> Working <-> Waits ---> Next
///             |----------|------> Done
/// ```
///
/// One that is not `Done` can also be cancelled. Then it is gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TaskState {
    /// Nobody does it yet.
    Next,
    Working {
        pane: PaneId,
    },
    Waits {
        pane: PaneId,
        on: WaitsFor,
    },
    Done {
        /// The one that did it. `None`: it was done before Kea kept this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane: Option<PaneId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        report: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "for", rename_all = "snake_case")]
pub enum WaitsFor {
    Task {
        task: u64,
    },
    /// The person must do something.
    Person(Wanted),
    /// Something that neither the person nor a task here does.
    Outside(Wanted),
}

/// What must happen before a task can go on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wanted {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// The question in the thread of the task that must have an answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<u64>,
    /// How the server sees that it happened. `None`: somebody says it. The state has it not: `task.list` gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<Watch>,
}

/// What ends the waiting of a task by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "until", rename_all = "snake_case")]
pub enum Watch {
    Time {
        /// In seconds since 1970.
        at: u64,
    },
    /// It ends with 0.
    Command {
        run: String,
        folder: Text,
        /// After so many seconds, the agent hears once that it still waits.
        limit: u64,
        /// It heard that.
        told: bool,
        /// When it runs next, in seconds since 1970. `None`: now. Never saved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<u64>,
    },
}

/// A program asks the person something, and waits. What it asks is not here: everybody hears of each change of the
/// state, and only who shows the question needs its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: QuestionId,
    /// The one that asks.
    pub pane: PaneId,
    /// The person typed the command that asks, so a window can show it at once when this pane has the keys there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typed: bool,
}

/// One worker process: 8 hexadecimal digits, chosen at random, and never used for a second one. Its
/// folder and its service have this name too.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct WorkerId(String);

impl WorkerId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for WorkerId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<WorkerId, Self::Error> {
        let fits = id.len() == 8 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        fits.then_some(WorkerId(id))
            .ok_or("a worker is 8 hexadecimal digits in lower case")
    }
}

impl From<WorkerId> for String {
    fn from(id: WorkerId) -> String {
        id.0
    }
}

/// Takes apart what a program has in `KEA_PANE`: the part before the last `@`, and the worker of its
/// project. A command line writes the name of a pane in the same form, to say whose project is meant first.
pub fn with_worker(text: &str) -> Option<(&str, WorkerId)> {
    let (pane, worker) = text.rsplit_once('@')?;
    Some((pane, WorkerId::try_from(worker.to_owned()).ok()?))
}

/// The name that somebody gave a pane. Nobody can take it for a number, or for what is in `KEA_PANE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Label(String);

impl Label {
    pub const RULE: &str = "is not a name for a pane: one is not only digits, and has 1 to 40 characters, \
                            no '-' at its start, no space at its ends, and no control characters";
    pub const LONGEST: usize = 40;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Label {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Label, Self::Error> {
        let fits = (1..=Label::LONGEST).contains(&name.chars().count())
            && name.trim() == name
            // A command line would take it for an option.
            && !name.starts_with('-')
            && !name.chars().any(char::is_control)
            && !name.bytes().all(|b| b.is_ascii_digit())
            && with_worker(&name).is_none();
        fits.then_some(Label(name)).ok_or(Label::RULE)
    }
}

impl From<Label> for String {
    fn from(name: Label) -> String {
        name.0
    }
}

/// The whole state at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub machine: MachineId,
    #[serde(flatten)]
    pub position: Position,
    pub projects: Vec<Project>,
    /// The projects of the sidebar in the order that the person gave them, also those of other machines. One that is not
    /// in it comes after them. It can name some that are gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<ProjectKey>,
    /// Those that the person fixed to the top of the sidebar, in their order there. A key is in one of `top`, `order`,
    /// and `bottom` at most.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top: Vec<ProjectKey>,
    /// The same at the bottom.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bottom: Vec<ProjectKey>,
    /// Those that the person folded at the top and in the list. At the bottom, a window says itself which one is open.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded: Vec<ProjectKey>,
    /// Every worker that the server knows of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<Worker>,
    /// Of each pane whose program says what it does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub statuses: Vec<PaneStatus>,
    /// The editor that agents see. `None`: the person used none yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<Seen>,
    /// The questions that wait for the person, always all of them, in their order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    /// The oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notifications: Vec<Notification>,
    /// The oldest first, without their long texts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<Task>,
    /// By the names of the plugins. Each has one word at most for the machine, and one for each project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footer: Vec<FooterWord>,
    /// Those of the plugins that run, by their names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<PluginView>,
    /// The other computers of the person's account, by the time when they joined it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub computers: Vec<Computer>,
}

/// Another computer in the Cloudflare account of the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    pub machine: MachineId,
    /// The name that it says it has.
    pub host: String,
    /// When it was last connected with this one, in seconds since 1970. While it is, this can be the beginning. `None`:
    /// never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<u64>,
}

/// A moment in the life of a server. Two are only comparable within one `run`: a crash can lose
/// the last revisions, and their numbers then come again for something else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    /// Random for each start of the server. Only compare it.
    pub run: String,
    /// Each change raises it.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub folders: Vec<Text>,
    pub tabs: Vec<Tab>,
    /// Panes that no tab shows. What runs in them goes on.
    pub hidden: Vec<HiddenPane>,
    /// An older Kea does not know them, and drops them when it saves.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "known"
    )]
    pub comments: Vec<Comment>,
    /// The process that holds its programs. `None`: it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<WorkerId>,
    /// Its small folder, with the README for its goal, decisions, and notes. It is none of its folders.
    /// `None`: a project from before, or one that was made of a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_folder: Option<Text>,
    /// The pane whose agent leads the work here. It goes with the pane, and not with the program in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator: Option<PaneId>,
    /// Whether the person follows the orchestrator from another device. `None`: nobody said it, so Kea leaves it alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_control: Option<RemoteControl>,
    #[serde(default, skip_serializing_if = "Stage::is_active")]
    pub stage: Stage,
    #[serde(flatten)]
    pub place: Place,
}

/// Whether somebody works on a project, or put it away. In a message, an active one has no `stage`, as each project from
/// before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    #[default]
    Active,
    /// It is put away: nothing starts in it any more, and its panes end.
    Archiving,
    /// Nothing runs in it, and no list shows it. All else that it has stays.
    Archived,
    /// All of it goes for good: nothing starts in it any more, and its panes end.
    Removing,
    /// Nothing runs in it, and what Kea keeps for it goes. It leaves the state with the last part.
    Removed,
}

impl Stage {
    pub fn is_active(&self) -> bool {
        *self == Stage::Active
    }

    /// The person has it no more, or did not want to see it for now. No list for them has it.
    pub fn is_away(&self) -> bool {
        matches!(self, Stage::Archived | Stage::Removed)
    }

    /// Nothing brings it back.
    pub fn goes(&self) -> bool {
        matches!(self, Stage::Removing | Stage::Removed)
    }
}

/// What the agents that have it call so: the person goes on with a conversation from their phone or a browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteControl {
    On,
    Off,
}

impl RemoteControl {
    pub const ALL: [RemoteControl; 2] = [RemoteControl::On, RemoteControl::Off];

    pub fn word(self) -> &'static str {
        match self {
            RemoteControl::On => "on",
            RemoteControl::Off => "off",
        }
    }
}

/// Which project it is on all machines of the person: its ID in their Cloudflare account, or for a local one
/// `<machine>:<number>`. Only compare it: the account can have any text as an ID.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectKey(String);

impl ProjectKey {
    pub fn local(machine: &MachineId, id: ProjectId) -> ProjectKey {
        ProjectKey(format!("{}:{}", String::from(machine.clone()), id.0))
    }

    /// Where the sidebar has it, by [`State::top`], [`State::order`], and [`State::bottom`]. Those that are in none of
    /// them are the last ones of the list, and stay as they are among each other.
    pub fn place(&self, [top, order, bottom]: [&[ProjectKey]; 3]) -> (Section, usize) {
        let at = |keys: &[ProjectKey]| keys.iter().position(|key| key == self);
        match (at(top), at(bottom)) {
            (Some(at), _) => (Section::Top, at),
            (None, Some(at)) => (Section::Bottom, at),
            (None, None) => (Section::List, at(order).unwrap_or(usize::MAX)),
        }
    }
}

/// The sections of the sidebar, from the top on. Each project stands in one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    /// Fixed above all others.
    Top,
    /// All that the person did not fix.
    List,
    /// Fixed above the foot.
    Bottom,
}

impl From<String> for ProjectKey {
    fn from(key: String) -> ProjectKey {
        ProjectKey(key)
    }
}

impl From<ProjectKey> for String {
    fn from(key: ProjectKey) -> String {
        key.0
    }
}

impl Project {
    /// `machine`: the one that has it.
    pub fn key(&self, machine: &MachineId) -> ProjectKey {
        match &self.place {
            Place::Cloud { id } => ProjectKey(id.clone()),
            Place::Local => ProjectKey::local(machine, self.id),
        }
    }

    /// Those in the tabs, and then the hidden ones.
    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        fn all<'a>(layout: &'a Layout, to: &mut Vec<&'a Pane>) {
            match layout {
                Layout::Pane(pane) => to.push(pane),
                Layout::Split { parts, .. } => parts.iter().for_each(|part| all(&part.layout, to)),
            }
        }
        let mut shown = Vec::new();
        self.tabs
            .iter()
            .for_each(|tab| all(&tab.layout, &mut shown));
        (shown.into_iter()).chain(self.hidden.iter().map(|hidden| &hidden.pane))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenPane {
    #[serde(flatten)]
    pub pane: Pane,
    /// Where it was, for the way back. Only a hint: all that it names can be gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<Was>,
}

/// The place that a pane left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Was {
    pub tab: TabId,
    /// The first and the last pane of the part that was beside it, and that got its space. The
    /// same one twice when that part was a single pane.
    pub beside: [PaneId; 2],
    /// On which side of them it was.
    pub direction: Direction,
    /// How much of the space of both was its own, in 1/10,000.
    pub share: u16,
    /// A pane that hid before this one came back into the tab since. The space of that one can be
    /// in `share`, so this one gets an equal part.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Right,
    Left,
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    pub name: Option<String>,
    pub layout: Layout,
    /// The pane that gets the keys, in every window that shows the tab. `None`: from an older Kea. Then
    /// it is the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<PaneId>,
}

/// How the panes of a tab share its space.
#[expect(
    clippy::large_enum_variant,
    reason = "there are few, and nearly all are panes"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Pane(Pane),
    /// At least two parts, and none is a split along the same axis.
    Split {
        axis: Axis,
        parts: Vec<Part>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// From left to right.
    Row,
    /// From top to bottom.
    Column,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// In 1/10,000 of the split. All of them together are the whole.
    pub share: u16,
    pub layout: Layout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pane {
    pub id: PaneId,
    /// No other pane of the project has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<Label>,
    pub folder: Text,
    pub content: Content,
}

/// What is in a pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    /// It has no app.
    Empty,
    Terminal(Terminal),
    Editor(Editor),
    /// What a plugin shows.
    View(View),
    /// From a newer server, as it came. A client shows the pane in its place, without what is in
    /// it. A server never has one.
    #[serde(untagged)]
    Unknown(Value),
}

/// A pane with the view of a plugin. The pane stays when the plugin goes, and says so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    /// The name of the plugin.
    pub plugin: String,
}

/// A view that a plugin has now. When a number is another one, there is something new to show, which `plugin.view`
/// gives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginView {
    pub plugin: String,
    /// The load of the plugin that it is from. No other load has this number, also not of another server.
    pub load: u64,
    /// The plugin kept something so many times.
    pub kept: u64,
    /// Some of it is in memory only. A window asks for that part only on its own computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub memory: bool,
    /// Where the plugin is off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off: Vec<ProjectId>,
    /// It is also a page of the window, beside the Board. That belongs to no project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<PluginPage>,
    /// While a window shows it, it asks for `plugin.fresh` each time that so many seconds went by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<u64>,
    /// The names between which a person switches on the page, the active one first. With some, a window on another
    /// computer can show the page too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<String>,
}

/// How the page of a plugin stands in the foot of the sidebar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPage {
    pub title: String,
    /// One of [`PAGE_ICONS`], or one of a newer server.
    pub icon: String,
}

/// The icons of Kea that the page of a plugin can have. The last one is for a plugin that names none.
pub const PAGE_ICONS: [&str; 10] = [
    "pull-request",
    "branch",
    "list",
    "chart",
    "clock",
    "inbox",
    "star",
    "globe",
    "box",
    "plugin",
];

/// A pane with a program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terminal {
    /// The ID that the worker knows it by.
    pub program: ProgramId,
    /// Without its arguments: they can hold secrets, and each change would send them again.
    pub command: Text,
    /// Whether it is a shell that somebody types into, and no script. Only such a one can be idle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interactive: bool,
    pub state: Life,
    #[serde(default, skip_serializing_if = "ScreenState::is_on")]
    pub screen: ScreenState,
    #[serde(default, skip_serializing_if = "After::is_nothing")]
    pub after: After,
}

/// What comes into a pane when its program ends by itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum After {
    /// The pane shows what the program left, and how it ended.
    #[default]
    Nothing,
    /// The shell of the user, once. Not while the pane is hidden: then it becomes `Nothing`.
    Shell,
}

impl After {
    pub fn is_nothing(&self) -> bool {
        *self == After::Nothing
    }
}

/// A pane with a window of a Neovim. All that have the same `program` share one Neovim, and what is
/// said about it here is the same in each of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Editor {
    /// The ID that the worker knows the Neovim by.
    pub program: ProgramId,
    /// The Neovim that was found for it, as a path.
    pub command: Text,
    /// The folder of the project that this Neovim is for, or a worktree of a repository there. `None`: it is the one
    /// for files outside of all folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<Text>,
    /// Of the Neovim. [`Life::Ending`]: it ended by itself, or the pane was ended after that.
    pub state: Life,
    /// What the window shows. It changes when somebody opens another file there.
    pub file: Text,
    /// The file has text that is not saved. Not there: it has none, or an older server does not say it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsaved: bool,
    /// The file is a page of the help.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub help: bool,
    /// The file is one of a review: its name and which one it is, for the header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    /// The pane is for a review, also while it shows another file. One that a later Kea made in its own way is none here.
    #[serde(default, deserialize_with = "known_reviews")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviews: Option<Reviews>,
    pub window: Window,
}

fn known_reviews<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Reviews>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Said {
        Known(Reviews),
        Later(IgnoredAny),
    }
    Ok(match Option::<Said>::deserialize(from)? {
        Some(Said::Known(reviews)) => Some(reviews),
        Some(Said::Later(_)) | None => None,
    })
}

/// What a review goes through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviews {
    /// The folder of the repository, or of a worktree of it.
    pub root: Text,
    pub with: ComparedWith,
}

/// What the files of a review are compared with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparedWith {
    /// The commit where the branch left the main one.
    Main,
    /// This commit or branch.
    Since(String),
    /// Only what this commit changed, by its ID: its files as they were then, and the ones before it.
    Commit(String),
}

// ---- What agents see of an editor ----

/// The editor pane with a file that somebody opened or went to last, also while a terminal has the keys now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub pane: PaneId,
    pub file: Text,
    /// The folder of the project that the editor is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Text>,
    /// As it was when it last rested. An older server does not say it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Spot>,
    /// As it was when it last rested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub kind: Selected,
    /// Of a block, `start` and `end` are two corners.
    pub start: Spot,
    /// The last character that is selected.
    pub end: Spot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selected {
    Chars,
    Lines,
    Block,
}

/// A place in a text. All count from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    pub line: u64,
    /// In characters (Unicode code points).
    pub column: u64,
    /// The column in bytes of UTF-8.
    pub byte: u64,
}

/// A question of an editor that is open. It is for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    /// Another question has another one.
    pub number: u64,
    pub text: String,
    /// What one can choose. Empty: one writes the answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
}

/// What a person sees in an editor pane now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorView {
    pub pane: PaneId,
    #[serde(flatten)]
    pub holds: Holds,
    /// The folder of the project that the editor is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Text>,
    /// It has text that is not saved.
    pub unsaved: bool,
    /// `normal`, `insert`, `visual`, and so on.
    pub mode: String,
    /// What is typed so far after `:`, `/`, or `?`, with that sign, or a question and its answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_line: Option<String>,
    /// What the editor asks the person now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<Asked>,
    pub cursor: Spot,
    /// How many lines the text has.
    pub lines: u64,
    /// The first and the last line that the person sees.
    pub in_view: InView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<SelectedText>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InView {
    pub first: u64,
    pub last: u64,
}

/// What an editor pane has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Holds {
    File {
        file: Text,
    },
    /// A new text without a name.
    Unnamed,
    /// `name`: what Neovim calls it.
    Help {
        name: Text,
    },
    /// A terminal of Neovim's own.
    Terminal {
        name: Text,
    },
    /// What a plugin or Neovim made, such as a list of files.
    Other {
        name: Text,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedText {
    #[serde(flatten)]
    pub range: Selection,
    pub text: String,
    /// The text was too long, and ends before the selection does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

// ---- What the language servers of an editor know ----

/// What a list of diagnostics is worth for the text of now, the best first. An empty list says nothing without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "word", rename_all = "snake_case")]
pub enum Truth {
    /// The server was asked, and answered for exactly this text.
    Fresh,
    /// A server that only sends by itself sent after this text came, and rests now. Likely, and not sure.
    Settled,
    NotKnown {
        why: Doubt,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Doubt {
    /// No editor has the file open, so nobody asked a server.
    NotOpen,
    NoServer,
    /// The server never sent any, so it most likely has none for anybody.
    NeverSent,
    /// The server did not begin its work yet.
    Starting,
    /// The server was still at work when the time ran out.
    Working,
    /// The server said nothing about this text in the time.
    Silent,
    /// The server refused to answer.
    Failed,
    /// The server ended.
    Ended,
    /// An editor did not answer.
    Busy,
    /// A reason from a newer version. Never sent.
    #[serde(other)]
    Unknown,
}

/// The answer to `editor.diagnostics`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnosis {
    /// The worst one of the files that are open and have a language server.
    #[serde(flatten)]
    pub truth: Truth,
    /// The most severe first.
    pub list: Vec<Diagnostic>,
    /// How many there are, also those that are not in the list.
    pub total: u64,
    /// The list ends before all of them are there.
    pub cut: bool,
    pub files: Vec<CheckedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub file: Text,
    #[serde(flatten)]
    pub start: Spot,
    /// The place after the last character.
    pub end: Spot,
    pub severity: Severity,
    pub text: String,
    /// Who found it, such as `rustc`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedFile {
    pub file: Text,
    #[serde(flatten)]
    pub truth: Truth,
    /// The editor has text that is not saved. The list is for that text.
    pub unsaved: bool,
    pub disk: Disk,
    pub servers: Vec<CheckedBy>,
}

/// The file on the disk, beside the text in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disk {
    /// Nobody else changed it.
    Same,
    /// Somebody changed it, and the editor has text that is not saved, so it did not read it again.
    Newer,
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedBy {
    pub name: String,
    #[serde(flatten)]
    pub truth: Truth,
}

/// The answer to `editor.definition`, `editor.references`, and `editor.symbols`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Places {
    pub list: Vec<FoundPlace>,
    pub total: u64,
    /// The list ends before all of them are there.
    pub cut: bool,
    pub servers: Vec<AskedServer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundPlace {
    pub file: Text,
    #[serde(flatten)]
    pub start: Spot,
    /// The place after the last character.
    pub end: Spot,
    /// The line, without the space around it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<Symbol>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    pub name: String,
    /// Such as `Function`, by the names of the language server protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The symbol around it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedServer {
    pub name: String,
    pub reply: Reply,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Answered,
    /// It has no such ability.
    Cannot,
    Starting,
    /// It answered, and still reads the project, so it can know more later.
    Working,
    /// It did not answer in the time.
    Silent,
    Failed,
    Ended,
}

/// `Opening` becomes `Open`, and never the other way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Window {
    /// Neovim did not say yet that it shows the file.
    Opening {
        /// Where the cursor goes, from 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u64>,
        /// In characters, from 1. Not there: the first one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        column: Option<u64>,
    },
    Open,
}

/// What the server does with the screen of a terminal, after a server died while it worked on it.
/// `died` is when that began, on the clock of [`Time`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenState {
    #[default]
    On,
    /// The next server reads everything again.
    Once { died: Time },
    /// The next server takes the saved picture, and skips the output until then.
    Twice { died: Time },
    /// That is done.
    Recovered { died: Time },
    /// There is no screen, and nobody answers the program. It goes on.
    Off,
    /// Somebody wanted an empty one. What the worker kept from before is still there.
    Reset,
}

impl ScreenState {
    fn is_on(&self) -> bool {
        *self == ScreenState::On
    }
}

/// What the server last knew of a program. If its worker can confirm it now is in [`WorkerState`].
///
/// ```text
/// Starting -> Running -> Ended -> Ending -> (the pane goes)
///     |          |---------------->|
///     |----------|-> Lost -> (the pane goes)
/// ```
///
/// One way leads back, from `Ending` to `Running`: the pane of an idle shell was closed, and the
/// shell got something to do before it was hung up.
///
/// A Neovim can start again for the same panes, with the same ID:
///
/// ```text
/// Running -> Restarting -> StartingAgain -> Running
///    |<----------|               |-> Lost
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Life {
    /// The worker did not say yet that it runs. When it refuses, the pane goes.
    Starting,
    Running {
        pid: u32,
    },
    Ended(Exit),
    /// Somebody ended the pane. It goes when nothing of the program is left.
    Ending,
    /// Its worker is gone, or does not have it. Nobody saw how it ended.
    Lost,
    /// This Neovim is to end, and then another one starts. When it stays after all, it is `Running` again.
    Restarting {
        pid: u32,
    },
    /// It has ended, and the server starts the other one. So does a server that finds this in its file.
    StartingAgain,
}

/// What the program of a pane says that it does. It is not in the [`Pane`], because it changes often
/// and is never saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneStatus {
    pub pane: PaneId,
    #[serde(flatten)]
    pub reported: Reported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reported {
    #[serde(flatten)]
    pub status: Status,
    /// Which program says it, such as `claude-code`. `None`: it did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// What a blocked program asks the person, in its own words: one short line, only to show. It is no whole
    /// command, so nobody can decide by it. `None`: it did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<String>,
    /// The model that the agent uses now, as a person knows it, such as `Opus 5.6`. Its link says it with
    /// `agent.model`: a program chose this text, so it is only to show. `None`: nobody said it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How full the conversation of the agent is. Its link says it with `agent.context`. `None`: nobody knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// In seconds since 1970, because the reader can be on another machine. `None`: since before the
    /// server started, and nobody knows more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
}

/// How much of what its model can read at once a conversation fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    pub tokens: u64,
    /// How many tokens fit.
    pub window: u64,
    /// 0 to 100.
    pub percent: u8,
}

/// The states of the Program Status Protocol (OSC 7501). A program goes from any to any other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Idle,
    Working,
    /// It waits for the person.
    Blocked {
        /// `None`: it did not say for what.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<Need>,
    },
    Done,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Need {
    Permission,
    Question,
    /// A sign-in.
    Auth,
}

/// A pane whose program says what it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub project: ProjectId,
    /// The name of the project.
    pub name: String,
    /// The name of the pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_name: Option<Label>,
    /// `None`: the pane is hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
    #[serde(default, skip_serializing_if = "AgentRole::is_none")]
    pub role: AgentRole,
    #[serde(flatten)]
    pub status: PaneStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worker {
    pub id: WorkerId,
    /// The project that has it.
    pub project: Option<ProjectId>,
    pub state: WorkerState,
    /// Its programs that no pane has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<Listed>,
    /// How many more of them there are, that had no place in a message.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub left_out: usize,
}

impl Worker {
    /// Whether it has programs that no pane has.
    pub fn has_others(&self) -> bool {
        !self.others.is_empty() || self.left_out > 0
    }
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// What the server knows of a worker. One that is gone is in no list.
///
/// `Connecting` becomes any other one. `Running` and `Orphan` become `Silent`, and `Silent` becomes
/// what the worker then says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerState {
    /// It starts, or the server looks for it.
    Connecting,
    Running {
        pid: u32,
    },
    /// It runs, and no project has it.
    Orphan {
        pid: u32,
    },
    /// It lives, and does not answer.
    Silent,
    /// It lives, and does not talk to this server: it belongs to another one.
    Foreign,
    /// The worker must be updated.
    TooOld {
        pid: u32,
    },
    /// The server must be updated.
    TooNew {
        pid: u32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_place_for_a_local_project_names_nobody_to_other_computers() {
        let (own, other) = ("a".repeat(32), "b".repeat(32));
        let hidden = |cloud: &str| {
            let text = format!(
                r#"{{"machine":"{own}","host":"pc","pane":2,"name":"prices","app":"claude",
                    "guest_of":{{"machine":"{other}","host":"mac","project":{{"id":1,"name":"shop"{cloud}}}}}}}"#
            );
            // It is saved again before another computer asks.
            let there: There = serde_json::from_str(&text).unwrap();
            let saved = serde_json::to_string(&there).unwrap();
            let mut there: There = serde_json::from_str(&saved).unwrap();
            there.hide_local(None);
            there.who().is_unknown() && there.project.is_none()
        };
        assert!(hidden(""));
        assert!(!hidden(r#","cloud":"c""#));
    }

    /// The giver is one type here, and up to two fields that may be missing in a saved file and in a message.
    #[test]
    fn a_task_from_before_still_has_its_giver() {
        let read = |from: &str| {
            let text = format!(
                r#"{{"id":1,"project":1,"title":"t","since":0,"state":"working","pane":2{from}}}"#
            );
            let task: Task = serde_json::from_str(&text).unwrap();
            assert_eq!(
                serde_json::to_string(&task).unwrap().len(),
                text.len(),
                "{text}"
            );
            task.giver
        };
        assert_eq!(read(r#","from":5"#), Giver::Pane { from: PaneId(5) });
        assert_eq!(read(""), Giver::Nobody {});
        let there = read(
            r#","from_there":{"machine":"0123456789abcdef0123456789abcdef","host":"mac","pane":3}"#,
        );
        assert!(matches!(there, Giver::There { from_there } if from_there.pane == Some(PaneId(3))));
    }
}
