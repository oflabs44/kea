//! Tasks: a piece of work in a project, who gave it, who does it, and why it waits. They are saved beside the
//! messages, and changed in the same way: see [`change`].

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Giver, Level, Message, MessageState, PaneId, ProjectId, Status, Task, TaskState, There, Told,
    WaitsFor, Wanted, Watch,
};
use kea_protocol::text::Text;
use serde::{Deserialize, Serialize};
use tokio::time::sleep;

use crate::cloud::work;
use crate::core::{Core, Phase};
use crate::messages::{self, Caller, LONGEST, Saved, change};
use crate::model::{Model, PaneRef, ProjectRef, Refusal, refuse};
use crate::pick::harmless;
use crate::registry::{Answer, Registry, Time, fields};
use crate::watch::Waiting;
use crate::{FarLine, NotTold, far, notify, sys};

/// Of all projects. With the longest titles, they still fit in one message with the largest state.
const MOST_OPEN: usize = 300;
const MOST_DONE: usize = 200;
/// Of a title, in characters.
const LONGEST_TITLE: usize = 100;
/// So many of those that are done are in the list.
const DONE_IN_LIST: usize = 10;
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

/// As the state has them. [`Model::shown_tasks`] is what every client gets with each change.
pub fn without_texts(tasks: &[Task]) -> Vec<Task> {
    let mut tasks = without_long_texts(tasks);
    for task in &mut tasks {
        if let TaskState::Waits { on, .. } = &mut task.state
            && let WaitsFor::Person(what) | WaitsFor::Outside(what) = on
        {
            what.watch = None;
        }
    }
    tasks
}

fn without_long_texts(tasks: &[Task]) -> Vec<Task> {
    let mut tasks = tasks.to_vec();
    for task in &mut tasks {
        (task.about, task.output) = (None, None);
        match &mut task.state {
            TaskState::Done { report, .. } => *report = None,
            TaskState::Waits { on, .. } => match on {
                WaitsFor::Person(what) | WaitsFor::Outside(what) => what.about = None,
                WaitsFor::Task { .. } => {}
            },
            TaskState::Next | TaskState::Working { .. } => {}
        }
    }
    tasks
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

/// One line of Kea about a task, for the agent in this pane.
fn line(
    saved: &mut Saved,
    model: &Model,
    to: PaneId,
    task: u64,
    what: &str,
) -> Result<u64, Refusal> {
    let more = match at(saved, task) {
        Ok(_) => format!(". More: \"$KEA_BIN\" task show {task}"),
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
        about_role: false,
        since: now(),
        state: MessageState::Waiting,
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
        Event::Done(other) => (true, format!("goes on: task {other} is done")),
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
            "is done".to_owned(),
            Some((Level::Info, "It is done.".to_owned())),
        ),
        News::Person => {
            let what = for_person(&task.state).unwrap_or_default();
            (
                format!("waits for the person: {what:?}"),
                Some((Level::Warning, format!("It waits for you: {what}"))),
            )
        }
        News::Free => {
            let card = "It is not done, and nobody does it any more.".to_owned();
            (
                "is not done, and nobody does it any more".to_owned(),
                Some((Level::Info, card)),
            )
        }
        News::Silent(Silence::Ended) => {
            let card = "It is not done, and its agent ended.".to_owned();
            (
                "is not done, and its agent ended".to_owned(),
                Some((Level::Warning, card)),
            )
        }
        News::Silent(Silence::Rests) => {
            ("still says 'working', and its agent is at its prompt. That is no error when it has work in the background".to_owned(), None)
        }
        News::Silent(Silence::Blocked) => {
            let what = "still says 'working', but its agent waits for the person";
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
        saved.owed.retain(|one| one.task != id);
        let owed = Owed {
            id: saved.number(),
            task: id,
            project,
            title,
            to,
            by,
            text: format!(
                "{what}. More: \"$KEA_BIN\" task show {id}, with --on and the machine that this is from"
            ),
            since: now(),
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
    if task.told == Told::Ended {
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
    if !is_silent || from.is_some_and(|from| saved.has_asked(pane, from, task.since)) {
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
        "your task {id} {:?} still says 'working', and you are at your prompt. Say what is so: \"$KEA_BIN\" task done {id}, or what it waits for, also when that is your own work in the background: \"$KEA_BIN\" task wait {id} --for outside --title '…'",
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
        "task.new",
        "Write down a piece of work, and print its number. To give it to a new agent: 'kea tab new \
         --name <what it is for> --task <number> -- <agent>'. Beside your pane, with 'split', only when the person \
         should watch or asks for it. Agents that change code at the same time each need a worktree of their own: \
         '--folder <path>'. Stay on the machine of the project, unless the person or the work needs another one",
        new,
    );
    all.add_wait(
        "task.list",
        "Show the tasks that are not done, and the last 10 that are",
        list,
    );
    all.add_wait(
        "task.show",
        "Show a task whole: what to do, why it waits, or the report. Without a number: the one that your pane does",
        show,
    );
    all.add_work(
        "task.take",
        "Do a task in your pane from now on: one that nobody does, one whose agent has ended, or your own that waits",
        take,
    );
    all.add_work(
        "task.wait",
        "Say what a task waits for, and end your turn. When another task is done, a time comes ('--at', '--in'), or a \
         command ends with 0 ('--until'), your task is 'working' again, and you get one line about it.\n\n\
         A pull request that was merged or closed:\n  \
         kea task wait 28 --for person --title 'Merge 88' --until 'gh pr view 88 --json state --jq .state | grep -v OPEN'\n\
         Checks that ended, well or not. 'kea task show 28' then says 'pass', 'fail pass', or so:\n  \
         kea task wait 28 --until 'gh pr checks 88 --json bucket --jq \"map(.bucket) | unique | @tsv\" | grep -v pending'\n\n\
         Without '--at', '--in', '--until', or a task, nobody wakes you: 'kea task take' goes on",
        wait,
    );
    all.add_work(
        "task.done",
        "End a task that somebody does, with a report. The pane that gave it gets one line, and a task that waits for it goes on by itself, so 'kea send' is not needed",
        done,
    );
    all.add_work(
        "task.give",
        "Give a task to an agent that runs already. It gets one line, when it is at its prompt, and does the task from now on. Only for the pane that gave the task or does it, and for the person. To a new agent: 'kea split --task'",
        hand_over,
    );
    all.add_work(
        "task.free",
        "Take a task back from the pane that does it, so that nobody does it and another one can. Its agent gets one line, and what runs in the pane goes on",
        free,
    );
    all.add_work(
        "task.cancel",
        "Take a task away that is not done, for ever. Its agent gets one line, and what runs in the pane goes on",
        cancel,
    );
}

fields! {
    struct New {
        /// In a few words: one line, 100 characters at most
        title: String,
        /// What to do, and all that one must know for it, 16 KiB at most. '-' reads it from the standard input
        about: Option<String>,
        /// The project. Without it: the one of your pane
        project: Option<ProjectRef>,
    }

    struct Number {
        /// The number of the task
        task: u64,
    }

    struct Give {
        /// The number of the task
        task: u64,
        /// The pane of the agent
        pane: PaneRef,
    }

    struct List {
        /// Only those that your pane gave or does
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
    }

    struct Shown {
        /// The task
        task: Task,
    }

    struct Wait {
        /// The number of the task
        task: u64,
        /// 'person', when they must do something, such as a merge. 'outside', for all else that nobody here does. Or the number of another task. Not needed with 'until', 'at', or 'in'. A question to the agent that gave the task is no reason to wait: 'kea send' it
        r#for: Option<String>,
        /// What must happen, in a few words. Needed for 'person' and 'outside', but not with 'until', 'at', or 'in'
        title: Option<String>,
        /// More about it. '-' reads it from the standard input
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
    // The person hears of it from the server where it happened.
    if let Some(news) = news
        && after.giver.pane().is_some()
    {
        unheard.extend(tell(saved, model, id, news, None)?);
    }
    if news == Some(News::Done) {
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

pub fn title(title: String) -> Result<String, Refusal> {
    let fits = (1..=LONGEST_TITLE).contains(&title.chars().count());
    if fits && title.trim() == title && harmless(&title) == title {
        return Ok(title);
    }
    let why = "a title is one line of 1 to 100 characters, with no space at its ends. The rest goes into 'about'";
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
            format!("and pane {pane} does it. Tell them: kea send")
        }
        None if let Some(there) = &task.does_there => {
            format!("and an agent on {} does it", there.host)
        }
        _ => format!("and nobody does it now. To do it yourself: kea task take {id}"),
    };
    let why = format!("task {id} is not yours: {gave} gave it, {how}");
    refuse(Reason::NotYourTask, why)
}

fn is_over<T>(id: u64) -> Result<T, Refusal> {
    let why = format!("task {id} is done, and stays so. For more work: kea task new");
    refuse(Reason::TaskState, why)
}

/// What somebody does with a task, but for `cancel`, which takes away each one that is not done.
enum Way {
    Take(PaneId),
    Wait(WaitsFor),
    Free,
    End { report: Option<String> },
}

/// Each way from one state to another one.
fn go(task: &mut Task, way: Way, caller: Option<PaneId>) -> Result<(), Refusal> {
    let id = task.id;
    // Each way but these two leaves the task where it is.
    let comes_here = matches!(way, Way::Take(_) | Way::Free) && task.does_there.is_some();
    let next = match (&task.state, way) {
        (TaskState::Done { .. }, _) => return is_over(id),
        (TaskState::Next, Way::Wait(_) | Way::Free | Way::End { .. }) => {
            let why = format!(
                "nobody does task {id} yet. Take it first: kea task take {id}. Or: kea task cancel {id}"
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
    }
    Ok(old)
}

async fn new(core: Arc<Core>, args: New) -> Result<Answer<Number>, Refusal> {
    let (title, about) = (title(args.title)?, text(args.about)?);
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
        if saved.tasks.iter().filter(|task| !is_done(task)).count() >= MOST_OPEN {
            let why = "300 tasks are open already. End or cancel some: kea task list";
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
            since: now(),
            state: TaskState::Next,
            does_there: None,
            no_agent: false,
            about,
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
        let mut tasks = without_long_texts(&core.messages.read(model).tasks);
        settle(&mut tasks, model);
        tasks.iter_mut().for_each(|task| core.watches.add_to(task));
        // Of those that watch.
        tasks.iter_mut().for_each(|task| task.output = None);
        if let Some(project) = &args.project {
            let project = model.projects[model.position(project)?].id;
            tasks.retain(|task| task.project == project);
        }
        if args.mine == Some(true) {
            let Some(own) = caller(&chain, model) else {
                return refuse(
                    Reason::NoSuchPane,
                    "this runs in no pane of Kea, so no task is its own",
                );
            };
            tasks.retain(|task| [task.giver.pane(), task.pane()].contains(&Some(own)));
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
    let task = core.look(|model| {
        let saved = core.messages.read(model);
        let settled = |task: &Task| {
            let mut one = vec![task.clone()];
            settle(&mut one, model);
            one.iter_mut().for_each(|task| core.watches.add_to(task));
            let gone = || Refusal::new(Reason::InvalidParams, "the project of this task is gone");
            one.pop().ok_or_else(gone)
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
            true => "your pane does no task. To see all: kea task list".to_owned(),
            false => format!(
                "your pane does more than one task, so say which: {}",
                all.join(", ")
            ),
        };
        refuse(Reason::InvalidParams, why)
    })?;
    Ok(Shown { task }.into())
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
            let why = format!("this is your own pane. To do the task here: kea task take {id}");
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
            let most = LONGEST_TITLE - 1;
            let title = match run.trim().char_indices().nth(most) {
                Some((end, _)) => format!("{}…", &run.trim()[..end]),
                None => run.trim().to_owned(),
            };
            (watch, title)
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
        .or(watch.is_some().then_some("outside"));
    let on = match (who.unwrap_or_default(), what) {
        ("person", Some(title)) => WaitsFor::Person(Wanted {
            title,
            about,
            watch,
        }),
        ("outside", Some(title)) => WaitsFor::Outside(Wanted {
            title,
            about,
            watch,
        }),
        (number, None)
            if about.is_none()
                && let Ok(task) = number.parse() =>
        {
            WaitsFor::Task { task }
        }
        _ => {
            let why = "'for' is 'person' or 'outside', each with a 'title', or only the number of another task. Or give 'until', 'at', or 'in'";
            return refuse(Reason::InvalidParams, why);
        }
    };
    let unheard = change_task(&core, args.task, move |saved, model, caller| {
        if let WaitsFor::Task { task } = on {
            if is_done(&saved.tasks[at(saved, task)?]) {
                let why = format!("task {task} is done, so there is nothing to wait for");
                return refuse(Reason::InvalidParams, why);
            }
            let mut next = Some(task);
            // No more steps than tasks, whatever the file has.
            for _ in 0..saved.tasks.len() {
                if next == Some(args.task) {
                    let why = format!(
                        "task {task} is the same one, or it waits for this one itself, so both would wait for ever"
                    );
                    return refuse(Reason::InvalidParams, why);
                }
                let found = saved.tasks.iter().find(|one| Some(one.id) == next);
                next = found.and_then(waits_for);
            }
        }
        own(saved, args.task, caller)?;
        let old = step(saved, args.task, Way::Wait(on), caller)?;
        let wanted = for_person(&saved.tasks[at(saved, args.task)?].state);
        match wanted.is_some() && wanted != for_person(&old) {
            true => tell_others(saved, model, args.task, News::Person, caller),
            false => Ok(None),
        }
    })
    .await?;
    tell_person(&core, unheard).await;
    Ok(Nothing {}.into())
}

async fn done(core: Arc<Core>, args: Done) -> Result<Answer<Nothing>, Refusal> {
    let report = text(args.report)?;
    let unheard = change_task(&core, args.task, move |saved, model, caller| {
        let from = own(saved, args.task, caller)?.giver.pane();
        step(saved, args.task, Way::End { report }, caller)?;
        let wait = saved
            .tasks
            .iter()
            .filter(|task| waits_for(task) == Some(args.task));
        let wait: Vec<_> = wait.map(|task| (task.id, task.pane())).collect();
        let mut unheard = Vec::new();
        // The line that wakes it says this too.
        if from.is_none() || wait.iter().all(|(_, pane)| *pane != from) {
            unheard.extend(tell_others(saved, model, args.task, News::Done, caller)?);
        }
        for (task, _) in wait {
            unheard.extend(hear(saved, model, task, Event::Done(args.task), caller)?);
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
    Ok(Nothing {}.into())
}

/// The open tasks of a project, when all of them can be cancelled.
fn open_of(
    saved: &mut Saved,
    project: ProjectId,
    caller: Option<PaneId>,
) -> Result<Vec<Task>, Refusal> {
    let open = saved.tasks.iter();
    let open = open.filter(|task| task.project == project && !is_done(task));
    let open: Vec<_> = open.cloned().collect();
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
    Ok(open)
}

/// Whether [`cancel_all`] would do it. Changes nothing.
pub async fn can_cancel_all(core: &Arc<Core>, project: ProjectId) -> Result<(), Refusal> {
    change_by(core, move |saved, _, caller| {
        open_of(saved, project, caller).map(drop)
    })
    .await
}

/// Cancels all open tasks of a project that goes. Only an agent in another project hears it: the others end with it.
pub async fn cancel_all(core: &Arc<Core>, project: ProjectId) -> Result<(), Refusal> {
    let wishes = change_by(core, move |saved, model, caller| {
        let open = open_of(saved, project, caller)?;
        let is_ours = |id| open.iter().any(|task| task.id == id);
        Arc::make_mut(&mut saved.tasks).retain(|task| !is_ours(task.id));
        let mut wishes = Vec::new();
        for task in &open {
            saved.forget(task.id, &[task.giver.pane(), task.pane()]);
            let does = task.pane().and_then(|pane| model.project_with(pane).ok());
            if does.is_some_and(|at| model.projects[at].id != project) {
                stop(saved, model, task, "is cancelled", caller);
            }
            wishes.extend(work::wish(saved, task.id));
        }
        Ok(wishes)
    })
    .await?;
    for wish in wishes {
        // When another computer was first, the task goes there with the project.
        let _ = work::counts(core, wish).await;
    }
    Ok(())
}

async fn cancel(core: Arc<Core>, args: Number) -> Result<Answer<Nothing>, Refusal> {
    change_task(&core, args.task, move |saved, model, caller| {
        let id = args.task;
        let before = own(saved, id, caller)?.clone();
        if let Some(other) = saved.tasks.iter().find(|task| waits_for(task) == Some(id)) {
            let other = other.id;
            let why = format!(
                "task {other} waits for task {id}. First end or cancel it, or say what else it waits for: kea task wait {other}"
            );
            return refuse(Reason::TaskState, why);
        }
        Arc::make_mut(&mut saved.tasks).retain(|task| task.id != id);
        saved.forget(id, &[before.giver.pane(), before.pane()]);
        stop(saved, model, &before, "is cancelled", caller);
        Ok(())
    })
    .await?;
    Ok(Nothing {}.into())
}
