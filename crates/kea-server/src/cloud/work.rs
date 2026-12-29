//! The tasks of the projects that are not local, and the messages to agents on other computers.
//!
//! The account has one row for each task. It takes a change only when that was made on the newest row, so of two
//! computers that take the same task, one gets it. Here, a task that differs from what both sides last had is a change
//! of this computer: it is sent, now or when the account can be reached again. What the account has always wins.
//! An entry in the thread of a task is only added, so none can be made on an old state: each has an ID, which counts once.
//! A message stays here until the account has it, and there until the other computer has it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::hello::MachineId;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Entry, EntryKind, Giver, Message, MessageState, PaneId, Task, TaskState, There, Told, WaitsFor,
    Wanted, Who,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{Computer, Link};
use crate::core::Core;
use crate::messages::{self, Saved, change};
use crate::model::{Model, Refusal, refuse};
use crate::tasks::Silence;
use crate::threads::Kept;
use crate::{file, sys, tasks, threads};

/// So long a command waits to hear whether its change of a task counts. After it, the change is sent later.
const PATIENCE: Duration = Duration::from_secs(5);

/// Of a message: the text of an agent, and what Kea says about a report in it.
const LONGEST: usize = messages::LONGEST + 1024;

/// No Kea counts so far.
const HIGHEST: u64 = 1 << 53;

/// A number from outside takes the count here so far ahead at most, so that nobody can use the numbers up.
const FARTHEST: u64 = 1_000_000;

/// It is saved beside the tasks and the messages, in one step with them.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Shared {
    /// The place of this computer in the list of the account. It never changes there.
    #[serde(default)]
    place: Option<u64>,
    /// Which account the rest is about. One that was made again, or another one, knows none of it.
    account: String,
    /// The number of the newest row that this computer has.
    seq: u64,
    /// The same of the messages.
    mail_seq: u64,
    /// The same of the entries of threads.
    #[serde(default)]
    entry_seq: u64,
    /// Those of them that this Kea cannot read, such as of a newer one. They are asked for again.
    #[serde(default)]
    skipped: BTreeSet<u64>,
    /// The numbers that questions have here before their entries come, by the ID of the entry.
    #[serde(default)]
    awaited: BTreeMap<String, u64>,
    /// Tasks that a question blocked or blocks, with its number. Whoever hears of that by the entry needs no line, and
    /// at the start of a connection the entries come after the tasks.
    #[serde(default)]
    pub unsure: BTreeMap<u64, u64>,
    /// By the number of the task here.
    tasks: BTreeMap<u64, Row>,
    /// What the account does not have yet.
    mail: Vec<Mail>,
    /// Those that are connected to the account, or were.
    computers: BTreeSet<MachineId>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Row {
    /// The same on each computer, unlike the number of the task.
    id: String,
    /// In the account.
    project: String,
    seq: u64,
    /// The task as both sides had it last. `None`: the account never had it.
    agreed: Option<Body>,
    /// What is on its way there. The inner `None`: somebody cancelled the task.
    sent: Option<Option<Body>>,
    /// The newest row that another computer wrote.
    #[serde(default)]
    theirs: u64,
}

/// The question that blocks a task. Its entry can come later than this, or never, when the Worker is old.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Asked {
    /// Of its entry, the same on each computer.
    id: String,
    /// The one that it has where this was written.
    number: u64,
}

/// A task as the account has it: with each pane as one of its computer, and no number of another task.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Body {
    /// The number that it got first. The others have it too, unless it was taken there.
    number: u64,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    about: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    done_when: Option<String>,
    since: u64,
    from: Option<There>,
    /// Who does it, or did it.
    by: Option<There>,
    state: State,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
enum State {
    Next,
    Working,
    WaitsForTask {
        id: String,
    },
    WaitsForPerson {
        title: String,
        about: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        question: Option<Asked>,
    },
    WaitsOutside {
        title: String,
        about: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        question: Option<Asked>,
    },
    Done {
        report: Option<String>,
    },
}

/// An entry in the thread of a task, as the account has it.
#[derive(Clone, Serialize, Deserialize)]
struct EntryBody {
    number: u64,
    /// `None`: the person.
    from: Option<There>,
    since: u64,
    #[serde(flatten)]
    kind: EntryIs,
    text: String,
    /// It wakes nobody.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    quiet: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
enum EntryIs {
    Note,
    Question,
    Answer {
        /// The ID of the question.
        to: String,
    },
}

/// For an agent on another computer.
#[derive(Clone, Serialize, Deserialize)]
pub struct Mail {
    id: String,
    to: MachineId,
    what: What,
    since: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
enum What {
    Text {
        from: Box<There>,
        pane: PaneId,
        text: String,
        answers: Option<u64>,
    },
    /// About the agent that does the task with this ID in the account. It is for the pane that gave it.
    Silent { task: String, silence: Silence },
}

fn there(core_machine: &MachineId, pane: Option<PaneId>, who: &Who) -> There {
    let who = who.public();
    There {
        machine: core_machine.clone(),
        host: sys::host_name(),
        pane,
        name: who.name,
        app: who.app,
        project: None,
        guest_of: None,
    }
}

impl Shared {
    /// Each number that this computer gives ends in it, so that no other one gives the same, also without a network.
    /// Only ten computers can have one.
    pub fn digit(&self) -> Option<u64> {
        self.place.filter(|place| *place < 10)
    }

    /// The giver hears of this task from its own server, because its computer has the task too.
    pub fn is_heard_by(&self, task: u64, giver: &There) -> bool {
        self.tasks.contains_key(&task) && self.computers.contains(&giver.machine)
    }

    /// A task that is done and that nobody keeps any more.
    pub fn forget(&mut self, task: u64) {
        self.tasks.remove(&task);
    }

    pub fn awaits(&self, number: u64) -> bool {
        self.awaited.values().any(|one| *one == number)
    }

    fn asked(&self, saved: &Saved, task: u64, number: u64, own: &MachineId) -> Option<Asked> {
        let row = self.tasks.get(&task)?;
        let thread = saved.threads.get(&task);
        let mut kept = thread.iter().flat_map(|thread| thread.kept());
        let id = match kept.find(|one| one.entry.number == number) {
            Some(one) => id_of(row, own, one),
            None => {
                let mut awaited = self.awaited.iter();
                awaited.find(|(_, one)| **one == number)?.0.clone()
            }
        };
        Some(Asked { id, number })
    }

    fn number_of(&self, id: &str) -> Option<u64> {
        let mut all = self.tasks.iter();
        all.find(|(_, row)| row.id == id).map(|(number, _)| *number)
    }

    fn body(&self, task: &Task, saved: &Saved, own: &MachineId) -> Body {
        let known = self.tasks.get(&task.id).and_then(|row| row.agreed.as_ref());
        let outside = |what: &Wanted| {
            let asked = |number| self.asked(saved, task.id, number, own);
            let question = what.question.and_then(asked);
            let title = tasks::title_without_command(what);
            (title, what.about.clone(), question)
        };
        let state = match &task.state {
            TaskState::Next => State::Next,
            TaskState::Working { .. } => State::Working,
            TaskState::Waits { on, .. } => match on {
                WaitsFor::Person(what) => {
                    let (title, about, question) = outside(what);
                    State::WaitsForPerson {
                        title,
                        about,
                        question,
                    }
                }
                WaitsFor::Outside(what) => {
                    let (title, about, question) = outside(what);
                    State::WaitsOutside {
                        title,
                        about,
                        question,
                    }
                }
                WaitsFor::Task { task } => match self.tasks.get(task) {
                    Some(row) => State::WaitsForTask { id: row.id.clone() },
                    // One of another project, which the other computers may not have.
                    None => {
                        let found = saved.tasks.iter().find(|one| one.id == *task);
                        let title =
                            found.map_or("another task".to_owned(), |one| one.title.clone());
                        State::WaitsOutside {
                            title,
                            about: None,
                            question: None,
                        }
                    }
                },
            },
            TaskState::Done { report, .. } => State::Done {
                report: report.clone(),
            },
        };
        let on = |pane: Option<PaneId>, who: &Who| {
            let pane = pane?;
            Some(there(own, Some(pane), who))
        };
        // Each computer of the account gets it.
        let without_local = |mut there: There| {
            there.hide_local(None);
            there
        };
        Body {
            number: known.map_or(task.id, |known| known.number),
            title: task.title.clone(),
            about: task.about.clone(),
            done_when: task.done_when.clone(),
            since: task.since,
            from: match &task.giver {
                Giver::There { from_there } => Some(from_there.clone()),
                giver => on(giver.pane(), &task.gave),
            }
            .map(without_local),
            by: (task.does_there.clone())
                .or_else(|| on(task.by(), &task.does))
                .map(without_local),
            state,
        }
    }
}

impl Body {
    /// Kea writes some of it into its own lines.
    fn checked(mut self) -> Option<Body> {
        let is_short = |text: &Option<String>| {
            text.as_ref()
                .is_none_or(|text| text.len() <= messages::LONGEST)
        };
        let what = match &self.state {
            State::Next | State::Working | State::WaitsForTask { .. } => &None,
            State::WaitsForPerson { title, about, .. }
            | State::WaitsOutside { title, about, .. } => {
                tasks::title(title.clone()).ok()?;
                about
            }
            State::Done { report } => report,
        };
        let asked = self.asked().map_or(0, |asked| asked.number);
        if self.number > HIGHEST || asked > HIGHEST {
            return None;
        }
        if !is_short(what) || !is_short(&self.about) || !is_short(&self.done_when) {
            return None;
        }
        self.title = tasks::title(self.title).ok()?;
        for there in [&mut self.from, &mut self.by].into_iter().flatten() {
            *there = messages::checked(there.clone()).ok()?;
        }
        Some(self)
    }

    fn asked(&self) -> Option<&Asked> {
        match &self.state {
            State::WaitsForPerson { question, .. } | State::WaitsOutside { question, .. } => {
                question.as_ref()
            }
            State::Next | State::Working | State::WaitsForTask { .. } | State::Done { .. } => None,
        }
    }

    /// The task here. `question`: the number that the one which blocks it has here.
    fn task(
        &self,
        id: u64,
        project: kea_protocol::state::ProjectId,
        saved: &Saved,
        own: &MachineId,
        question: Option<u64>,
    ) -> Task {
        let is_here = |there: &There| there.machine == *own;
        let who = |there: &Option<There>| {
            let here = there.as_ref().filter(|there| is_here(there));
            here.map(There::who).unwrap_or_default()
        };
        let by = self.by.as_ref();
        let does_there = by.filter(|there| !is_here(there)).cloned();
        // A number for the old form of a state. With `does_there`, nobody takes it for a pane of this computer.
        let pane = by.and_then(|there| there.pane).unwrap_or(PaneId(0));
        let wanted = |title: &String, about: &Option<String>, question: Option<u64>| Wanted {
            title: title.clone(),
            about: about.clone(),
            question,
            watch: None,
        };
        let state = match &self.state {
            State::Next => TaskState::Next,
            State::Working => TaskState::Working { pane },
            State::WaitsForTask { id } => TaskState::Waits {
                pane,
                on: match saved.cloud.number_of(id) {
                    Some(task) => WaitsFor::Task { task },
                    None => WaitsFor::Outside(wanted(&"another task".to_owned(), &None, None)),
                },
            },
            State::WaitsForPerson { title, about, .. } => TaskState::Waits {
                pane,
                on: WaitsFor::Person(wanted(title, about, question)),
            },
            State::WaitsOutside { title, about, .. } => TaskState::Waits {
                pane,
                on: WaitsFor::Outside(wanted(title, about, question)),
            },
            State::Done { report } => TaskState::Done {
                pane: by.and_then(|there| there.pane),
                report: report.clone(),
            },
        };
        Task {
            id,
            project,
            title: self.title.clone(),
            giver: match &self.from {
                Some(from) if is_here(from) => from
                    .pane
                    .map_or(Giver::Nobody {}, |from| Giver::Pane { from }),
                Some(from) => Giver::There {
                    from_there: from.clone(),
                },
                None => Giver::Nobody {},
            },
            gave: who(&self.from),
            does: who(&self.by),
            since: self.since,
            state,
            does_there: does_there.filter(|_| !matches!(self.state, State::Next)),
            no_agent: false,
            about: self.about.clone(),
            done_when: self.done_when.clone(),
            entries: 0,
            questions: 0,
            last: None,
            output: None,
            told: Told::Nothing,
        }
    }
}

/// The ID in the account of each project that is not local.
fn projects(model: &Model) -> BTreeMap<kea_protocol::state::ProjectId, String> {
    let all = model.projects.iter();
    all.filter_map(|p| Some((p.id, p.place.id()?.to_owned())))
        .collect()
}

struct Unsent {
    /// By the number of the task here.
    sends: Vec<(u64, Option<Body>)>,
    /// Those that the account and this computer do not share any more.
    gone: Vec<u64>,
    /// Those that they do not share yet.
    new: Vec<Task>,
}

/// What this computer did and the account has not. `known`: the projects that it was told of. `again`: also what was sent already, over a connection before.
fn unsent(
    saved: &Saved,
    model: &Model,
    own: &MachineId,
    known: &BTreeSet<String>,
    again: bool,
) -> Unsent {
    let projects = projects(model);
    let shared = &saved.cloud;
    let tasks = saved.tasks.iter();
    let tasks: Vec<&Task> = tasks
        .filter(|task| projects.contains_key(&task.project))
        .collect();
    // A giver on another computer heard of a result from before, or is owed it. In the account it would come again.
    let is_over = |task: &Task| tasks::is_done(task) && matches!(task.giver, Giver::There { .. });
    let new = tasks
        .iter()
        .filter(|task| !shared.tasks.contains_key(&task.id) && !is_over(task));
    let new = new.map(|task| (*task).clone()).collect();
    let (mut sends, mut gone) = (Vec::new(), Vec::new());
    for (id, row) in &shared.tasks {
        let body = match tasks.iter().find(|task| task.id == *id) {
            Some(task) if projects[&task.project] == row.project => {
                Some(shared.body(task, saved, own))
            }
            // Its project is gone or local, or went to the account again. With that no task was cancelled.
            _ if !projects.values().any(|own| *own == row.project)
                || saved.tasks.iter().any(|task| task.id == *id) =>
            {
                gone.push(*id);
                continue;
            }
            _ => None,
        };
        // A change is made on the row before, so the next one waits for the answer to this one.
        let can_go = again || row.sent.is_none();
        if body != row.agreed && can_go && known.contains(&row.project) {
            sends.push((*id, body));
        }
    }
    Unsent { sends, gone, new }
}

/// Sends the changes of this computer, and the messages that the account does not have.
pub async fn send(core: &Arc<Core>, known: BTreeSet<String>, again: bool) -> Result<(), String> {
    let own = core.machine.clone();
    let (has_work, mail) = core.look(|model| {
        let saved = core.messages.read(model);
        let Unsent { sends, gone, new } = unsent(&saved, model, &own, &known, again);
        let has_work = !(sends.is_empty() && gone.is_empty() && new.is_empty());
        (has_work, saved.cloud.mail)
    });
    let entries = match core.cloud.has_no_threads() {
        true => Vec::new(),
        false => core.look(|model| unsent_entries(&core.messages.read(model), &own, &known)),
    };
    let mut sent = core.cloud.lock().mailed.clone();
    sent.retain(|id| {
        mail.iter().any(|one| one.id == *id) || entries.iter().any(|(entry, _)| entry == id)
    });
    for (id, entry) in entries {
        if again || !sent.contains(&id) {
            core.cloud.tell(&entry);
            sent.insert(id);
        }
    }
    for one in &mail {
        if again || !sent.contains(&one.id) {
            core.cloud
                .tell(&json!({ "t": "mail", "id": one.id, "to": one.to, "body": one }));
            sent.insert(one.id.clone());
        }
    }
    core.cloud.lock().mailed = sent;
    if !has_work {
        return Ok(());
    }
    // It is on the disk before it goes: after a crash, this computer must know its own words again.
    let sends = change(core, move |saved, model| {
        let projects = projects(model);
        for id in unsent(saved, model, &own, &known, again).gone {
            saved.cloud.tasks.remove(&id);
            // In the account again, it is another task, and nobody hears the old words twice.
            if let Some(thread) = Arc::make_mut(&mut saved.threads).get_mut(&id) {
                for one in thread.kept_mut() {
                    (one.id, one.seq, one.is_quiet) = (None, None, true);
                }
            }
        }
        let new = unsent(saved, model, &own, &known, again).new;
        for task in new {
            let id = file::random().or_else(|e| refuse(Reason::System, e.to_string()))?;
            let row = Row {
                id,
                project: projects[&task.project].clone(),
                seq: 0,
                agreed: None,
                sent: None,
                theirs: 0,
            };
            saved.cloud.tasks.insert(task.id, row);
        }
        let sends = unsent(saved, model, &own, &known, again).sends;
        let mut all = Vec::new();
        for (id, body) in sends {
            let row = saved.cloud.tasks.get_mut(&id).expect("it is one of them");
            row.sent = Some(body.clone());
            all.push(json!({
                "t": "task", "id": row.id, "project": row.project, "base": row.seq, "body": body,
            }));
        }
        Ok(all)
    });
    for one in sends.await.map_err(|refusal| refusal.why)? {
        core.cloud.tell(&one);
    }
    Ok(())
}

/// The first words of this computer on a connection: who it is, and what it has. `account`: which one it is.
pub async fn hello(core: &Arc<Core>, account: String) -> Result<(), String> {
    if core.look(|model| core.messages.read(model)).cloud.account != account {
        let begun = change(core, move |saved, _| {
            let shared = &mut saved.cloud;
            (shared.account, shared.seq, shared.mail_seq) = (account, 0, 0);
            (shared.entry_seq, shared.skipped) = (0, BTreeSet::new());
            for thread in Arc::make_mut(&mut saved.threads).values_mut() {
                thread.kept_mut().iter_mut().for_each(|one| one.seq = None);
            }
            for row in shared.tasks.values_mut() {
                (row.seq, row.agreed, row.sent, row.theirs) = (0, None, None, 0);
            }
            Ok(())
        });
        begun.await.map_err(|refusal| refusal.why)?;
    }
    let shared = core.look(|model| core.messages.read(model)).cloud;
    core.cloud.tell(&json!({
        "t": "hello", "machine": core.machine, "host": sys::host_name(),
        "after": shared.seq, "mail": shared.mail_seq,
        "entries": shared.skipped.first().map_or(shared.entry_seq, |first| first.saturating_sub(1)),
    }));
    Ok(())
}

pub async fn learn_computers(core: &Arc<Core>, all: &[Computer]) -> Result<(), String> {
    let place = all.iter().position(|one| one.machine == core.machine);
    let place = place.map(|place| place as u64);
    let all: BTreeSet<_> = all.iter().map(|one| one.machine.clone()).collect();
    let shared = core.look(|model| core.messages.read(model)).cloud;
    if shared.computers == all && shared.place == place {
        return Ok(());
    }
    let learnt = change(core, move |saved, _| {
        (saved.cloud.computers, saved.cloud.place) = (all, place);
        saved.go_past(0);
        Ok(())
    });
    learnt.await.map_err(|refusal| refusal.why)
}

/// The ID of an entry in the account. It is the same after a crash, so none goes there twice.
fn id_of(row: &Row, own: &MachineId, one: &Kept) -> String {
    let new = || {
        format!(
            "{}:{}:{}",
            row.id,
            String::from(own.clone()),
            one.entry.number
        )
    };
    one.id.clone().unwrap_or_else(new)
}

/// The same as there, or another one when it is taken here or too far ahead.
fn free_number(saved: &mut Saved, there: u64) -> u64 {
    let is_near = there <= saved.next.saturating_add(FARTHEST);
    let number = match is_near && saved.is_free(there) {
        true => there,
        false => saved.number(),
    };
    saved.go_past(number);
    number
}

/// The number that this question has here, or will have when its entry comes.
fn number_here(saved: &mut Saved, task: u64, asked: &Asked, own: &MachineId) -> u64 {
    if let Some(number) = saved.cloud.awaited.get(&asked.id) {
        return *number;
    }
    let row = &saved.cloud.tasks[&task];
    let thread = saved.threads.get(&task);
    let mut kept = thread.iter().flat_map(|thread| thread.kept());
    if let Some(one) = kept.find(|one| id_of(row, own, one) == asked.id) {
        return one.entry.number;
    }
    let number = free_number(saved, asked.number);
    saved.cloud.awaited.insert(asked.id.clone(), number);
    number
}

/// Once the entries that belong to the tasks are here: tells of the questions whose own words did not come.
pub async fn tell_unsure(core: &Arc<Core>) -> Result<(), String> {
    let shared = core.look(|model| core.messages.read(model)).cloud;
    if shared.unsure.is_empty() {
        return Ok(());
    }
    let told = change(core, tasks::tell_unsure);
    let unheard = told.await.map_err(|refusal| refusal.why)?;
    tasks::tell_person(core, unheard).await;
    Ok(())
}

/// What the account does not have of the threads, with the ID of each. An entry goes after its task.
fn unsent_entries(
    saved: &Saved,
    own: &MachineId,
    known: &BTreeSet<String>,
) -> Vec<(String, Value)> {
    let mut all = Vec::new();
    for (task, thread) in saved.threads.iter() {
        let row = saved.cloud.tasks.get(task);
        let Some(row) = row.filter(|row| row.agreed.is_some() && known.contains(&row.project))
        else {
            continue;
        };
        for one in thread.kept().iter().filter(|one| one.seq.is_none()) {
            let entry = &one.entry;
            let mut by = entry.by.clone();
            by.hide_local(None);
            let kind = match entry.kind {
                EntryKind::Note => EntryIs::Note,
                EntryKind::Question => EntryIs::Question,
                EntryKind::Answer { to } => {
                    let mut all = thread.kept().iter();
                    match all.find(|one| one.entry.number == to) {
                        Some(question) => EntryIs::Answer {
                            to: id_of(row, own, question),
                        },
                        // Its entry did not come here.
                        None => match saved.cloud.asked(saved, *task, to, own) {
                            Some(asked) => EntryIs::Answer { to: asked.id },
                            None => EntryIs::Note,
                        },
                    }
                }
            };
            let body = EntryBody {
                number: entry.number,
                from: match by {
                    Giver::There { from_there } => Some(from_there),
                    Giver::Pane { from } => Some(there(own, Some(from), &entry.who)),
                    Giver::Nobody {} => None,
                },
                since: entry.since,
                kind,
                text: entry.text.clone(),
                quiet: one.is_quiet,
            };
            let id = id_of(row, own, one);
            let said = json!({
                "t": "entry", "id": id, "task": row.id, "body": body,
            });
            all.push((id, said));
        }
    }
    all
}

#[derive(Deserialize)]
pub struct FromEntry {
    id: String,
    /// The ID of the task in the account.
    task: String,
    seq: u64,
    body: Value,
}

/// An entry that the account has now. It can come more than once, and counts once.
pub async fn take_entry(core: &Arc<Core>, told: FromEntry) -> Result<(), String> {
    let body = serde_json::from_value::<EntryBody>(told.body).ok();
    let body = body.filter(|body| body.text.len() <= messages::LONGEST && body.number <= HIGHEST);
    // One that is wrong is skipped as one of a newer Kea: an error here would end each new connection too.
    let body = body.and_then(|mut body| {
        body.from = body.from.map(messages::checked).transpose().ok()?;
        Some(body)
    });
    let own = core.machine.clone();
    let has_skipped = core.cloud.lock().has_skipped;
    let taken = change(core, move |saved, model| {
        let shared = &mut saved.cloud;
        let is_new = told.seq > shared.entry_seq;
        let was_skipped = shared.skipped.remove(&told.seq);
        shared.entry_seq = shared.entry_seq.max(told.seq);
        let Some(id) = shared.number_of(&told.task) else {
            // Only a newer Kea can read its task. Else the task is gone here.
            if has_skipped {
                shared.skipped.insert(told.seq);
            }
            return Ok(None);
        };
        let row = shared.tasks[&id].clone();
        let threads = Arc::make_mut(&mut saved.threads);
        let thread = threads.entry(id).or_default();
        let mut kept = thread.kept_mut().iter_mut();
        if let Some(one) = kept.find(|one| id_of(&row, &own, one) == told.id) {
            (one.id, one.seq) = (Some(told.id), Some(told.seq));
            return Ok(None);
        }
        // It fell out of the thread.
        if !is_new && !was_skipped {
            return Ok(None);
        }
        let Some(body) = body else {
            saved.cloud.skipped.insert(told.seq);
            return Ok(None);
        };
        let kind = match body.kind {
            EntryIs::Note => EntryKind::Note,
            EntryIs::Question => EntryKind::Question,
            EntryIs::Answer { to } => {
                let question = thread.kept().iter();
                let mut question = question.filter(|one| id_of(&row, &own, one) == to);
                match question.next() {
                    Some(question) => EntryKind::Answer {
                        to: question.entry.number,
                    },
                    None => EntryKind::Note,
                }
            }
        };
        let who = body.from.as_ref().filter(|there| there.machine == own);
        let who = who.map(There::who).unwrap_or_default();
        let by = match body.from {
            None => Giver::Nobody {},
            Some(There {
                machine,
                pane: Some(from),
                ..
            }) if machine == own => Giver::Pane { from },
            Some(from_there) => Giver::There { from_there },
        };
        let awaited = saved.cloud.awaited.remove(&told.id);
        let number = awaited.unwrap_or_else(|| free_number(saved, body.number));
        let entry = Entry {
            number,
            by,
            who,
            since: body.since,
            kind,
            text: body.text,
        };
        let kept = Kept {
            id: Some(told.id),
            seq: Some(told.seq),
            is_quiet: body.quiet,
            entry: entry.clone(),
        };
        let thread = Arc::make_mut(&mut saved.threads).entry(id).or_default();
        thread.add(kept);
        let task = saved.tasks.iter().find(|task| task.id == id).cloned();
        match task.filter(|_| is_new && !body.quiet) {
            Some(task) => threads::wake(saved, model, &task, &entry, false),
            None => Ok(None),
        }
    });
    let unheard = taken.await.map_err(|refusal| refusal.why)?;
    tasks::tell_person(core, unheard).await;
    Ok(())
}

/// A row of the account.
#[derive(Deserialize)]
pub struct FromRow {
    id: String,
    project: String,
    seq: u64,
    body: Option<Value>,
}

pub async fn take(core: &Arc<Core>, told: FromRow) -> Result<(), String> {
    let body = told
        .body
        .map(|body| serde_json::from_value::<Body>(body).ok()?.checked());
    let body = match body {
        // Such as of a newer Kea. It comes again with the next connection, and so do the rows after it.
        Some(None) => {
            core.cloud.lock().has_skipped = true;
            return Ok(());
        }
        body => body.flatten(),
    };
    let own = core.machine.clone();
    let has_skipped = core.cloud.lock().has_skipped;
    let taken = change(core, move |saved, model| {
        if !has_skipped {
            saved.cloud.seq = saved.cloud.seq.max(told.seq);
        }
        let number = saved.cloud.number_of(&told.id);
        if let Some(row) = number.and_then(|number| saved.cloud.tasks.get_mut(&number)) {
            if told.seq <= row.seq {
                return Ok((Vec::new(), None));
            }
            row.seq = told.seq;
            // What this computer did meanwhile stays, and is the next change.
            if row.sent.take().is_some_and(|sent| sent == body) {
                row.agreed = body;
                if row.agreed.is_none() {
                    saved.cloud.tasks.retain(|_, row| row.id != told.id);
                }
                return Ok((Vec::new(), None));
            }
        }
        let before = saved
            .tasks
            .iter()
            .find(|task| Some(task.id) == number)
            .cloned();
        let row = number.and_then(|number| saved.cloud.tasks.get(&number));
        let was_done = row.and_then(|row| row.agreed.as_ref());
        let was_done = was_done.is_some_and(|body| matches!(body.state, State::Done { .. }));
        // Only this computer knows this result, and it does not count.
        let lost = before
            .as_ref()
            .filter(|task| !was_done && tasks::is_done(task));
        let lost = match lost {
            Some(task) => save_result(saved, model, task, &own)?,
            None => None,
        };
        let Some(body) = body else {
            if let Some(before) = before {
                saved.cloud.forget(before.id);
                Arc::make_mut(&mut saved.tasks).retain(|task| task.id != before.id);
                saved.forget(before.id, &[before.giver.pane(), before.pane()]);
                tasks::stop(saved, model, &before, "is cancelled", None);
            }
            return Ok((Vec::new(), lost));
        };
        let all = projects(model);
        let Some((project, _)) = all.iter().find(|(_, id)| **id == told.project) else {
            return Ok((Vec::new(), lost));
        };
        // Only a number from before its project went to the account can be taken here.
        let id = number.unwrap_or_else(|| free_number(saved, body.number));
        let row = Row {
            id: told.id,
            project: told.project,
            seq: told.seq,
            agreed: Some(body.clone()),
            sent: None,
            theirs: told.seq,
        };
        saved.cloud.tasks.insert(id, row);
        let question = (body.asked()).map(|asked| number_here(saved, id, asked, &own));
        let mut after = body.task(id, *project, saved, &own, question);
        // An older Kea does not know these, and drops them with each change that it makes.
        if let Some(before) = &before {
            after.done_when = after.done_when.or(before.done_when.clone());
            if after.giver == before.giver {
                after.gave = after.gave.or(&before.gave);
            }
            if after.by() == before.by() {
                after.does = after.does.or(&before.does);
            }
        }
        let list = Arc::make_mut(&mut saved.tasks);
        match list.iter_mut().find(|task| task.id == id) {
            Some(task) => *task = after.clone(),
            None => list.push(after.clone()),
        }
        let all = saved.tasks.iter();
        let blocks: BTreeSet<_> = all.filter_map(Task::blocked_by).collect();
        (saved.cloud.awaited).retain(|_, number| blocks.contains(number));
        // What this computer cannot say with its own words must not look like a change of it.
        let agreed = saved.cloud.body(&after, saved, &own);
        let row = saved
            .cloud
            .tasks
            .get_mut(&id)
            .expect("it was just put there");
        row.agreed = Some(agreed);
        let unheard = tasks::changed_there(saved, model, before.as_ref(), &after)?;
        Ok((unheard, lost))
    });
    let (unheard, lost) = taken.await.map_err(|refusal| refusal.why)?;
    tasks::tell_person(core, unheard).await;
    if let Some((title, text)) = lost {
        crate::notify::of_kea(core, &title, text).await;
    }
    Ok(())
}

/// Another computer changed this task before the account had its result. The agent that gave it gets that as a message
/// of the one that did it. `Some`: there is none, and the person must see this title and text.
fn save_result(
    saved: &mut Saved,
    model: &Model,
    task: &Task,
    own: &MachineId,
) -> Result<Option<(String, String)>, Refusal> {
    let TaskState::Done { report, .. } = &task.state else {
        return Ok(None);
    };
    let title = format!("A result that does not count: {}", task.title);
    let report = report.as_deref().unwrap_or("There is no report.");
    let text = format!(
        "Task {:?} was done on {}, but another computer changed or cancelled it before it heard that, and that counts. \
         The report:\n\n{report}",
        task.title,
        sys::host_name()
    );
    let from = task.by();
    if let Giver::There { from_there: to } = &task.giver
        && let Some(pane) = to.pane
        && saved.cloud.is_heard_by(task.id, to)
    {
        let from = there(own, from, &task.does);
        post_text(saved, from, (to.machine.clone(), pane), text, None)?;
        return Ok(None);
    }
    let Some(to) = task.giver.pane() else {
        return Ok(Some((title, text)));
    };
    let posted = messages::post(saved, model, |id| Message {
        id,
        from,
        name: from.and_then(|from| model.name_of(from)),
        to,
        answers: None,
        task: None,
        entry: None,
        about_role: false,
        plugin: None,
        there: None,
        since: tasks::now(),
        state: MessageState::Waiting,
        delay: None,
        text: text.clone(),
    });
    Ok(posted.is_err().then_some((title, text)))
}

/// What the account must have for a change of this task to count.
pub struct Wish {
    task: u64,
    seq: u64,
}

/// `None`: the task is of a local project.
pub fn wish(saved: &Saved, task: u64) -> Option<Wish> {
    let seq = saved.cloud.tasks.get(&task)?.seq;
    Some(Wish { task, seq })
}

/// Waits until the change counts, or another computer was first. Without a connection, it counts for now.
pub async fn counts(core: &Core, wish: Wish) -> Result<(), Refusal> {
    let own = &core.machine;
    if !matches!(core.cloud.lock().link, Link::Connected(_)) {
        return Ok(());
    }
    let until = messages::until(core, |saved| {
        let Some(row) = saved.cloud.tasks.get(&wish.task) else {
            return Some(true);
        };
        if row.theirs > wish.seq {
            return Some(false);
        }
        let task = saved.tasks.iter().find(|task| task.id == wish.task);
        let body = task.map(|task| saved.cloud.body(task, saved, own));
        (row.agreed == body && row.sent.is_none()).then_some(true)
    });
    match timeout(PATIENCE, until).await {
        Ok(false) => {
            let id = wish.task;
            let why = format!(
                "another computer changed task {id} just before, and that counts. See: kea task read {id}"
            );
            refuse(Reason::TaskState, why)
        }
        Ok(true) | Err(_) => Ok(()),
    }
}

/// Puts on its way to the giver of a task that the agent here says nothing.
pub fn post_silence(
    saved: &mut Saved,
    task: u64,
    to: &There,
    silence: Silence,
) -> Result<(), Refusal> {
    let Some(row) = saved.cloud.tasks.get(&task) else {
        return Ok(());
    };
    let task = row.id.clone();
    post(saved, to.machine.clone(), What::Silent { task, silence })
}

/// The same for a message of an agent.
pub fn post_text(
    saved: &mut Saved,
    mut from: There,
    (to, pane): (MachineId, PaneId),
    text: String,
    answers: Option<u64>,
) -> Result<(), Refusal> {
    // An agent that writes to another one says who it is, also from a local project.
    let name = from.name.clone();
    from.hide_local(Some(&to));
    from.name = name;
    let what = What::Text {
        from: from.into(),
        pane,
        text,
        answers,
    };
    post(saved, to, what)
}

fn post(saved: &mut Saved, to: MachineId, what: What) -> Result<(), Refusal> {
    saved.cloud.mail.push(Mail {
        id: file::random().or_else(|e| refuse(Reason::System, e.to_string()))?,
        to,
        what,
        since: tasks::now(),
    });
    Ok(())
}

/// The account has this message.
pub async fn is_mailed(core: &Arc<Core>, id: String) -> Result<(), String> {
    let gone = change(core, move |saved, _| {
        saved.cloud.mail.retain(|one| one.id != id);
        Ok(())
    });
    gone.await.map_err(|refusal| refusal.why)
}

/// A message from another computer. It comes again until this computer says that it has it, and counts once. One that
/// makes no sense, such as of a newer Kea, is as good as read.
pub async fn receive(core: &Arc<Core>, seq: u64, mail: Value) -> Result<(), String> {
    let mail = serde_json::from_value::<Mail>(mail).ok();
    let received = change(core, move |saved, model| {
        if seq <= saved.cloud.mail_seq {
            return Ok((None, None));
        }
        saved.cloud.mail_seq = seq;
        let Some(Mail { what, since, .. }) = mail else {
            return Ok((None, None));
        };
        let (from, pane, text, answers) = match what {
            What::Silent { task, silence } => {
                let task = saved.cloud.number_of(&task);
                let unheard = task.map(|task| tasks::silent_there(saved, model, task, silence));
                return Ok((None, unheard.and_then(Result::ok).flatten()));
            }
            What::Text {
                from,
                pane,
                text,
                answers,
            } => (from, pane, text, answers),
        };
        let Ok(from) = messages::checked(*from) else {
            return Ok((None, None));
        };
        if text.len() > LONGEST {
            return Ok((None, None));
        }
        let host = from.host.clone();
        let counted = saved.count_there(&from, pane, tasks::now());
        let done = counted.and_then(|()| {
            messages::post(saved, model, |id| Message {
                id,
                from: None,
                name: None,
                to: pane,
                answers,
                task: None,
                entry: None,
                about_role: false,
                plugin: None,
                there: Some(from),
                since,
                state: MessageState::Waiting,
                delay: None,
                text: text.clone(),
            })
        });
        Ok((done.is_err().then_some((host, pane, text)), None))
    });
    let (lost, unheard) = received.await.map_err(|refusal| refusal.why)?;
    if let Some((host, PaneId(pane), text)) = lost {
        let title = format!("A message from {host} found no agent in pane {pane}");
        crate::notify::of_kea(core, &title, text).await;
    }
    tasks::tell_person(core, unheard).await;
    core.cloud.tell(&json!({ "t": "got", "seq": seq }));
    Ok(())
}
