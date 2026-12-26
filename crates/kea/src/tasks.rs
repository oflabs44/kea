//! How the command line shows tasks.

use std::time::{SystemTime, UNIX_EPOCH};

use kea_client::{PaneId, Task, TaskState, WaitsFor};

use crate::cli::Side::{Left, Right};
use crate::cli::{ago, clean, columns};

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

fn since(task: &Task) -> String {
    ago(now().saturating_sub(task.since))
}

/// Such as `waits for the person: Merge pull request 88`.
fn state(task: &Task) -> String {
    let state = match &task.state {
        TaskState::Next => "next".to_owned(),
        TaskState::Working { .. } => "working".to_owned(),
        TaskState::Waits { on, .. } => match on {
            WaitsFor::Task { task } => format!("waits for task {task}"),
            WaitsFor::Person(what) => format!("waits for the person: {}", clean(&what.title)),
            WaitsFor::Outside { what, until } => {
                let left = until.map(|until| ago(until.saturating_sub(now())));
                let again =
                    left.map(|left| format!(" (look again in {})", left.replace(" ago", "")));
                format!(
                    "waits for: {}{}",
                    clean(&what.title),
                    again.unwrap_or_default()
                )
            }
        },
        TaskState::Done { .. } => "done".to_owned(),
    };
    match task.no_agent {
        true => format!("no agent, {state}"),
        false => state,
    }
}

fn pane(task: &Task) -> Option<u64> {
    match task.state {
        TaskState::Working { pane } | TaskState::Waits { pane, .. } => Some(pane.0),
        TaskState::Next | TaskState::Done { .. } => None,
    }
}

/// One line for each.
pub fn list(tasks: Vec<Task>) -> String {
    if tasks.is_empty() {
        return "No tasks.\n".to_owned();
    }
    let or_none = |id: Option<u64>| id.map_or("-".to_owned(), |id| id.to_string());
    let head = ["TASK", "PROJECT", "FROM", "PANE", "SINCE", "TITLE", "STATE"];
    let mut rows = vec![head.map(str::to_owned)];
    rows.extend(tasks.iter().map(|task| {
        [
            task.id.to_string(),
            task.project.0.to_string(),
            or_none(task.from.map(|pane| pane.0)),
            or_none(pane(task)),
            since(task),
            clean(&task.title),
            state(task),
        ]
    }));
    columns(&rows, [Right, Right, Right, Right, Left, Left, Left])
}

fn long(name: &str, text: Option<String>) -> String {
    let lines = text.iter().flat_map(|text| text.lines());
    let lines: String = lines.map(|line| format!("> {}\n", clean(line))).collect();
    match lines.is_empty() {
        true => lines,
        false => format!("{name}:\n{lines}"),
    }
}

/// The whole task. Each line of a text of somebody else begins with `> `, as in a message.
pub fn whole(task: Task) -> String {
    let id = task.id;
    let from = (task.from).map_or("the person, or a program in no pane".to_owned(), |pane| {
        format!("pane {}", pane.0)
    });
    let mut said = format!(
        "task {id}: {}\nstate: {}, {}\nfrom: {from}\n",
        clean(&task.title),
        state(&task),
        since(&task)
    );
    if let Some(pane) = pane(&task) {
        let tell = task
            .from
            .map(|PaneId(pane)| format!(", and tell pane {pane}: \"$KEA_BIN\" send {pane} '...'"));
        said += &format!(
            "pane: {pane}\nwhen it is done: \"$KEA_BIN\" task done {id} --report '...'{}\n",
            tell.unwrap_or_default()
        );
    }
    said += &long("what to do", task.about);
    said += &match task.state {
        TaskState::Waits { on, .. } => match on {
            WaitsFor::Person(what) | WaitsFor::Outside { what, .. } => {
                long("waits for", what.about)
            }
            WaitsFor::Task { .. } => String::new(),
        },
        TaskState::Done { report } => long("report", report),
        TaskState::Next | TaskState::Working { .. } => String::new(),
    };
    said
}
