//! Tasks: a piece of work in a project, who gave it, who does it, and why it waits. They are saved beside the
//! messages, and changed in the same way: see [`change`].

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use kea_protocol::client::Kind;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{PaneId, Task, TaskState, WaitsFor, Wanted};
use serde_json::Value;

use crate::core::Core;
use crate::messages::{Caller, LONGEST, Saved, change};
use crate::model::{Model, ProjectRef, Refusal, refuse};
use crate::pick::harmless;
use crate::registry::{Answer, Argument, Registry, fields};
use crate::sys;

/// Of all projects. With the longest titles, they still fit in one message with the largest state.
const MOST_OPEN: usize = 300;
const MOST_DONE: usize = 200;
/// Of a title, in characters.
const LONGEST_TITLE: usize = 100;
/// So many of those that are done are in the list.
const DONE_IN_LIST: usize = 10;

/// The pane that does it, or did when its program ended.
fn doer(task: &Task) -> Option<PaneId> {
    match task.state {
        TaskState::Working { pane } | TaskState::Waits { pane, .. } => Some(pane),
        TaskState::Next | TaskState::Done { .. } => None,
    }
}

fn is_done(task: &Task) -> bool {
    matches!(task.state, TaskState::Done { .. })
}

/// What the end of a pane or of a project means for its tasks.
pub fn settle(tasks: &mut Vec<Task>, model: &Model) {
    tasks.retain(|task| model.projects.iter().any(|own| own.id == task.project));
    for task in tasks {
        task.no_agent = doer(task).is_some_and(|pane| model.program_in(pane).is_none());
    }
}

/// As every client gets them with each change.
pub fn without_texts(tasks: &[Task]) -> Vec<Task> {
    let mut tasks = tasks.to_vec();
    for task in &mut tasks {
        task.about = None;
        match &mut task.state {
            TaskState::Done { report } => *report = None,
            TaskState::Waits { on, .. } => match on {
                WaitsFor::Person(what) | WaitsFor::Outside { what, .. } => what.about = None,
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
        tasks
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "task.new",
        "Write down a piece of work, and print its number. To give it to a new agent: 'kea split --task <number> -- \
         <agent>'",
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
        "Say what a task waits for, and end your turn. Nobody wakes you yet when it is there. To go on: 'kea task take'",
        wait,
    );
    all.add_work(
        "task.done",
        "End a task that somebody does, with a report for the pane that gave it. Nobody tells it yet, so do that with 'kea send'",
        done,
    );
    all.add_work(
        "task.cancel",
        "Take a task away that is not done, for ever. What runs in its pane goes on",
        cancel,
    );
}

/// What a task waits for, as one word.
enum For {
    Task(u64),
    Person,
    Outside,
}

impl Argument for For {
    const WRONG: &str = "is not 'person', 'outside', or the number of a task";

    fn kind() -> Kind {
        Kind::Text
    }

    fn read(value: Value) -> Option<For> {
        match value.as_str() {
            Some("person") => Some(For::Person),
            Some("outside") => Some(For::Outside),
            Some(number) => number.parse().ok().map(For::Task),
            None => value.as_u64().map(For::Task),
        }
    }

    fn write(self) -> Value {
        match self {
            For::Task(id) => id.into(),
            For::Person => "person".into(),
            For::Outside => "outside".into(),
        }
    }
}

/// A moment that comes, in seconds since 1970.
struct Moment(u64);

impl Argument for Moment {
    const WRONG: &str = "is not a time that comes, such as '2026-12-28 09:00', on the clock of the server's machine";

    fn kind() -> Kind {
        Kind::Text
    }

    fn read(value: Value) -> Option<Moment> {
        let numbers = value.as_str()?.split(|c: char| !c.is_ascii_digit());
        let numbers: Option<Vec<i32>> = numbers.map(|number| number.parse().ok()).collect();
        let at = sys::from_local_time(numbers?.try_into().ok()?)?;
        (at > now()).then_some(Moment(at))
    }

    fn write(self) -> Value {
        self.0.into()
    }
}

fields! {
    struct New {
        /// In a few words: one line, 100 characters at most
        title: String,
        /// What to do, and all that one must know for it, 64 KiB at most. '-' reads it from the standard input
        about: Option<String>,
        /// The project. Without it: the one of your pane
        project: Option<ProjectRef>,
    }

    struct Number {
        /// The number of the task
        task: u64,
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
        /// 'person', when they must do something, such as a merge. 'outside', for all else that nobody here does. Or the number of another task. A question to the agent that gave the task is no reason to wait: 'kea send' it
        r#for: For,
        /// What must happen, in a few words. Needed for 'person' and 'outside'
        title: Option<String>,
        /// More about it. '-' reads it from the standard input
        about: Option<String>,
        /// Only for 'outside': when to look again, such as '2026-12-28 09:00'
        until: Option<Moment>,
    }

    struct Done {
        /// The number of the task
        task: u64,
        /// What came out, and what is open, 64 KiB at most. '-' reads it from the standard input
        report: Option<String>,
    }

    struct Nothing {}
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

/// `None`: the person at the window, or a program in no pane.
fn caller(chain: &[u32], model: &Model) -> Option<PaneId> {
    chain.iter().find_map(|id| model.pane_of_process(*id))
}

fn title(title: String) -> Result<String, Refusal> {
    let length = title.chars().count();
    match (1..=LONGEST_TITLE).contains(&length)
        && title.trim() == title
        && harmless(&title) == title
    {
        true => Ok(title),
        false => refuse(
            Reason::InvalidParams,
            "a title is one line of 1 to 100 characters, with no space at its ends. The rest goes into 'about'",
        ),
    }
}

fn text(text: Option<String>) -> Result<Option<String>, Refusal> {
    match text {
        Some(text) if text.len() > LONGEST => {
            refuse(Reason::InvalidParams, "a text has 64 KiB at most")
        }
        text => Ok(text.filter(|text| !text.trim().is_empty())),
    }
}

fn at(saved: &Saved, id: u64) -> Result<usize, Refusal> {
    let found = saved.tasks.iter().position(|task| task.id == id);
    let gone = || Refusal::new(Reason::InvalidParams, format!("there is no task {id}"));
    found.ok_or_else(gone)
}

/// The task, for the pane that gave it, the one that does it, and the person. This stops mistakes. It stops nobody who
/// wants to cheat: all of them run as the same user.
fn own(saved: &mut Saved, id: u64, caller: Option<PaneId>) -> Result<&mut Task, Refusal> {
    let at = at(saved, id)?;
    let task = &mut saved.tasks[at];
    if is_done(task) {
        return is_over(id);
    }
    if caller.is_none() || caller == task.from || caller == doer(task) {
        return Ok(task);
    }
    let gave = task.from.map_or("the person".to_owned(), |PaneId(pane)| {
        format!("pane {pane}")
    });
    let why = match doer(task) {
        Some(PaneId(pane)) if !task.no_agent => {
            format!(
                "task {id} is not yours: {gave} gave it, and pane {pane} does it. Tell them: kea send"
            )
        }
        _ => {
            format!("task {id} is not yours: {gave} gave it. To do it yourself: kea task take {id}")
        }
    };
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
    End { report: Option<String> },
}

/// Each way from one state to another one.
fn go(task: &mut Task, way: Way, caller: Option<PaneId>) -> Result<(), Refusal> {
    let id = task.id;
    let next = match (&task.state, way) {
        (TaskState::Done { .. }, _) => return is_over(id),
        (TaskState::Next, Way::Wait(_) | Way::End { .. }) => {
            let why = format!(
                "nobody does task {id} yet. Take it first: kea task take {id}. Or: kea task cancel {id}"
            );
            return refuse(Reason::TaskState, why);
        }
        (TaskState::Working { pane: old } | TaskState::Waits { pane: old, .. }, Way::Take(new))
            if *old != new && caller != Some(*old) && !task.no_agent =>
        {
            let PaneId(old) = old;
            let why = format!(
                "pane {old} does task {id}, and its program runs. When that has ended, another pane can take the task: kea pane end {old}"
            );
            return refuse(Reason::TaskState, why);
        }
        (_, Way::Take(pane)) => TaskState::Working { pane },
        (TaskState::Working { pane } | TaskState::Waits { pane, .. }, Way::Wait(on)) => {
            TaskState::Waits { pane: *pane, on }
        }
        (TaskState::Working { .. } | TaskState::Waits { .. }, Way::End { report }) => {
            TaskState::Done { report }
        }
    };
    if task.state != next {
        (task.state, task.since) = (next, now());
    }
    Ok(())
}

async fn new(core: Arc<Core>, args: New) -> Result<Answer<Number>, Refusal> {
    let (title, about, chain) = (title(args.title)?, text(args.about)?, Caller::chain());
    let task = change(&core, move |saved, model| {
        let from = caller(&chain, model);
        let project = match (&args.project, from) {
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
        let id = saved.next;
        saved.next += 1;
        saved.tasks.push(Task {
            id,
            project: model.projects[project].id,
            title,
            from,
            since: now(),
            state: TaskState::Next,
            no_agent: false,
            about,
        });
        Ok(id)
    })
    .await?;
    Ok(Number { task }.into())
}

async fn list(core: Arc<Core>, args: List) -> Result<Answer<Listed>, Refusal> {
    let chain = Caller::chain();
    let tasks = core.look(|model| {
        let mut tasks = model.shown_tasks();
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
            tasks.retain(|task| [task.from, doer(task)].contains(&Some(own)));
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
        if let Some(id) = args.task {
            return at(&saved, id).map(|at| saved.tasks[at].clone());
        }
        let pane = caller(&chain, model);
        let mut own: Vec<_> = (saved.tasks.into_iter())
            .filter(|task| pane.is_some() && doer(task) == pane)
            .collect();
        match own.len() {
            1 => Ok(own.remove(0)),
            0 => refuse(
                Reason::InvalidParams,
                "your pane does no task. To see all: kea task list",
            ),
            _ => {
                let all: Vec<_> = own.iter().map(|task| task.id.to_string()).collect();
                let why = format!(
                    "your pane does more than one task, so say which: {}",
                    all.join(", ")
                );
                refuse(Reason::InvalidParams, why)
            }
        }
    })?;
    Ok(Shown { task }.into())
}

/// The new pane of `kea split --task` does it.
pub async fn give(core: &Arc<Core>, id: u64, pane: PaneId) -> Result<(), Refusal> {
    let chain = Caller::chain();
    change(core, move |saved, model| {
        let at = at(saved, id)?;
        go(&mut saved.tasks[at], Way::Take(pane), caller(&chain, model))
    })
    .await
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

async fn wait(core: Arc<Core>, args: Wait) -> Result<Answer<Nothing>, Refusal> {
    let about = text(args.about)?;
    let on = match (args.r#for, args.title, about, args.until) {
        (For::Task(task), None, None, None) => WaitsFor::Task { task },
        (For::Person, Some(name), about, None) => {
            let title = title(name)?;
            WaitsFor::Person(Wanted { title, about })
        }
        (For::Outside, Some(name), about, until) => {
            let title = title(name)?;
            let (what, until) = (Wanted { title, about }, until.map(|Moment(at)| at));
            WaitsFor::Outside { what, until }
        }
        _ => {
            let why = "'person' and 'outside' need a 'title', another task has none, and only 'outside' has 'until'";
            return refuse(Reason::InvalidParams, why);
        }
    };
    let chain = Caller::chain();
    change(&core, move |saved, model| {
        if let WaitsFor::Task { task } = on {
            let other = &saved.tasks[at(saved, task)?];
            if task == args.task || is_done(other) {
                let why = format!(
                    "task {task} is the same one, or it is done, so there is nothing to wait for"
                );
                return refuse(Reason::InvalidParams, why);
            }
        }
        let caller = caller(&chain, model);
        go(own(saved, args.task, caller)?, Way::Wait(on), caller)
    })
    .await?;
    Ok(Nothing {}.into())
}

async fn done(core: Arc<Core>, args: Done) -> Result<Answer<Nothing>, Refusal> {
    let (report, chain) = (text(args.report)?, Caller::chain());
    change(&core, move |saved, model| {
        let caller = caller(&chain, model);
        go(own(saved, args.task, caller)?, Way::End { report }, caller)?;
        while saved.tasks.iter().filter(|task| is_done(task)).count() > MOST_DONE {
            let done = saved
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, task)| is_done(task));
            let oldest = done.min_by_key(|(_, task)| task.since);
            saved.tasks.remove(oldest.expect("there are some").0);
        }
        Ok(())
    })
    .await?;
    Ok(Nothing {}.into())
}

async fn cancel(core: Arc<Core>, args: Number) -> Result<Answer<Nothing>, Refusal> {
    let chain = Caller::chain();
    change(&core, move |saved, model| {
        let id = args.task;
        own(saved, id, caller(&chain, model))?;
        saved.tasks.retain(|task| task.id != id);
        Ok(())
    })
    .await?;
    Ok(Nothing {}.into())
}
