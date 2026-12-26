//! Tasks: a piece of work in a project, who gave it, who does it, and why it waits. They are saved beside the
//! messages, and changed in the same way: see [`change`].

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use kea_protocol::rpc::Reason;
use kea_protocol::state::{PaneId, Task, TaskState, WaitsFor, Wanted};

use crate::core::Core;
use crate::messages::{Caller, LONGEST, Saved, change};
use crate::model::{Model, ProjectRef, Refusal, refuse};
use crate::pick::harmless;
use crate::registry::{Answer, Registry, fields};

/// Of all projects. With the longest titles, they still fit in one message with the largest state.
const MOST_OPEN: usize = 300;
const MOST_DONE: usize = 200;
/// Of a title, in characters.
const LONGEST_TITLE: usize = 100;
/// So many of those that are done are in the list.
const DONE_IN_LIST: usize = 10;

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
    matches!(task.state, TaskState::Done { .. })
}

/// What the end of a pane or of a project means for its tasks.
pub fn settle(tasks: &mut Vec<Task>, model: &Model) {
    tasks.retain(|task| model.projects.iter().any(|own| own.id == task.project));
    for task in tasks {
        task.no_agent = task
            .pane()
            .is_some_and(|pane| model.program_in(pane).is_none());
    }
}

/// As every client gets them with each change.
pub fn without_texts(tasks: &[Task]) -> Vec<Task> {
    let mut tasks = tasks.to_vec();
    for task in &mut tasks {
        task.about = None;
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
        r#for: String,
        /// What must happen, in a few words. Needed for 'person' and 'outside'
        title: Option<String>,
        /// More about it. '-' reads it from the standard input
        about: Option<String>,
    }

    struct Done {
        /// The number of the task
        task: u64,
        /// What came out, and what is open, 16 KiB at most. '-' reads it from the standard input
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

/// [`change`], with who calls.
async fn change_by<R: Send + 'static>(
    core: &Arc<Core>,
    by: impl FnOnce(&mut Saved, &Model, Option<PaneId>) -> Result<R, Refusal> + Send + 'static,
) -> Result<R, Refusal> {
    let chain = Caller::chain();
    change(core, move |saved, model| {
        settle(Arc::make_mut(&mut saved.tasks), model);
        by(saved, model, caller(&chain, model))
    })
    .await
}

fn title(title: String) -> Result<String, Refusal> {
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
    caller.is_none() || caller == task.from || caller == task.pane()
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
    let gave = task
        .from
        .map_or("the person".to_owned(), |pane| format!("pane {}", pane.0));
    let how = match task.pane() {
        Some(PaneId(pane)) if !task.no_agent => {
            format!("and pane {pane} does it. Tell them: kea send")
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
            if *old != new && !is_of(task, caller) && !task.no_agent =>
        {
            let PaneId(old) = old;
            let why = format!(
                "pane {old} does task {id}, and its program runs. Only that pane, the one that gave the task, and the person can give it away: kea split --task {id}"
            );
            return refuse(Reason::TaskState, why);
        }
        (_, Way::Take(pane)) => TaskState::Working { pane },
        (TaskState::Working { pane } | TaskState::Waits { pane, .. }, Way::Wait(on)) => {
            TaskState::Waits { pane: *pane, on }
        }
        (TaskState::Working { pane } | TaskState::Waits { pane, .. }, Way::End { report }) => {
            let pane = Some(*pane);
            TaskState::Done { pane, report }
        }
    };
    if task.state != next {
        (task.state, task.since) = (next, now());
    }
    Ok(())
}

async fn new(core: Arc<Core>, args: New) -> Result<Answer<Number>, Refusal> {
    let (title, about) = (title(args.title)?, text(args.about)?);
    let task = change_by(&core, move |saved, model, from| {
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
        Arc::make_mut(&mut saved.tasks).push(Task {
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
            tasks.retain(|task| [task.from, task.pane()].contains(&Some(own)));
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
    change_by(core, move |saved, _, caller| {
        let at = at(saved, id)?;
        go(
            &mut Arc::make_mut(&mut saved.tasks)[at],
            Way::Take(pane),
            caller,
        )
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
    let what = args.title.map(title).transpose()?;
    let on = match (&*args.r#for, what) {
        ("person", Some(title)) => WaitsFor::Person(Wanted { title, about }),
        ("outside", Some(title)) => WaitsFor::Outside(Wanted { title, about }),
        (number, None)
            if about.is_none()
                && let Ok(task) = number.parse() =>
        {
            WaitsFor::Task { task }
        }
        _ => {
            let why = "'for' is 'person' or 'outside', each with a 'title', or only the number of another task";
            return refuse(Reason::InvalidParams, why);
        }
    };
    change_by(&core, move |saved, _, caller| {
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
        go(own(saved, args.task, caller)?, Way::Wait(on), caller)
    })
    .await?;
    Ok(Nothing {}.into())
}

async fn done(core: Arc<Core>, args: Done) -> Result<Answer<Nothing>, Refusal> {
    let report = text(args.report)?;
    change_by(&core, move |saved, _, caller| {
        go(own(saved, args.task, caller)?, Way::End { report }, caller)?;
        let mut ends: Vec<_> = saved.tasks.iter().filter(|task| is_done(task)).collect();
        ends.sort_by_key(|task| task.since);
        if let [oldest, ..] = ends[..]
            && ends.len() > MOST_DONE
        {
            let oldest = oldest.id;
            Arc::make_mut(&mut saved.tasks).retain(|task| task.id != oldest);
        }
        Ok(())
    })
    .await?;
    Ok(Nothing {}.into())
}

async fn cancel(core: Arc<Core>, args: Number) -> Result<Answer<Nothing>, Refusal> {
    change_by(&core, move |saved, _, caller| {
        let id = args.task;
        own(saved, id, caller)?;
        if let Some(other) = saved.tasks.iter().find(|task| waits_for(task) == Some(id)) {
            let other = other.id;
            let why = format!(
                "task {other} waits for task {id}. First end or cancel it, or say what else it waits for: kea task wait {other}"
            );
            return refuse(Reason::TaskState, why);
        }
        Arc::make_mut(&mut saved.tasks).retain(|task| task.id != id);
        Ok(())
    })
    .await?;
    Ok(Nothing {}.into())
}
