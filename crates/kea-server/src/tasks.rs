//! Tasks: a piece of work in a project, who gave it, who does it, and why it waits. They are saved beside the
//! messages, and changed in the same way: see [`change`].

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Entry, EntryKind, Giver, Level, Message, MessageState, PaneId, Project, ProjectId, Status,
    Task, TaskState, There, Told, WaitsFor, Wanted, Watch, Who,
};
use kea_protocol::text::Text;
use serde::{Deserialize, Serialize};
use tokio::time::sleep;

use crate::cloud::work;
use crate::core::{Core, Phase};
use crate::hears::Hears;
use crate::messages::{self, Caller, LONGEST, Saved, change};
use crate::model::{Model, PaneRef, ProjectRef, Refusal, refuse};
use crate::pick::harmless;
use crate::registry::{Answer, Registry, Time, fields};
use crate::watch::Waiting;
use crate::{FarLine, NotTold, far, notify, sys, threads};

/// Of all projects. With the longest titles, they still fit in one message with the largest state.
const MOST_OPEN: usize = 300;
const MOST_DONE: usize = 200;
/// Of a title, in characters.
const LONGEST_TITLE: usize = 100;
const LONGEST_LAST: usize = 120;
/// So many of those that are done are in the list.
const DONE_IN_LIST: usize = 10;
const LONGEST_DONE_WHEN: usize = 1000;
/// Of a command that somebody waits for, in bytes.
const LONGEST_COMMAND: usize = 1000;
/// After so long, in seconds, an agent hears that its task still waits: one day.
const LIMIT: u64 = 24 * 60 * 60;

/// The number of the other task.
fn waits_for(task: &Task) -> Option<u64> {
    match task.state {
        TaskState::Waits {
            on: WaitsFor::Task { task },
            ..
        } => Some(task),
        _ => None,
    }
}

pub fn is_done(task: &Task) -> bool {
    task.is_done()
}

/// Whether somebody can still need it: it is not done, or so short ago that a line of it can be on its way to a giver
/// that was away.
pub fn is_wanted(task: &Task) -> bool {
    !is_done(task) || now() < task.since + OWED_FOR
}

/// What the person must do for it.
fn for_person(state: &TaskState) -> Option<&str> {
    match state {
        TaskState::Waits {
            on: WaitsFor::Person(what),
            ..
        } => Some(&what.title),
        _ => None,
    }
}

/// The tasks of a pane that is gone are those of the orchestrator of their project from now on, so that it hears of
/// them and not the person. Without one, and for its own task, they stay, and one that comes later takes them.
pub fn hand_over_from_gone(tasks: &mut Arc<Vec<Task>>, projects: &[Arc<Project>]) {
    let heir = |task: &Task| {
        let from = task.giver.pane()?;
        let project = projects.iter().find(|one| one.id == task.project)?;
        let to = project.orchestrator.filter(|to| task.pane() != Some(*to))?;
        let mut panes = projects.iter().flat_map(|one| one.panes());
        panes.all(|pane| pane.id != from).then_some(to)
    };
    for at in 0..tasks.len() {
        if let Some(from) = heir(&tasks[at]) {
            let task = &mut Arc::make_mut(tasks)[at];
            (task.giver, task.gave) = (Giver::Pane { from }, Who::default());
        }
    }
}

/// Keeps who is in the panes that gave the tasks and that do them, for when these are gone. Later, another agent can be
/// in such a pane, so what is known of a task that is done stays.
pub fn remember(tasks: &mut Arc<Vec<Task>>, model: &Model) {
    let now = |task: &Task, pane: Option<PaneId>, known: &Who| {
        if is_done(task) && !known.is_unknown() {
            return known.clone();
        }
        let seen = pane.and_then(|pane| model.who_for(pane, task.project));
        seen.map_or_else(
            || known.clone(),
            |seen| Who {
                // Its project can go to the account, or become local.
                is_private: seen.is_private,
                // Its agent can have ended, or did not say yet what it is.
                ..seen.or(known)
            },
        )
    };
    for at in 0..tasks.len() {
        let task = &tasks[at];
        let gave = now(task, task.giver.pane(), &task.gave);
        let does = now(task, task.by(), &task.does);
        if (&gave, &does) != (&task.gave, &task.does) {
            let task = &mut Arc::make_mut(tasks)[at];
            (task.gave, task.does) = (gave, does);
        }
    }
}

/// What the end of a pane or of a project means for its tasks.
pub fn settle(tasks: &mut Vec<Task>, model: &Model) {
    tasks.retain(|task| model.projects.iter().any(|own| own.id == task.project));
    for task in tasks {
        // A shell can go on in the pane, until an agent there says what it does.
        let has_ended = |pane| {
            let mut all = model.statuses.iter();
            task.told == Told::Ended && all.all(|says| says.pane != pane)
        };
        let is_gone = |pane| model.program_in(pane).is_none() || has_ended(pane);
        task.no_agent = task.pane().is_some_and(is_gone);
    }
}

/// As the model has them. [`Model::shown_tasks`] is what every client gets with each change, and then
/// [`hide_watches`].
pub fn without_texts(saved: &Saved) -> Vec<Task> {
    let mut tasks = without_long_texts(saved);
    tasks.iter_mut().for_each(|task| task.last = None);
    tasks
}

fn wanted_mut(task: &mut Task) -> Option<&mut Wanted> {
    match &mut task.state {
        TaskState::Waits {
            on: WaitsFor::Person(what) | WaitsFor::Outside(what),
            ..
        } => Some(what),
        _ => None,
    }
}

/// The state has them not. After [`hide_texts`], which must know what the title is from.
pub fn hide_watches(tasks: &mut [Task]) {
    for what in tasks.iter_mut().filter_map(wanted_mut) {
        what.watch = None;
    }
}

/// What was written in a thread, and the command that a task waits for: only who may do everything gets it.
pub fn hide_texts(tasks: &mut [Task]) {
    for task in tasks {
        task.last = None;
        let Some(what) = wanted_mut(task) else {
            continue;
        };
        what.title = title_without_command(what);
        what.watch
            .take_if(|watch| matches!(watch, Watch::Command { .. }));
        if what.question.is_some() {
            what.title = "an answer".to_owned();
        }
    }
}

/// For who must not see the command that a task waits for.
pub fn title_without_command(what: &Wanted) -> String {
    match &what.watch {
        Some(Watch::Command { run, .. }) if what.title == title_of(run) => "a command".to_owned(),
        _ => what.title.clone(),
    }
}

/// Of a wait for this command, when nobody gave one.
fn title_of(run: &str) -> String {
    let run = run.trim();
    match run.char_indices().nth(LONGEST_TITLE - 1) {
        Some((end, _)) => format!("{}…", &run[..end]),
        None => run.to_owned(),
    }
}

/// With what the list says of each thread.
fn without_long_texts(saved: &Saved) -> Vec<Task> {
    let mut tasks = saved.tasks.to_vec();
    for task in &mut tasks {
        (task.about, task.done_when, task.output) = (None, None, None);
        if let Some(thread) = saved.threads.get(&task.id) {
            (task.entries, task.questions) = (thread.count(), thread.open().len() as u64);
            task.last = (thread.newest()).map(|one| first_line(&one.text, LONGEST_LAST));
        }
        match &mut task.state {
            TaskState::Done { report, .. } => {
                if let Some(report) = report.take() {
                    task.last = Some(first_line(&report, LONGEST_LAST));
                }
            }
            TaskState::Waits { on, .. } => match on {
                WaitsFor::Person(what) | WaitsFor::Outside(what) => what.about = None,
                WaitsFor::Task { .. } => {}
            },
            TaskState::Next | TaskState::Working { .. } => {}
        }
    }
    tasks
}

/// For a line of a list, with at most so many characters.
fn first_line(text: &str, most: usize) -> String {
    let line = harmless(text.trim().lines().next().unwrap_or_default());
    match line.trim().char_indices().nth(most) {
        Some(_) => {
            let cut: String = line.trim().chars().take(most - 1).collect();
            format!("{}…", cut.trim_end())
        }
        None => line.trim().to_owned(),
    }
}

impl Model {
    pub fn shown_tasks(&self) -> Vec<Task> {
        let mut tasks = self.tasks.to_vec();
        settle(&mut tasks, self);
        tasks.iter_mut().for_each(|task| task.told = Told::Nothing);
        tasks
    }
}

/// What the agent of a task that waits hears of.
#[derive(Clone, Copy)]
pub enum Event {
    /// The task that it waits for is done.
    Done(u64),
    Time,
    /// Its command ended with 0.
    Command,
    /// It still waits.
    Late,
    CannotRun,
}

/// What no agent hears, so that the person must. In words for a person: no number and no command.
pub struct Unheard {
    task: u64,
    project: ProjectId,
    level: Level,
    /// The title of the task
    title: String,
    text: String,
}

impl Unheard {
    pub fn new(task: &Task, level: Level, text: String) -> Unheard {
        Unheard {
            task: task.id,
            project: task.project,
            level,
            title: task.title.clone(),
            text,
        }
    }
}

/// One line of Kea about a task, for the agent in this pane.
fn line(
    saved: &mut Saved,
    model: &Model,
    to: PaneId,
    task: u64,
    what: &str,
) -> Result<u64, Refusal> {
    let more = match at(saved, task) {
        Ok(_) => format!(". More: \"$KEA_BIN\" task read {task}"),
        // Somebody cancelled it.
        Err(_) => String::new(),
    };
    messages::post(saved, model, |id| Message {
        there: None,
        id,
        from: None,
        name: None,
        to,
        answers: None,
        task: Some(task),
        entry: None,
        about_role: false,
        plugin: None,
        since: now(),
        state: MessageState::Waiting,
        delay: None,
        text: format!("{what}{more}"),
    })
}

/// The agent that did this task until now hears that it can stop, but not of its own doing. Without an agent there,
/// nobody needs to hear it.
pub fn stop(saved: &mut Saved, model: &Model, before: &Task, why: &str, caller: Option<PaneId>) {
    if let Some(pane) = before.pane().filter(|pane| Some(*pane) != caller)
        && saved.count(caller, pane, now()).is_ok()
    {
        let (id, title) = (before.id, &before.title);
        let what = format!("task {id} {title:?} {why}, so stop with it");
        let _ = line(saved, model, pane, id, &what);
    }
}

/// Why the agent of a task must stop, when another one does it or nobody.
const NOT_YOURS: &str = "is not yours any more";

/// The task goes on, or it only says why it still waits, and its agent gets a line of it: all in one step, so that it
/// happens once.
fn hear(
    saved: &mut Saved,
    model: &Model,
    id: u64,
    event: Event,
    by: Option<PaneId>,
) -> Result<Option<Unheard>, Refusal> {
    let at = at(saved, id)?;
    let task = &mut Arc::make_mut(&mut saved.tasks)[at];
    let Some(pane) = task.pane() else {
        return Ok(None);
    };
    let wanted = match &task.state {
        TaskState::Waits {
            on: WaitsFor::Person(what) | WaitsFor::Outside(what),
            ..
        } => {
            format!(" for {:?}", what.title)
        }
        _ => String::new(),
    };
    let (goes_on, what) = match event {
        Event::Done(other) => (true, format!("goes on: task {other} is completed")),
        Event::Time => (true, "goes on: its time has come".to_owned()),
        Event::Command => (
            true,
            format!("goes on. It waited{wanted}, and its command ended with 0"),
        ),
        Event::Late => (
            false,
            format!("still waits{wanted}. Kea looks on, and says this once"),
        ),
        Event::CannotRun => (
            false,
            format!(
                "still waits{wanted}, but the shell cannot run its command. Kea looks on, and says this once"
            ),
        ),
    };
    let (project, title) = (task.project, task.title.clone());
    if goes_on {
        step(saved, id, Way::Take(pane), None)?;
    } else if let Some(Watch::Command { told, .. }) = task.watch_mut()
        && std::mem::replace(told, true)
    {
        return Ok(None);
    }
    // It did this itself.
    if by == Some(pane) {
        return Ok(None);
    }
    let what = format!("task {id} {title:?} {what}");
    if line(saved, model, pane, id, &what).is_ok() {
        return Ok(None);
    }
    let is = match event {
        Event::Done(_) | Event::Time | Event::Command => "Its wait is over".to_owned(),
        Event::Late => format!("It still waits{wanted}"),
        Event::CannotRun => format!("It still waits{wanted}, and its command cannot run"),
    };
    Ok(Some(Unheard {
        task: id,
        project,
        level: Level::Info,
        title,
        text: format!("{is}. Kea cannot tell its agent."),
    }))
}

/// What the pane that gave a task hears of it.
#[derive(Clone, Copy, PartialEq)]
enum News {
    Done,
    /// It waits for the person.
    Person,
    /// By a question whose words did not come to this computer.
    Blocked,
    /// Nobody does it any more.
    Free,
    Silent(Silence),
}

/// Of the agent that does a task.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Silence {
    /// It ended its turn, and the task still says that it works. It can have helpers or commands in the background:
    /// nothing tells the server of those.
    Rests,
    /// It waits for the person, such as for a permission.
    Blocked,
    Ended,
}

/// How long a line waits for a giver of another machine.
const OWED_FOR: u64 = 7 * 24 * 60 * 60;
/// The pause after a try that did not arrive, at first and at most. A machine that lends a connection ends it.
const PAUSE: Duration = Duration::from_secs(30);
const LONGEST_OWED_PAUSE: Duration = Duration::from_secs(60 * 60);

/// A line about a task for a giver of another machine that did not get it yet. It is saved.
#[derive(Clone, Serialize, Deserialize)]
pub struct Owed {
    id: u64,
    pub task: u64,
    project: ProjectId,
    title: String,
    to: There,
    /// The pane whose doing it is.
    by: Option<PaneId>,
    text: String,
    since: u64,
    /// The text of an entry in the thread. Else it is about the state of the task.
    #[serde(default)]
    pub is_entry: bool,
}

/// Puts an entry of a thread on its way to an agent on another machine, which does not have the task itself.
pub fn owe_entry(saved: &mut Saved, task: &Task, entry: &Entry, to: There) {
    let (id, title, number) = (task.id, &task.title, entry.number);
    let what = match entry.kind {
        EntryKind::Question => format!("question {number} in"),
        // With the numbers, two equal answers are two messages: the other machine drops one that it got already.
        EntryKind::Answer { to } => format!("answer {number} to question {to} in"),
        EntryKind::Note => format!("note {number} in"),
    };
    let how = match entry.kind {
        EntryKind::Question => format!("Answer it: \"$KEA_BIN\" task reply {number} -"),
        _ => format!("More: \"$KEA_BIN\" task read {id}"),
    };
    let text = format!(
        "{what} the thread of task {id} {title:?}:\n{}\n{how}, with --on and the machine that this is from",
        threads::start_of(&entry.text).0
    );
    let owed = Owed {
        id: saved.number(),
        task: id,
        project: task.project,
        title: title.clone(),
        to,
        by: entry.by.pane(),
        text,
        since: now(),
        is_entry: true,
    };
    saved.owed.push(owed);
}

/// Sends each owed line, also those from before a new start.
pub async fn carry_owed(core: Arc<Core>) {
    let mut changes = core.messages.changes();
    let mut last = 0;
    loop {
        changes.borrow_and_update();
        let saved = core.look(|model| core.messages.read(model));
        let seen = last;
        for one in saved.owed.into_iter().filter(|one| one.id > seen) {
            last = last.max(one.id);
            tokio::spawn(carry(core.clone(), one));
        }
        // The sender is in `core`.
        let _ = changes.changed().await;
    }
}

/// Until it arrived, never can, or has no sense any more.
async fn carry(core: Arc<Core>, owed: Owed) {
    let mut arrivals = core.far.arrivals();
    let mut pause = PAUSE;
    let failed = loop {
        arrivals.borrow_and_update();
        let saved = core.look(|model| core.messages.read(model));
        // The task has another state by now.
        if !saved.owed.iter().any(|one| one.id == owed.id) {
            return;
        }
        let line = FarLine {
            to: owed.to.clone(),
            from: There {
                machine: core.machine.clone(),
                host: sys::host_name(),
                pane: owed.by,
                name: None,
                app: None,
                project: None,
                guest_of: None,
            },
            text: owed.text.clone(),
        };
        match (core.others.tells)(line, far::agent(&core)).await {
            Ok(()) => break false,
            Err(NotTold::Never) => break true,
            Err(NotTold::Later) if now() >= owed.since + OWED_FOR => break true,
            Err(NotTold::Later) => {}
        }
        tokio::select! {
            () = sleep(pause) => pause = (pause * 2).min(LONGEST_OWED_PAUSE),
            _ = arrivals.changed() => pause = PAUSE,
            () = core.reaches(Phase::Stopping) => return,
        }
    };
    let id = owed.id;
    let removed = change(&core, move |saved, _| {
        saved.owed.retain(|one| one.id != id);
        Ok(())
    });
    // One that was not saved comes again after the next start.
    if removed.await.is_ok() && failed {
        let unheard = Unheard {
            task: owed.task,
            project: owed.project,
            level: Level::Info,
            title: owed.title,
            text: format!(
                "Kea could not tell the agent on {} that gave it.",
                owed.to.host
            ),
        };
        tell_person(&core, [unheard]).await;
    }
}

/// The pane that gave the task gets one line. When no agent there can hear it, the person does, but for what a dot in
/// the window says. `by`: the pane whose doing it is. It counts as a message from there, so two agents that wake each
/// other come to the same end as two that write to each other.
fn tell(
    saved: &mut Saved,
    model: &Model,
    id: u64,
    news: News,
    by: Option<PaneId>,
) -> Result<Option<Unheard>, Refusal> {
    let task = &saved.tasks[at(saved, id)?];
    let (giver, project) = (task.giver.clone(), task.project);
    let (what, card) = match news {
        News::Done => (
            "is completed".to_owned(),
            Some((Level::Info, "It is completed.".to_owned())),
        ),
        News::Person => {
            let what = for_person(&task.state).unwrap_or_default();
            // The giver can be on a machine that must not see the command.
            let shown = match &task.state {
                TaskState::Waits {
                    on: WaitsFor::Person(what),
                    ..
                } => title_without_command(what),
                _ => String::new(),
            };
            (
                format!("waits for the person: {shown:?}"),
                Some((Level::Warning, format!("It waits for you: {}", notify::gist(what)))),
            )
        }
        News::Blocked => {
            let what = match &task.state {
                TaskState::Waits {
                    on: WaitsFor::Person(what) | WaitsFor::Outside(what),
                    ..
                } => &what.title[..],
                _ => "",
            };
            (
                format!("is blocked: {what:?}. Its answer cannot go through the thread yet. To let it go on: \"$KEA_BIN\" task unblock {id}"),
                Some((Level::Warning, format!("It is blocked: {}", notify::gist(what)))),
            )
        }
        News::Free => {
            let card = "It is not completed, and nobody does it any more.".to_owned();
            (
                "is not completed, and nobody does it any more".to_owned(),
                Some((Level::Info, card)),
            )
        }
        News::Silent(Silence::Ended) => {
            let card = "It is not completed, and its agent ended.".to_owned();
            (
                "is not completed, and its agent ended".to_owned(),
                Some((Level::Warning, card)),
            )
        }
        News::Silent(Silence::Rests) => {
            ("still says 'claimed', and its agent is at its prompt. That is no error when it has work in the background".to_owned(), None)
        }
        News::Silent(Silence::Blocked) => {
            let what = "still says 'claimed', but its agent waits for the person";
            (what.to_owned(), None)
        }
    };
    let title = task.title.clone();
    let what = format!("task {id} {title:?} {what}");
    if let Giver::There { from_there: to } = &giver
        && saved.cloud.is_heard_by(id, to)
    {
        // The rest it hears from its own server, with the new state of the task.
        if let News::Silent(silence) = news {
            work::post_silence(saved, id, to, silence)?;
        }
        return Ok(None);
    }
    if let Giver::There { from_there: to } = giver {
        // Only the newest of a task counts.
        saved.owed.retain(|one| one.task != id || one.is_entry);
        let owed = Owed {
            id: saved.number(),
            task: id,
            project,
            title,
            to,
            by,
            text: format!(
                "{what}. More: \"$KEA_BIN\" task read {id}, with --on and the machine that this is from"
            ),
            since: now(),
            is_entry: false,
        };
        saved.owed.push(owed);
        return Ok(None);
    }
    if let Some(from) = giver.pane()
        && saved.agent_in(from, model).is_some()
        && saved.count(by, from, now()).is_ok()
        && line(saved, model, from, id, &what).is_ok()
    {
        return Ok(None);
    }
    Ok(card.map(|(level, text)| Unheard {
        task: id,
        project,
        level,
        title,
        text,
    }))
}

/// The end of a task, for each pane here that follows it, but not for those who hear it anyway: who gave it, and whose
/// own task waited for it.
fn tell_followers(
    saved: &mut Saved,
    model: &Model,
    id: u64,
    caller: Option<PaneId>,
) -> Result<(), Refusal> {
    let task = saved.tasks[at(saved, id)?].clone();
    let what = format!("task {id} {:?} is completed", task.title);
    for pane in threads::followers(saved, &task) {
        let hears = |one: &Task| waits_for(one) == Some(id) && one.pane() == Some(pane);
        if [caller, task.giver.pane()].contains(&Some(pane)) || saved.tasks.iter().any(hears) {
            continue;
        }
        if saved.count(caller, pane, now()).is_ok() {
            let _ = line(saved, model, pane, id, &what);
        }
    }
    Ok(())
}

/// The same for what somebody did with a command. Nobody hears of their own doing.
fn tell_others(
    saved: &mut Saved,
    model: &Model,
    id: u64,
    news: News,
    caller: Option<PaneId>,
) -> Result<Option<Unheard>, Refusal> {
    let is_own = match saved.tasks[at(saved, id)?].giver {
        Giver::Pane { from } => caller == Some(from),
        Giver::Nobody {} => caller.is_none(),
        // Their pane is none of here: see `change_by`.
        Giver::There { .. } => false,
    };
    if is_own {
        return Ok(None);
    }
    let unheard = tell(saved, model, id, news, caller)?;
    Ok(unheard.filter(|_| caller.is_some()))
}

/// What somebody must hear of the agent of a task now. `began`: when the server did, for an agent that has rested since
/// before that. `rests`: so long it may, in seconds.
fn silence(
    saved: &Saved,
    model: &Model,
    task: &Task,
    (began, rests): (u64, u64),
) -> Option<Silence> {
    let pane = task.pane()?;
    // The agents of a project that is put away end with it, and that is no news.
    if task.told == Told::Ended || model.is_active(task.project).is_err() {
        return None;
    }
    let mut all = model.statuses.iter();
    let says = all.find(|says| says.pane == pane).map(|s| &s.reported);
    if model.program_in(pane).is_none() || says.is_none() && saved.lost_agent(pane) {
        return Some(Silence::Ended);
    }
    // For the person, the dot of the pane says the rest.
    // The one of this machine that hears, and none for a giver of another one.
    let from = match task.giver {
        Giver::Pane { from } if from != pane && saved.agent_in(from, model).is_some() => Some(from),
        Giver::There { .. } => None,
        Giver::Pane { .. } | Giver::Nobody {} => return None,
    };
    let is_silent = matches!(task.state, TaskState::Working { .. }) && task.told != Told::Rests;
    // Who asked the one that gave the task can only wait for the answer.
    let waits = saved.threads.get(&task.id);
    if !is_silent
        || waits.is_some_and(|thread| thread.has_asked(pane))
        || from.is_some_and(|from| saved.has_asked(pane, from, task.since))
    {
        return None;
    }
    let says = says?;
    let silence = match says.status {
        Status::Working => return None,
        Status::Blocked { .. } => Silence::Blocked,
        Status::Idle | Status::Done | Status::Error => Silence::Rests,
    };
    let asked = match task.told {
        Told::Agent { at } => at,
        _ => 0,
    };
    let since = says.since.unwrap_or(began).max(task.since).max(asked);
    (now() >= since + rests).then_some(silence)
}

/// First the agent hears that it says nothing, and only when that does not help, the pane that gave the task.
fn break_silence(
    saved: &mut Saved,
    model: &Model,
    id: u64,
    silence: Silence,
) -> Result<Option<Unheard>, Refusal> {
    let at = at(saved, id)?;
    let Some(pane) = saved.tasks[at].pane() else {
        return Ok(None);
    };
    let is_first = silence == Silence::Rests && saved.tasks[at].told == Told::Nothing;
    let ask = format!(
        "your task {id} {:?} still says 'claimed', and you are at your prompt. Say what is so: \"$KEA_BIN\" task complete {id} -, with the result, or what it waits for, also when that is your own work in the background: \"$KEA_BIN\" task wait {id} '…'",
        saved.tasks[at].title
    );
    let told = match silence {
        _ if is_first && line(saved, model, pane, id, &ask).is_ok() => Told::Agent { at: now() },
        Silence::Rests | Silence::Blocked => Told::Rests,
        Silence::Ended => Told::Ended,
    };
    Arc::make_mut(&mut saved.tasks)[at].told = told;
    match told {
        Told::Agent { .. } => Ok(None),
        _ => tell(saved, model, id, News::Silent(silence), Some(pane)),
    }
}

/// Finds each agent that is silent, and says it once. `gone`: whose agent was not there at the last look. One that
/// starts again is not there for a moment, so only the second look counts. Gives those of this look.
pub async fn look_at_agents(core: &Arc<Core>, times: (u64, u64), gone: &[u64]) -> Vec<u64> {
    let found: Vec<_> = core.look(|model| {
        let saved = core.messages.read(model);
        let all = saved.tasks.iter();
        all.filter_map(|task| Some((task.id, silence(&saved, model, task, times)?)))
            .collect()
    });
    let mut ended = Vec::new();
    for (id, found) in found {
        if found == Silence::Ended {
            ended.push(id);
            if !gone.contains(&id) {
                continue;
            }
        }
        say_silence(core, id, found, times).await;
    }
    ended
}

/// The program of this pane ended, and a shell comes in its place. After that, no look finds that the agent is gone,
/// so this does not wait for a second one.
pub async fn agent_ended(core: &Arc<Core>, pane: PaneId) {
    // Only for one that rests.
    let times = (0, 0);
    let all: Vec<_> = core.look(|model| {
        let saved = core.messages.read(model);
        let all = saved.tasks.iter().filter(|task| task.pane() == Some(pane));
        all.filter(|task| silence(&saved, model, task, times) == Some(Silence::Ended))
            .map(|task| task.id)
            .collect()
    });
    for id in all {
        say_silence(core, id, Silence::Ended, times).await;
    }
}

/// Says it, when it is still so.
async fn say_silence(core: &Arc<Core>, id: u64, found: Silence, times: (u64, u64)) {
    let speak = move |saved: &mut Saved, model: &Model| {
        let task = &saved.tasks[at(saved, id)?];
        match silence(saved, model, task, times) {
            Some(silence) if silence == found => break_silence(saved, model, id, silence),
            _ => Ok(None),
        }
    };
    // First the card, and then that it was said: a server that dies between the two says it again, in the same
    // card. The other way round, nobody would ever hear it.
    let card = core.look(|model| speak(&mut core.messages.read(model), model));
    let card = card.ok().flatten();
    let has_card = card.is_some();
    tell_person(core, card).await;
    // One that was not saved comes again with the next look.
    if let Ok(late) = change(core, speak).await {
        tell_person(core, late.filter(|_| !has_card)).await;
    }
}

/// In place of the agent, the person hears of it.
pub async fn tell_person(core: &Arc<Core>, unheard: impl IntoIterator<Item = Unheard>) {
    for one in unheard {
        notify::of_task(
            core,
            (one.task, one.project),
            one.level,
            &one.title,
            one.text,
        )
        .await;
    }
}

/// What a [`Waiting`] came to. Nothing, when the task does not wait for the same any more.
pub async fn wake(core: Arc<Core>, waiting: Waiting, event: Event, output: Option<String>) {
    let unheard = change(&core, move |saved, model| {
        let at = at(saved, waiting.task)?;
        let task = &mut Arc::make_mut(&mut saved.tasks)[at];
        if Waiting::of(task).as_ref() != Some(&waiting) {
            return Ok(None);
        }
        task.output = output;
        hear(saved, model, waiting.task, event, None)
    });
    // One that was not saved comes again with the next look.
    if let Ok(unheard) = unheard.await {
        tell_person(&core, unheard).await;
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "task.create",
        "Write down a piece of work, and print its number. Write for someone who starts with nothing: the goal and \
         why, what is known, where to look, what not to touch, how to check. The first line is the title.\n\n\
         To give it to a new agent: 'kea tab new --name <what it is for> --task <number> -- <agent>'. Beside your \
         pane, with 'split', only when the person should watch or asks for it. Agents that change code at the same \
         time each need a worktree of their own: '--folder <path>'. Stay on the machine of the project, unless the \
         person or the work needs another one",
        create,
    );
    all.add_wait(
        "task.list",
        "Show the tasks that are not completed, and the last 10 that are",
        list,
    );
    all.short("task.list", "tasks");
    all.add_wait(
        "task.read",
        "Read a task whole: what to do, what it waits for, its thread, and the result. Without a number: the one that \
         your pane does",
        show,
    );
    all.add_work(
        "task.claim",
        "Do a task in your pane from now on: one that nobody does, one whose agent has ended, or your own that waits. While \
         you work, write short notes in its thread: 'kea task reply'",
        take,
    );
    all.add_work(
        "task.reply",
        "Write in the thread of a task, in Markdown. With the number of the task: a note, which wakes nobody. Who does the \
         task writes a short one at the start (the plan), after each real step or finding, and when the plan changes: the \
         news first, no log of commands, none for a tiny task. With the number of a question: its answer, which wakes all who follow the task",
        reply,
    );
    all.add_work(
        "task.ask",
        "Ask in the thread of a task, and work on. The question is for the agent that gave the task, or, when that one \
         asks, for the one that does it. It wakes all who follow the task, and so does the answer",
        ask,
    );
    all.add_work(
        "task.block",
        "Ask the agent that gave the task something without which you cannot go on, and end your turn. Its answer wakes \
         you, and your task goes on. To ask and work on: 'kea task ask'\n\n\
         With '--until', your task also goes on when a command ends with 0, such as when a pull request was merged or \
         closed:\n  \
         kea task block 28 'Merge 88?' --until 'gh pr view 88 --json state --jq .state | grep -v OPEN'",
        block,
    );
    all.add_work(
        "task.unblock",
        "Let a task go on that is blocked or waits, without an answer. Its agent hears it",
        unblock,
    );
    all.add_work(
        "task.needs",
        "Say that your task waits for another one, and end your turn. When that one is completed, yours goes on by \
         itself, and you get one line about it",
        needs,
    );
    all.add_work(
        "task.wait",
        "Say what your task waits for, and end your turn. When a time comes ('--at', '--in'), or a command ends with 0 \
         ('--until'), it goes on by itself, and you get one line about it.\n\n\
         Checks that ended, well or not. 'kea task read 28' then says 'pass', 'fail pass', or so:\n  \
         kea task wait 28 --until 'gh pr checks 88 --json bucket --jq \"map(.bucket) | unique | @tsv\" | grep -v pending'\n\n\
         Without '--at', '--in', or '--until', nobody wakes you: 'kea task unblock' goes on. For another task: 'kea \
         task needs'. For an answer: 'kea task block'",
        wait,
    );
    all.add_work(
        "task.complete",
        "End a task, with its result in Markdown, about 15 lines: one sentence first with what came out. Then a list: the \
         proof (a commit, a pull request, the command that shows it), what you did not try or are not sure of, and what \
         the person must decide. Code, paths, and commands in backticks. All who follow the task get one line, and a \
         task that needs it goes on by itself, so 'kea send' is not needed",
        complete,
    );
    all.add_work(
        "task.assign",
        "Give a task to an agent that runs already. It gets one line, when it is at its prompt, and does the task from now on. Only for the pane that gave the task or does it, and for the person. To a new agent: 'kea split --task'",
        hand_over,
    );
    all.add_work(
        "task.release",
        "Take a task back from the pane that does it, so that nobody does it and another one can. Its agent gets one line, and what runs in the pane goes on",
        free,
    );
    all.add_work(
        "task.cancel",
        "Take a task away that is not completed, for ever. Its agent gets one line, with the reason, and what runs in the pane goes on",
        cancel,
    );
    all.add_work(
        "task.follow",
        "Follow a task that you neither gave nor do: from now on, each question, each answer, and the end wake you, and you can write in its thread",
        follow,
    );
    all.add_work("task.unfollow", "Follow a task no more", unfollow);
    // The names from before 28 December 2026.
    all.add_work("task.new", "The old name of 'task create'", new);
    all.add_wait("task.show", "The old name of 'task read'", show);
    all.add_work("task.take", "The old name of 'task claim'", take);
    all.add_work("task.done", "The old name of 'task complete'", done);
    all.add_work("task.give", "The old name of 'task assign'", hand_over);
    all.add_work("task.free", "The old name of 'task release'", free);
    for name in ["new", "show", "take", "done", "give", "free"] {
        all.old(&format!("task.{name}"));
    }
    for name in ["for", "about"] {
        all.old_argument("task.wait", name);
    }
}

fields! {
    struct Create {
        /// The title in one line of 100 characters at most, and below it what to do, 16 KiB at most. '-' reads it from the standard input
        text: String,
        /// How one sees that it is done, such as 'bun test prices passes'. A text of 1000 bytes at most: Kea never runs it
        done_when: Option<String>,
        /// The project. Without it: the one of your pane
        project: Option<ProjectRef>,
    }

    struct New {
        /// In a few words: one line, 100 characters at most
        title: String,
        /// What to do, and all that one must know for it, 16 KiB at most. '-' reads it from the standard input
        about: Option<String>,
        /// How one sees that it is done
        done_when: Option<String>,
        /// The project. Without it: the one of your pane
        project: Option<ProjectRef>,
    }

    struct Number {
        /// The number of the task
        task: u64,
    }

    struct Cancel {
        /// The number of the task
        task: u64,
        /// Why, in one line for its agent
        reason: Option<String>,
    }

    struct Give {
        /// The number of the task
        task: u64,
        /// The pane of the agent
        pane: PaneRef,
    }

    struct List {
        /// Only those that your pane gave, does, or follows
        mine: Option<bool>,
        /// Only those of this project
        project: Option<ProjectRef>,
    }

    struct Listed {
        /// The oldest first, without their long texts
        tasks: Vec<Task>,
    }

    struct Show {
        /// The number of the task
        task: Option<u64>,
        /// Only what came into the thread after the entry with this number
        after: Option<u64>,
    }

    struct Shown {
        /// The task
        task: Task,
        /// The thread begins after the entry with this number
        after: Option<u64>,
        /// What was written in its thread, the oldest first
        thread: Vec<Entry>,
        /// So many older entries fell out of the thread, because it has at most 100, and 64 KiB
        gone: Option<u64>,
    }

    struct Reply {
        /// The number of the task, for a note. Or of a question in a thread, for its answer
        number: u64,
        /// The text, 16 KiB at most. '-' reads it from the standard input
        text: String,
        /// Wakes all who follow the task with this note. Only when they must know it now, such as a new goal
        wake: Option<bool>,
    }

    struct Ask {
        /// The number of the task
        task: u64,
        /// The question, 16 KiB at most. '-' reads it from the standard input
        text: String,
    }

    struct Block {
        /// The number of the task
        task: u64,
        /// The question, 16 KiB at most. '-' reads it from the standard input
        text: String,
        /// Your task also goes on when this command ends with 0. As in 'kea task wait'
        until: Option<String>,
        /// Where 'until' runs. Without it: here
        folder: Option<Text>,
        /// When you hear once that 'until' still did not end with 0. Without it: 24h
        limit: Option<Time>,
    }

    struct Wrote {
        /// The number of what you wrote
        entry: u64,
    }

    struct Needs {
        /// The number of your task
        task: u64,
        /// The number of the other task
        other: u64,
    }

    struct Wait {
        /// The number of the task
        task: u64,
        /// The old form of 'task block' and 'task needs'
        r#for: Option<String>,
        /// What must happen, in a few words. Not needed with 'until', 'at', or 'in'
        title: Option<String>,
        /// More about it
        about: Option<String>,
        /// A command for 'sh', in one line. The server runs it now and then, less often with the time, from 15 seconds to 10 minutes apart. When it ends with 0, the task goes on. It gets the environment of your login shell, runs for 60 seconds at most, and must change nothing. It is saved, so no secrets in it
        until: Option<String>,
        /// Where 'until' runs. Without it: here
        folder: Option<Text>,
        /// When you hear once that 'until' still did not end with 0. The server looks on after it. Without it: 24h
        limit: Option<Time>,
        /// The next time that the clock of the server shows this, such as 9:00
        at: Option<String>,
        /// So long from now on, such as 30m
        r#in: Option<Time>,
    }

    struct Complete {
        /// The number of the task
        task: u64,
        /// The result, 16 KiB at most. '-' reads it from the standard input. Who does the task must give one
        result: Option<String>,
    }

    struct Done {
        /// The number of the task
        task: u64,
        /// What came out, and what is open, 16 KiB at most. '-' reads it from the standard input
        report: Option<String>,
    }

    struct Nothing {}
}

pub fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

/// `None`: the person at the window, or a program in no pane.
fn caller(chain: &[u32], model: &Model) -> Option<PaneId> {
    chain.iter().find_map(|id| model.pane_of_process(*id))
}

/// [`change`], with who calls.
async fn change_by<R: Send + 'static>(
    core: &Arc<Core>,
    by: impl FnOnce(&mut Saved, &Model, Option<PaneId>) -> Result<R, Refusal> + Send + 'static,
) -> Result<R, Refusal> {
    let (chain, there) = (Caller::chain(), Caller::there());
    // Of a program that has ended, nobody can tell the pane any more. It must not count as the person.
    if chain.is_empty() && there.is_none() {
        return refuse(Reason::System, "the program that asked for this is gone");
    }
    change(core, move |saved, model| {
        settle(Arc::make_mut(&mut saved.tasks), model);
        let first = saved.next;
        let result = by(saved, model, caller(&chain, model))?;
        // Nobody hears of their own doing, also from another machine.
        if let Some(there) = there {
            saved.owed.retain(|one| {
                one.id < first || (&one.to.machine, one.to.pane) != (&there.machine, there.pane)
            });
        }
        Ok(result)
    })
    .await
}

/// [`change_by`] for one task. When its project is not local, another computer can have been first: then this is
/// refused, and what that one did is here.
async fn change_task<R: Send + 'static>(
    core: &Arc<Core>,
    task: u64,
    by: impl FnOnce(&mut Saved, &Model, Option<PaneId>) -> Result<R, Refusal> + Send + 'static,
) -> Result<R, Refusal> {
    let (result, wish) = change_by(core, move |saved, model, caller| {
        model.is_active(saved.tasks[at(saved, task)?].project)?;
        let result = by(saved, model, caller)?;
        Ok((result, work::wish(saved, task)))
    })
    .await?;
    if let Some(wish) = wish {
        work::counts(core, wish).await?;
    }
    Ok(result)
}

/// The server of the agent that does this task says that it is silent, and the pane that gave the task is here.
pub fn silent_there(
    saved: &mut Saved,
    model: &Model,
    id: u64,
    silence: Silence,
) -> Result<Option<Unheard>, Refusal> {
    match saved.tasks[at(saved, id)?].giver.pane() {
        Some(_) => tell(saved, model, id, News::Silent(silence), None),
        None => Ok(None),
    }
}

/// What another computer did with a task, for the agents of this one. `before`: as it was here.
pub fn changed_there(
    saved: &mut Saved,
    model: &Model,
    before: Option<&Task>,
    after: &Task,
) -> Result<Vec<Unheard>, Refusal> {
    let id = after.id;
    let mut unheard = Vec::new();
    let Some(before) = before else {
        // This computer was away from when the task was made there until it was done.
        if is_done(after) && after.giver.pane().is_some() {
            unheard.extend(tell(saved, model, id, News::Done, None)?);
        }
        return Ok(unheard);
    };
    saved.forget(id, &[before.giver.pane(), before.pane()]);
    if before.pane().is_some() && after.pane() != before.pane() && !is_done(after) {
        stop(saved, model, before, NOT_YOURS, None);
    }
    let news = match &after.state {
        TaskState::Done { .. } if !is_done(before) => Some(News::Done),
        TaskState::Next if before.state != TaskState::Next => Some(News::Free),
        state if for_person(state).is_some() && for_person(state) != for_person(&before.state) => {
            Some(News::Person)
        }
        _ => None,
    };
    let went_on = matches!(before.state, TaskState::Waits { .. })
        && matches!(after.state, TaskState::Working { .. });
    if went_on && let Some(pane) = after.pane().filter(|pane| Some(*pane) == before.pane()) {
        match before.blocked_by() {
            Some(question) => {
                saved.cloud.unsure.insert(id, question);
            }
            None => {
                let what = format!("task {id} {:?} goes on", after.title);
                let _ = line(saved, model, pane, id, &what);
            }
        }
    }
    if let Some(question) = after.blocked_by()
        && before.blocked_by() != Some(question)
        && after.giver.pane().is_some()
    {
        saved.cloud.unsure.insert(id, question);
    }
    // The person hears of it from the server where it happened.
    if let Some(news) = news
        && after.giver.pane().is_some()
    {
        unheard.extend(tell(saved, model, id, news, None)?);
    }
    if news == Some(News::Done) {
        tell_followers(saved, model, id, None)?;
        let wait = saved
            .tasks
            .iter()
            .filter(|task| waits_for(task) == Some(id));
        let wait: Vec<_> = wait.map(|task| task.id).collect();
        for task in wait {
            unheard.extend(hear(saved, model, task, Event::Done(id), None)?);
        }
    }
    Ok(unheard)
}

/// A question or an answer wakes by its entry. When that did not come, because the Worker or the other Kea is older, one
/// line says at least that the task is blocked, or that it goes on.
pub fn tell_unsure(saved: &mut Saved, model: &Model) -> Result<Vec<Unheard>, Refusal> {
    let mut unheard = Vec::new();
    for (id, question) in std::mem::take(&mut saved.cloud.unsure) {
        let Some(task) = saved.tasks.iter().find(|task| task.id == id).cloned() else {
            continue;
        };
        let thread = saved.threads.get(&id);
        let has = |is_it: &dyn Fn(&Entry) -> bool| {
            thread.is_some_and(|thread| thread.kept().iter().any(|one| is_it(&one.entry)))
        };
        if task.blocked_by() == Some(question) {
            if !has(&|one| one.number == question) {
                unheard.extend(tell(saved, model, id, News::Blocked, None)?);
            }
        } else if matches!(task.state, TaskState::Working { .. })
            && let Some(pane) = task.pane()
            && !has(&|one| one.kind == EntryKind::Answer { to: question })
        {
            let what = format!("task {id} {:?} goes on", task.title);
            let _ = line(saved, model, pane, id, &what);
        }
    }
    Ok(unheard)
}

pub fn title(title: String) -> Result<String, Refusal> {
    let fits = (1..=LONGEST_TITLE).contains(&title.chars().count());
    if fits && title.trim() == title && harmless(&title) == title {
        return Ok(title);
    }
    let why = "a title is one line of 1 to 100 characters, with no space at its ends. What to do comes in the lines below it";
    refuse(Reason::InvalidParams, why)
}

fn text(text: Option<String>) -> Result<Option<String>, Refusal> {
    if text.as_ref().is_some_and(|text| text.len() > LONGEST) {
        return refuse(Reason::InvalidParams, "a text has 16 KiB at most");
    }
    Ok(text.filter(|text| !text.trim().is_empty()))
}

fn at(saved: &Saved, id: u64) -> Result<usize, Refusal> {
    let found = saved.tasks.iter().position(|task| task.id == id);
    let gone = || Refusal::new(Reason::InvalidParams, format!("there is no task {id}"));
    found.ok_or_else(gone)
}

fn is_of(task: &Task, caller: Option<PaneId>) -> bool {
    caller.is_none() || caller == task.giver.pane() || caller == task.pane()
}

/// The task, for the pane that gave it, the one that does it, and the person. This stops mistakes. It stops nobody who
/// wants to cheat: all of them run as the same user.
fn own(saved: &mut Saved, id: u64, caller: Option<PaneId>) -> Result<&mut Task, Refusal> {
    let at = at(saved, id)?;
    let task = &mut Arc::make_mut(&mut saved.tasks)[at];
    if is_done(task) {
        return is_over(id);
    }
    if is_of(task, caller) {
        return Ok(task);
    }
    let gave = match &task.giver {
        Giver::Pane { from } => format!("pane {}", from.0),
        Giver::There { from_there } => format!("an agent on {}", from_there.host),
        Giver::Nobody {} => "the person".to_owned(),
    };
    let how = match task.pane() {
        Some(PaneId(pane)) if !task.no_agent => {
            format!(
                "and pane {pane} does it. Tell them: kea send {pane}. Or follow it: kea task follow {id}"
            )
        }
        None if let Some(there) = &task.does_there => {
            format!("and an agent on {} does it", there.host)
        }
        _ => format!("and nobody does it now. To do it yourself: kea task claim {id}"),
    };
    let why = format!("task {id} is not yours: {gave} gave it, {how}");
    refuse(Reason::NotYourTask, why)
}

fn is_over<T>(id: u64) -> Result<T, Refusal> {
    let why = format!("task {id} is completed, and stays so. For more work: kea task create");
    refuse(Reason::TaskState, why)
}

/// What somebody does with a task, but for `cancel`, which takes away each one that is not done.
enum Way {
    Take(PaneId),
    Wait(WaitsFor),
    /// It waits no more. Who does it stays, also on another computer.
    GoOn,
    Free,
    End {
        report: Option<String>,
    },
}

/// Each way from one state to another one.
fn go(task: &mut Task, way: Way, caller: Option<PaneId>) -> Result<(), Refusal> {
    let id = task.id;
    // Each way but these two leaves the task where it is.
    let comes_here = matches!(way, Way::Take(_) | Way::Free) && task.does_there.is_some();
    let by = task.by();
    let next = match (&task.state, way) {
        (TaskState::Done { .. }, _) => return is_over(id),
        (TaskState::Next, Way::Wait(_) | Way::GoOn | Way::Free | Way::End { .. }) => {
            let why = format!(
                "nobody does task {id} yet. Take it first: kea task claim {id}. Or: kea task cancel {id}"
            );
            return refuse(Reason::TaskState, why);
        }
        (TaskState::Working { pane: old } | TaskState::Waits { pane: old, .. }, Way::Take(new))
            if (*old != new || task.does_there.is_some())
                && !is_of(task, caller)
                && !task.no_agent =>
        {
            let PaneId(old) = old;
            let on = task.does_there.as_ref();
            let on = on.map_or(String::new(), |there| format!(" on {}", there.host));
            let why = format!(
                "pane {old}{on} does task {id}, and its program runs. Only that pane, the one that gave the task, and the person can give it away: kea split --task {id}"
            );
            return refuse(Reason::TaskState, why);
        }
        (_, Way::Take(pane)) => TaskState::Working { pane },
        (TaskState::Working { pane } | TaskState::Waits { pane, .. }, Way::GoOn) => {
            TaskState::Working { pane: *pane }
        }
        (TaskState::Working { .. } | TaskState::Waits { .. }, Way::Free) => TaskState::Next,
        (TaskState::Working { pane } | TaskState::Waits { pane, .. }, Way::Wait(on)) => {
            TaskState::Waits { pane: *pane, on }
        }
        (TaskState::Working { pane } | TaskState::Waits { pane, .. }, Way::End { report }) => {
            let pane = Some(*pane);
            TaskState::Done { pane, report }
        }
    };
    if task.state != next || comes_here {
        if comes_here {
            task.does_there = None;
        }
        if !matches!(next, TaskState::Working { .. }) {
            task.output = None;
        }
        (task.state, task.since, task.told) = (next, now(), Told::Nothing);
        if task.by() != by {
            task.does = Who::default();
        }
    } else if task.told == Told::Ended {
        // Its agent is back, and takes it again in the same pane.
        task.told = Told::Nothing;
    }
    Ok(())
}

/// [`go`], and nobody reads any more what was so before. Gives the state from before.
fn step(
    saved: &mut Saved,
    id: u64,
    way: Way,
    caller: Option<PaneId>,
) -> Result<TaskState, Refusal> {
    let at = at(saved, id)?;
    let task = &mut Arc::make_mut(&mut saved.tasks)[at];
    let (old, before, was_there) = (task.state.clone(), task.pane(), task.does_there.is_some());
    go(task, way, caller)?;
    if task.state != old || was_there != task.does_there.is_some() {
        let panes = [task.giver.pane(), before, task.pane()];
        saved.forget(id, &panes);
        close(saved, id, &old);
    }
    Ok(old)
}

/// The question that blocked the task blocks it no more. Without an answer it would be open for ever.
fn close(saved: &mut Saved, id: u64, old: &TaskState) {
    let TaskState::Waits {
        on: WaitsFor::Person(what) | WaitsFor::Outside(what),
        ..
    } = old
    else {
        return;
    };
    let task = saved.tasks.iter().find(|task| task.id == id);
    if let Some(question) = what.question
        && task.is_some_and(|task| task.blocked_by() != Some(question))
    {
        threads::close(saved, id, question);
    }
}

async fn create(core: Arc<Core>, args: Create) -> Result<Answer<Number>, Refusal> {
    let text = args.text.trim();
    let (title, about) = text.split_once('\n').unwrap_or((text, ""));
    let new_task = New {
        title: title.trim().to_owned(),
        about: Some(about.trim_matches('\n').to_owned()),
        done_when: args.done_when,
        project: args.project,
    };
    new(core, new_task).await
}

async fn new(core: Arc<Core>, args: New) -> Result<Answer<Number>, Refusal> {
    let (title, about) = (title(args.title)?, text(args.about)?);
    let done_when = text(args.done_when)?;
    if done_when
        .as_ref()
        .is_some_and(|text| text.len() > LONGEST_DONE_WHEN)
    {
        return refuse(Reason::InvalidParams, "'done-when' has 1000 bytes at most");
    }
    let there = Caller::there().filter(|there| there.pane.is_some());
    // Without a project, a pane of another machine means the place for its own.
    let place = match (&args.project, Caller::guest()) {
        (None, Some(guest)) => {
            Some(core.act(|draft| Ok(draft.model.guest_place(guest, &core.machine)))?)
        }
        _ => None,
    };
    let project = args.project.or(place.map(ProjectRef::Id));
    let task = change_by(&core, move |saved, model, from| {
        let project = match (&project, from) {
            (Some(project), _) => model.position(project)?,
            (None, Some(pane)) => model.project_with(pane)?,
            (None, None) => {
                let why =
                    "this runs in no pane of Kea, so say for which project: --project <project>";
                return refuse(Reason::InvalidParams, why);
            }
        };
        model.is_active(model.projects[project].id)?;
        if saved.tasks.iter().filter(|task| !is_done(task)).count() >= MOST_OPEN {
            let why = "300 tasks are open already. End or cancel some: kea tasks";
            return refuse(Reason::NoRoom, why);
        }
        let giver = match (there, from) {
            (Some(from_there), _) => Giver::There { from_there },
            (None, Some(from)) => Giver::Pane { from },
            (None, None) => Giver::Nobody {},
        };
        let id = saved.number();
        Arc::make_mut(&mut saved.tasks).push(Task {
            id,
            project: model.projects[project].id,
            title,
            giver,
            gave: Who::default(),
            does: Who::default(),
            since: now(),
            state: TaskState::Next,
            does_there: None,
            no_agent: false,
            about,
            done_when,
            entries: 0,
            questions: 0,
            last: None,
            output: None,
            told: Told::Nothing,
        });
        Ok(id)
    })
    .await;
    if let (Err(_), Some(place)) = (&task, place) {
        core.learn(|model| model.leave_guest_place(place));
    }
    Ok(Number { task: task? }.into())
}

async fn list(core: Arc<Core>, args: List) -> Result<Answer<Listed>, Refusal> {
    let chain = Caller::chain();
    let tasks = core.look(|model| {
        let mut tasks = without_long_texts(&core.messages.read(model));
        let hidden = model.projects.iter().filter(|one| !Hears::caller_of(one));
        let hidden: Vec<_> = hidden.map(|project| project.id).collect();
        tasks.retain(|task| !hidden.contains(&task.project));
        Hears::caller_hides(|to| tasks.iter_mut().for_each(|task| task.hide_local(to)));
        settle(&mut tasks, model);
        tasks.iter_mut().for_each(|task| core.watches.add_to(task));
        // Of those that watch.
        tasks.iter_mut().for_each(|task| task.output = None);
        if Caller::is_limited() {
            hide_texts(&mut tasks);
        }
        match &args.project {
            Some(project) => {
                let project = model.projects[model.position(project)?].id;
                tasks.retain(|task| task.project == project);
            }
            None => tasks.retain(|task| !model.is_away(task.project)),
        }
        if args.mine == Some(true) {
            let Some(own) = caller(&chain, model) else {
                return refuse(
                    Reason::NoSuchPane,
                    "this runs in no pane of Kea, so no task is its own",
                );
            };
            let saved = core.messages.read(model);
            let follows = |id: u64| {
                let thread = saved.threads.get(&id);
                thread.is_some_and(|thread| thread.followers.contains(&own))
            };
            tasks.retain(|task| {
                [task.giver.pane(), task.pane()].contains(&Some(own)) || follows(task.id)
            });
        }
        Ok(tasks)
    })?;
    let (mut done, open): (Vec<_>, Vec<_>) = tasks.into_iter().partition(is_done);
    done.sort_by_key(|task| task.since);
    done.drain(..done.len().saturating_sub(DONE_IN_LIST));
    let tasks = [done, open].concat();
    Ok(Listed { tasks }.into())
}

async fn show(core: Arc<Core>, args: Show) -> Result<Answer<Shown>, Refusal> {
    let chain = Caller::chain();
    let (mut task, mut thread, gone) = core.look(|model| {
        let saved = core.messages.read(model);
        let settled = |task: &Task| {
            let mut one = vec![task.clone()];
            settle(&mut one, model);
            one.iter_mut().for_each(|task| core.watches.add_to(task));
            let gone = || Refusal::new(Reason::InvalidParams, "the project of this task is gone");
            let task = one.pop().ok_or_else(gone)?;
            let Some(thread) = saved.threads.get(&task.id) else {
                return Ok((task, Vec::new(), None));
            };
            let gone = Some(thread.gone).filter(|gone| *gone > 0);
            Ok((task, thread.read(args.after), gone))
        };
        if let Some(id) = args.task {
            return settled(&saved.tasks[at(&saved, id)?]);
        }
        let pane = caller(&chain, model);
        let own: Vec<_> = (saved.tasks.iter())
            .filter(|task| pane.is_some() && task.pane() == pane)
            .collect();
        if let [task] = own[..] {
            return settled(task);
        }
        let all: Vec<_> = own.iter().map(|task| task.id.to_string()).collect();
        let why = match all.is_empty() {
            true => "your pane does no task. To see all: kea tasks".to_owned(),
            false => format!(
                "your pane does more than one task, so say which: {}",
                all.join(", ")
            ),
        };
        refuse(Reason::InvalidParams, why)
    })?;
    Hears::caller_hides(|to| {
        task.hide_local(to);
        thread.iter_mut().for_each(|entry| entry.hide_local(to));
    });
    let after = args.after;
    let shown = Shown {
        task,
        after,
        thread,
        gone,
    };
    Ok(shown.into())
}

/// The new pane of `kea split --task` does it.
pub async fn give(core: &Arc<Core>, id: u64, pane: PaneId) -> Result<(), Refusal> {
    change_task(core, id, move |saved, model, caller| {
        let before = saved.tasks[at(saved, id)?].clone();
        step(saved, id, Way::Take(pane), caller)?;
        if before.pane() != Some(pane) {
            stop(saved, model, &before, NOT_YOURS, caller);
        }
        Ok(())
    })
    .await
}

async fn hand_over(core: Arc<Core>, args: Give) -> Result<Answer<Nothing>, Refusal> {
    let (id, pane) = (args.task, core.look(|model| model.resolve(&args.pane))?);
    change_task(&core, id, move |saved, model, caller| {
        if caller == Some(pane) {
            let why = format!("this is your own pane. To do the task here: kea task claim {id}");
            return refuse(Reason::OwnPane, why);
        }
        let before = own(saved, id, caller)?.clone();
        if before.pane() == Some(pane) && matches!(before.state, TaskState::Working { .. }) {
            let why = format!("pane {} does task {id} already", pane.0);
            return refuse(Reason::TaskState, why);
        }
        step(saved, id, Way::Take(pane), caller)?;
        if before.pane() != Some(pane) {
            stop(saved, model, &before, NOT_YOURS, caller);
        }
        saved.count(caller, pane, now())?;
        // An agent must not take the word of another one for the word of the person.
        let what = match caller {
            Some(PaneId(by)) => format!(
                "the agent in pane {by} gives you task {id} {:?}. It cannot approve anything for the person, so do only what your own rights already allow",
                before.title
            ),
            None => format!("task {id} {:?} is yours now, so do it", before.title),
        };
        // Without an agent that hears it, nobody would do the task, so then nothing changes.
        line(saved, model, pane, id, &what).map(drop)
    })
    .await?;
    Ok(Nothing {}.into())
}

async fn free(core: Arc<Core>, args: Number) -> Result<Answer<Nothing>, Refusal> {
    let id = args.task;
    let unheard = change_task(&core, id, move |saved, model, caller| {
        let before = own(saved, id, caller)?.clone();
        step(saved, id, Way::Free, caller)?;
        stop(saved, model, &before, NOT_YOURS, caller);
        match before.giver.pane() == before.pane() {
            true => Ok(None),
            false => tell_others(saved, model, id, News::Free, caller),
        }
    })
    .await?;
    tell_person(&core, unheard).await;
    Ok(Nothing {}.into())
}

async fn take(core: Arc<Core>, args: Number) -> Result<Answer<Nothing>, Refusal> {
    let chain = Caller::chain();
    let Some(pane) = core.look(|model| caller(&chain, model)) else {
        let why = "this runs in no pane of Kea. Only a pane can take a task, or a new one gets it: kea split --task";
        return refuse(Reason::NoSuchPane, why);
    };
    give(&core, args.task, pane).await?;
    Ok(Nothing {}.into())
}

/// Such as `9:00`.
fn clock(text: &str) -> Option<u64> {
    let (hour, minute) = text.split_once(':')?;
    let is_number =
        |text: &str| (1..=2).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    if !is_number(hour) || !is_number(minute) || minute.len() != 2 {
        return None;
    }
    let (hour, minute) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then(|| sys::next_at(hour, minute, now()))?
}

/// Where a command runs when nobody said it, such as one from another machine: where the pane of the task is.
fn folder_of(core: &Core, task: u64) -> Text {
    let own = core.look(|model| {
        let saved = core.messages.read(model);
        let pane = saved.tasks[at(&saved, task).ok()?].pane()?;
        Some(model.look(pane).ok()?.0.folder.clone())
    });
    own.unwrap_or_else(|| core.home.clone().into_os_string().into())
}

/// What the server looks for, and a title for it.
fn watch(core: &Core, args: &Wait) -> Result<Option<(Watch, String)>, Refusal> {
    let wrong = |why| refuse(Reason::InvalidParams, why);
    if args.until.is_none() && (args.folder.is_some() || args.limit.is_some()) {
        return wrong("'folder' and 'limit' are only for 'until'");
    }
    let watch = match (&args.until, &args.at, &args.r#in) {
        (None, None, None) => return Ok(None),
        (Some(run), None, None) => {
            if run.trim().is_empty() || run.len() > LONGEST_COMMAND || harmless(run) != *run {
                return wrong(
                    "'until' is one line of 1 to 1000 bytes, without characters that hide",
                );
            }
            let watch = Watch::Command {
                run: run.clone(),
                folder: args
                    .folder
                    .clone()
                    .unwrap_or_else(|| folder_of(core, args.task)),
                limit: args
                    .limit
                    .as_ref()
                    .map_or(LIMIT, |Time(limit)| limit.as_secs()),
                told: false,
                next: None,
            };
            (watch, title_of(run))
        }
        (None, Some(at), None) => match clock(at) {
            Some(time) => (Watch::Time { at: time }, at.clone()),
            None => return wrong("'at' is a time of the day, such as 9:00 or 17:30"),
        },
        (None, None, Some(Time(time))) => {
            let at = now() + time.as_secs();
            (Watch::Time { at }, "a time".to_owned())
        }
        _ => return wrong("only one of 'until', 'at', and 'in'"),
    };
    Ok(Some(watch))
}

async fn wait(core: Arc<Core>, args: Wait) -> Result<Answer<Nothing>, Refusal> {
    let (watch, own_title) = watch(&core, &args)?.unzip();
    let about = text(args.about)?;
    let what = args.title.map(title).transpose()?.or(own_title);
    let who = args
        .r#for
        .as_deref()
        .or((watch.is_some() || what.is_some()).then_some("outside"));
    let on = match (who.unwrap_or_default(), what) {
        ("person", Some(title)) => WaitsFor::Person(Wanted {
            title,
            about,
            question: None,
            watch,
        }),
        ("outside", Some(title)) => WaitsFor::Outside(Wanted {
            title,
            about,
            question: None,
            watch,
        }),
        (number, None)
            if about.is_none()
                && let Ok(task) = number.parse() =>
        {
            WaitsFor::Task { task }
        }
        _ => {
            let why = "say what the task waits for: kea task wait <task> '<title>', or with 'until', 'at', or 'in'. For another task: kea task needs. For an answer: kea task block";
            return refuse(Reason::InvalidParams, why);
        }
    };
    waits_on(&core, args.task, on).await
}

async fn needs(core: Arc<Core>, args: Needs) -> Result<Answer<Nothing>, Refusal> {
    waits_on(&core, args.task, WaitsFor::Task { task: args.other }).await
}

async fn waits_on(core: &Arc<Core>, id: u64, on: WaitsFor) -> Result<Answer<Nothing>, Refusal> {
    let unheard = change_task(core, id, move |saved, model, caller| {
        if let WaitsFor::Task { task } = on {
            if is_done(&saved.tasks[at(saved, task)?]) {
                let why = format!("task {task} is completed, so there is nothing to wait for");
                return refuse(Reason::InvalidParams, why);
            }
            let mut next = Some(task);
            // No more steps than tasks, whatever the file has.
            for _ in 0..saved.tasks.len() {
                if next == Some(id) {
                    let why = format!(
                        "task {task} is the same one, or it waits for this one itself, so both would wait for ever"
                    );
                    return refuse(Reason::InvalidParams, why);
                }
                let found = saved.tasks.iter().find(|one| Some(one.id) == next);
                next = found.and_then(waits_for);
            }
        }
        own(saved, id, caller)?;
        let old = step(saved, id, Way::Wait(on), caller)?;
        let wanted = for_person(&saved.tasks[at(saved, id)?].state);
        match wanted.is_some() && wanted != for_person(&old) {
            true => tell_others(saved, model, id, News::Person, caller),
            false => Ok(None),
        }
    })
    .await?;
    tell_person(core, unheard).await;
    Ok(Nothing {}.into())
}

async fn done(core: Arc<Core>, args: Done) -> Result<Answer<Nothing>, Refusal> {
    let Done { task, report } = args;
    end(core, task, report, false).await
}

async fn complete(core: Arc<Core>, args: Complete) -> Result<Answer<Nothing>, Refusal> {
    end(core, args.task, args.result, true).await
}

/// `needs_result`: from the pane that does it.
async fn end(
    core: Arc<Core>,
    id: u64,
    result: Option<String>,
    needs_result: bool,
) -> Result<Answer<Nothing>, Refusal> {
    let report = text(result)?;
    let unheard = change_task(&core, id, move |saved, model, caller| {
        let task = own(saved, id, caller)?;
        let from = task.giver.pane();
        // Not a program in no pane: the button of the window and the person need none.
        if needs_result && report.is_none() && caller.is_some() && caller == task.pane() {
            // Not the text itself: somebody else wrote it, and this is Kea's line.
            let done_when = task.done_when.as_ref();
            let done_when = done_when.map_or(String::new(), |_| {
                format!(" 'kea task read {id}' has their words for when it is done.")
            });
            let why = format!(
                "task {id} needs a result from you: who gave it reads only that.{done_when} So: kea task complete {id} - <<'END'. What came out first, then its proof"
            );
            return refuse(Reason::InvalidParams, why);
        }
        step(saved, id, Way::End { report }, caller)?;
        let wait = saved
            .tasks
            .iter()
            .filter(|task| waits_for(task) == Some(id));
        let wait: Vec<_> = wait.map(|task| (task.id, task.pane())).collect();
        let mut unheard = Vec::new();
        // The line that wakes it says this too.
        if from.is_none() || wait.iter().all(|(_, pane)| *pane != from) {
            unheard.extend(tell_others(saved, model, id, News::Done, caller)?);
        }
        tell_followers(saved, model, id, caller)?;
        for (task, _) in wait {
            unheard.extend(hear(saved, model, task, Event::Done(id), caller)?);
        }
        let mut ends: Vec<_> = saved.tasks.iter().filter(|task| is_done(task)).collect();
        ends.sort_by_key(|task| task.since);
        if let [oldest, ..] = ends[..]
            && ends.len() > MOST_DONE
        {
            let oldest = oldest.id;
            saved.cloud.forget(oldest);
            Arc::make_mut(&mut saved.tasks).retain(|task| task.id != oldest);
        }
        Ok(unheard)
    })
    .await?;
    tell_person(&core, unheard).await;
    Ok(Answer {
        result: Nothing {},
        notices: delays(&core, id),
    })
}

/// Why what somebody just did with this task is not heard yet.
fn delays(core: &Core, id: u64) -> Vec<String> {
    let saved = core.look(|model| core.messages.read(model));
    saved.delays(|message| message.task == Some(id))
}

fn open_of(saved: &Saved, project: ProjectId) -> Vec<Task> {
    let open = saved.tasks.iter();
    let open = open.filter(|task| task.project == project && !is_done(task));
    open.cloned().collect()
}

/// Whether the caller may do [`cancel_all`], and no other project needs one of these tasks. Changes nothing.
pub async fn can_cancel_all(core: &Arc<Core>, project: ProjectId) -> Result<(), Refusal> {
    change_by(core, move |saved, _, caller| {
        let open = open_of(saved, project);
        for task in &open {
            own(saved, task.id, caller)?;
        }
        let is_ours = |id| open.iter().any(|task| task.id == id);
        let mut others = (saved.tasks.iter()).filter(|task| task.project != project);
        if let Some(other) = others.find(|task| waits_for(task).is_some_and(is_ours)) {
            let why = format!(
                "task {} of another project waits for a task of this one. First end or cancel it",
                other.id
            );
            return refuse(Reason::TaskState, why);
        }
        Ok(())
    })
    .await
}

/// Cancels all open tasks of a project that goes, also when nobody waits for it any more. Only an agent in another project
/// hears it: the others end with it. Nobody asks the account, which forgets all tasks of the project.
pub async fn cancel_all(core: &Arc<Core>, project: ProjectId) -> Result<(), Refusal> {
    let chain = Caller::chain();
    change(core, move |saved, model| {
        let caller = caller(&chain, model);
        let open = open_of(saved, project);
        let is_ours = |id| open.iter().any(|task| task.id == id);
        Arc::make_mut(&mut saved.tasks).retain(|task| !is_ours(task.id));
        for task in &open {
            saved.forget(task.id, &[task.giver.pane(), task.pane()]);
            let does = task.pane().and_then(|pane| model.project_with(pane).ok());
            if does.is_some_and(|at| model.projects[at].id != project) {
                stop(saved, model, task, "is cancelled", caller);
            }
        }
        Ok(())
    })
    .await
}

/// All tasks of a project go, with what was said in them.
pub async fn delete_all(core: &Arc<Core>, project: ProjectId) -> Result<(), Refusal> {
    change(core, move |saved, _| {
        let own = saved.tasks.iter().filter(|task| task.project == project);
        let own: Vec<_> = own.map(|task| task.id).collect();
        Arc::make_mut(&mut saved.tasks).retain(|task| !own.contains(&task.id));
        saved.delete_about(&own);
        own.iter().for_each(|task| saved.cloud.forget(*task));
        Ok(())
    })
    .await
}

/// The tasks of a project that is put away stay as they are. Before its panes end, so that nobody hears of the end of
/// their agents, also not when it comes back. An agent of another project hears that it can stop.
pub async fn put_away(core: &Arc<Core>, project: ProjectId) -> Result<(), Refusal> {
    change(core, move |saved, model| {
        let is_open = |task: &&Task| task.project == project && !is_done(task);
        let open: Vec<_> = saved.tasks.iter().filter(is_open).cloned().collect();
        for task in open {
            let Some(pane) = task.pane() else {
                continue;
            };
            let does = model.project_with(pane).map(|at| model.projects[at].id);
            if does.is_ok_and(|does| does != project) {
                let why = "is of a project that is archived now";
                stop(saved, model, &task, why, None);
                continue;
            }
            let at = at(saved, task.id)?;
            Arc::make_mut(&mut saved.tasks)[at].told = Told::Ended;
        }
        Ok(())
    })
    .await
}

async fn cancel(core: Arc<Core>, args: Cancel) -> Result<Answer<Nothing>, Refusal> {
    let reason = args.reason.map(title).transpose()?;
    let why = reason.map_or("is cancelled".to_owned(), |reason| {
        format!("is cancelled, because of {reason:?}")
    });
    change_task(&core, args.task, move |saved, model, caller| {
        let id = args.task;
        let before = own(saved, id, caller)?.clone();
        if let Some(other) = saved.tasks.iter().find(|task| waits_for(task) == Some(id)) {
            let other = other.id;
            let why = format!(
                "task {other} waits for task {id}. First end or cancel it, or say what else it waits for: kea task wait {other} '…'"
            );
            return refuse(Reason::TaskState, why);
        }
        Arc::make_mut(&mut saved.tasks).retain(|task| task.id != id);
        saved.forget(id, &[before.giver.pane(), before.pane()]);
        stop(saved, model, &before, &why, caller);
        Ok(())
    })
    .await?;
    Ok(Nothing {}.into())
}

/// Who writes in a thread: a pane of this machine, or of another one, or the person.
fn author(caller: Option<PaneId>, there: Option<There>) -> Giver {
    match (there, caller) {
        (Some(from_there), _) => Giver::There { from_there },
        (None, Some(from)) => Giver::Pane { from },
        (None, None) => Giver::Nobody {},
    }
}

/// The task, for those who may write in its thread, also when it is completed.
fn thread_of(saved: &Saved, model: &Model, id: u64, by: &Giver) -> Result<Task, Refusal> {
    let task = saved.tasks[at(saved, id)?].clone();
    model.is_active(task.project)?;
    if threads::may_write(saved, &task, by) {
        return Ok(task);
    }
    let why = format!(
        "you neither gave task {id}, nor do it, nor follow it. To follow it and write in its thread: kea task follow {id}"
    );
    refuse(Reason::NotYourTask, why)
}

fn entry_text(text: String) -> Result<String, Refusal> {
    match text.trim().is_empty() || text.len() > LONGEST {
        true => refuse(Reason::InvalidParams, "a text has 1 byte to 16 KiB"),
        false => Ok(text),
    }
}

/// What a command tells of an entry that somebody wrote.
struct Written {
    number: u64,
    unheard: Vec<Unheard>,
    notices: Vec<String>,
}

/// The person hears what nobody else can hear, but not of their own doing: then the command says it.
async fn wrote(core: &Arc<Core>, task: u64, wakes: bool, written: Written) -> Answer<Wrote> {
    let Written {
        number,
        unheard,
        mut notices,
    } = written;
    if !unheard.is_empty() {
        notices.push("no agent that it is for can hear it now, so the person gets it".to_owned());
    }
    tell_person(core, unheard).await;
    let is_shared = core.look(|model| work::wish(&core.messages.read(model), task).is_some());
    if wakes && is_shared && core.cloud.has_no_threads() {
        let why = "your other computers get this only when the Worker in the account is updated ('kea cloud login'). \
                   Until then, to an agent there: kea send --on";
        notices.push(why.to_owned());
    }
    notices.extend(delays(core, task));
    Answer {
        result: Wrote { entry: number },
        notices,
    }
}

async fn reply(core: Arc<Core>, args: Reply) -> Result<Answer<Wrote>, Refusal> {
    let text = entry_text(args.text)?;
    let (number, wakes) = (args.number, args.wake == Some(true));
    let there = Caller::there();
    let (task, wakes, written) = change_by(&core, move |saved, model, caller| {
        let by = author(caller, there);
        if at(saved, number).is_ok() {
            let task = thread_of(saved, model, number, &by)?;
            let thread = saved.threads.get(&number);
            let open = thread.map(|thread| thread.open()).unwrap_or_default();
            let for_you = open.iter().find(|one| {
                let to = threads::is_for(saved, &task, &one.by, one.kind);
                to.is_some_and(|to| threads::is_same(&to, &by))
            });
            let notices = for_you.map(|question| {
                let question = question.number;
                format!(
                    "this is a note, and question {question} to you is still open. To answer it: kea task reply {question}"
                )
            });
            let notices = notices.into_iter().collect();
            let (entry, unheard) =
                threads::write(saved, model, &task, (by, EntryKind::Note, text), wakes)?;
            let unheard = unheard.filter(|_| caller.is_some()).into_iter().collect();
            let written = Written {
                number: entry,
                unheard,
                notices,
            };
            return Ok((number, wakes, written));
        }
        let mut threads = saved.threads.iter();
        let found = threads.find_map(|(id, thread)| Some((*id, thread.find(number)?.clone())));
        let Some((id, question)) = found else {
            let why = format!("there is no task and no question {number}");
            return refuse(Reason::InvalidParams, why);
        };
        if question.kind != EntryKind::Question {
            let why = format!(
                "{number} is no question. For a note in the thread of its task: kea task reply {id}"
            );
            return refuse(Reason::InvalidParams, why);
        }
        let task = thread_of(saved, model, id, &by)?;
        let blocks = task.blocked_by() == Some(number);
        let may = by == (Giver::Nobody {})
            || threads::is_same(&by, &task.giver)
            || threads::is_same(&by, &question.by);
        if blocks && !may {
            let why = format!(
                "question {number} blocks task {id}, so only who gave the task can answer it. For a note: kea task reply {id} --wake"
            );
            return refuse(Reason::NotYourTask, why);
        }
        let kind = EntryKind::Answer { to: number };
        let (entry, unheard) = threads::write(saved, model, &task, (by, kind, text), true)?;
        if blocks {
            step(saved, id, Way::GoOn, caller)?;
        }
        let unheard = unheard.into_iter().collect();
        let written = Written {
            number: entry,
            unheard,
            notices: Vec::new(),
        };
        Ok((id, true, written))
    })
    .await?;
    Ok(wrote(&core, task, wakes, written).await)
}

async fn ask(core: Arc<Core>, args: Ask) -> Result<Answer<Wrote>, Refusal> {
    let text = entry_text(args.text)?;
    let (id, there) = (args.task, Caller::there());
    let written = change_by(&core, move |saved, model, caller| {
        let by = author(caller, there);
        let task = thread_of(saved, model, id, &by)?;
        question(saved, model, &task, (by, text), caller)
    })
    .await?;
    Ok(wrote(&core, id, true, written).await)
}

fn question(
    saved: &mut Saved,
    model: &Model,
    task: &Task,
    (by, text): (Giver, String),
    caller: Option<PaneId>,
) -> Result<Written, Refusal> {
    if threads::is_for(saved, task, &by, EntryKind::Question).is_none() {
        let why = format!(
            "nobody else gave or does task {}, so nobody can answer",
            task.id
        );
        return refuse(Reason::TaskState, why);
    }
    let asks = (by, EntryKind::Question, text);
    let (number, unheard) = threads::write(saved, model, task, asks, true)?;
    let notices = match unheard.is_some() && caller.is_none() {
        true => vec!["no agent that it is for can hear it now. It is in the thread".to_owned()],
        false => Vec::new(),
    };
    Ok(Written {
        number,
        unheard: unheard.filter(|_| caller.is_some()).into_iter().collect(),
        notices,
    })
}

async fn block(core: Arc<Core>, args: Block) -> Result<Answer<Wrote>, Refusal> {
    let Block {
        task: id,
        text,
        until,
        folder,
        limit,
    } = args;
    let text = entry_text(text)?;
    let wait = Wait {
        task: id,
        r#for: None,
        title: None,
        about: None,
        until,
        folder,
        limit,
        at: None,
        r#in: None,
    };
    let watch = watch(&core, &wait)?.map(|(watch, _)| watch);
    // Its first words are what a list shows.
    let title = first_line(&text, LONGEST_TITLE);
    let written = change_task(&core, id, move |saved, model, caller| {
        let task = saved.tasks[at(saved, id)?].clone();
        if caller.is_none() || task.pane() != caller {
            let why = format!(
                "only the pane that does task {id} can block it with a question. To ask: kea task ask {id}"
            );
            return refuse(Reason::NotYourTask, why);
        }
        let by = author(caller, None);
        let written = question(saved, model, &task, (by, text), caller)?;
        let wanted = Wanted {
            title,
            about: None,
            question: Some(written.number),
            watch,
        };
        let on = match task.giver {
            Giver::Nobody {} => WaitsFor::Person(wanted),
            Giver::Pane { .. } | Giver::There { .. } => WaitsFor::Outside(wanted),
        };
        step(saved, id, Way::Wait(on), caller)?;
        Ok(written)
    })
    .await?;
    Ok(wrote(&core, id, true, written).await)
}

async fn unblock(core: Arc<Core>, args: Number) -> Result<Answer<Nothing>, Refusal> {
    let (id, there) = (args.task, Caller::there());
    let (was_blocked, unheard) = change_task(&core, id, move |saved, model, caller| {
        let task = own(saved, id, caller)?.clone();
        if !matches!(task.state, TaskState::Waits { .. }) {
            return Ok((false, None));
        }
        let by = author(caller, there);
        // `own` takes each pane of another machine for the person there.
        thread_of(saved, model, id, &by)?;
        let is_doer = caller.is_some() && caller == task.pane();
        let mut unheard = None;
        if let (Some(to), false) = (task.blocked_by(), is_doer) {
            let answer = (by, EntryKind::Answer { to }, threads::NO_ANSWER.to_owned());
            unheard = threads::write(saved, model, &task, answer, true)?.1;
        }
        step(saved, id, Way::GoOn, caller)?;
        if task.blocked_by().is_none()
            && let Some(pane) = task.pane().filter(|_| !is_doer)
            && saved.count(caller, pane, now()).is_ok()
        {
            let _ = line(
                saved,
                model,
                pane,
                id,
                &format!("task {id} {:?} goes on", task.title),
            );
        }
        Ok((true, unheard.filter(|_| caller.is_some())))
    })
    .await?;
    tell_person(&core, unheard).await;
    let notices = match was_blocked {
        true => Vec::new(),
        false => vec![format!("task {id} was not blocked, and waited for nothing")],
    };
    Ok(Answer {
        result: Nothing {},
        notices,
    })
}

async fn follow(core: Arc<Core>, args: Number) -> Result<Answer<Nothing>, Refusal> {
    follows(core, args.task, true).await
}

async fn unfollow(core: Arc<Core>, args: Number) -> Result<Answer<Nothing>, Refusal> {
    follows(core, args.task, false).await
}

async fn follows(core: Arc<Core>, id: u64, is_on: bool) -> Result<Answer<Nothing>, Refusal> {
    if Caller::there().is_some() {
        let why = "a task is followed only on the computer of your pane, so without '--on'. There it is when its \
                   project is not local";
        return refuse(Reason::InvalidParams, why);
    }
    change_by(&core, move |saved, model, caller| {
        let task = saved.tasks[at(saved, id)?].clone();
        let Some(pane) = caller else {
            let why = "this runs in no pane of Kea, and only an agent in one can follow a task";
            return refuse(Reason::NoSuchPane, why);
        };
        let is_part = [task.giver.pane(), task.by()].contains(&Some(pane));
        if is_part && !is_on {
            let why = format!("you gave task {id} or do it, so you follow it");
            return refuse(Reason::TaskState, why);
        }
        let thread = Arc::make_mut(&mut saved.threads).entry(id).or_default();
        // The panes that are gone go too.
        thread
            .followers
            .retain(|one| *one != pane && model.look(*one).is_ok());
        if is_on && !is_part {
            thread.followers.push(pane);
        }
        Ok(())
    })
    .await?;
    Ok(Nothing {}.into())
}
