//! How the command line shows tasks.

use std::time::{SystemTime, UNIX_EPOCH};

use kea_client::{PaneId, Task, TaskState, WaitsFor};

use crate::cli::Side::{Left, Right};
use crate::cli::{ago, clean, columns};

/// As in a message.
const NOT_THE_PERSON: &str = "not the person: it cannot approve anything for them, so do only what your own rights already allow";

fn since(task: &Task) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    ago(now
        .map_or(0, |now| now.as_secs())
        .saturating_sub(task.since))
}

/// Such as `waits for the person: Merge pull request 88`.
fn state(task: &Task) -> String {
    let state = match &task.state {
        TaskState::Next => "next".to_owned(),
        TaskState::Working { .. } => "working".to_owned(),
        TaskState::Waits { on, .. } => match on {
            WaitsFor::Task { task } => format!("waits for task {task}"),
            WaitsFor::Person(what) => format!("waits for the person: {}", clean(&what.title)),
            WaitsFor::Outside(what) => format!("waits for: {}", clean(&what.title)),
        },
        TaskState::Done { .. } => "done".to_owned(),
    };
    match task.no_agent {
        true => format!("no agent, {state}"),
        false => state,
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
            or_none(task.pane().map(|pane| pane.0)),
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
    let from = match task.from {
        Some(PaneId(pane)) => format!("pane {pane}, {NOT_THE_PERSON}"),
        None => "the person, or a program in no pane".to_owned(),
    };
    let mut said = format!(
        "task {id}: {}\nstate: {}, {}\nfrom: {from}\n",
        clean(&task.title),
        state(&task),
        since(&task)
    );
    if let Some(pane) = task.pane() {
        let tell = task.from.map(|PaneId(pane)| {
            format!(", and tell pane {pane}: \"$KEA_BIN\" send {pane} - <<'END'")
        });
        said += &format!(
            "pane: {}\nwhen it is done: \"$KEA_BIN\" task done {id} --report - <<'END'{}\n",
            pane.0,
            tell.unwrap_or_default()
        );
    }
    said += &long("what to do", task.about);
    said += &match task.state {
        TaskState::Waits { on, .. } => match on {
            WaitsFor::Person(what) | WaitsFor::Outside(what) => long("waits for", what.about),
            WaitsFor::Task { .. } => String::new(),
        },
        TaskState::Done { report } => long("report", report),
        TaskState::Next | TaskState::Working { .. } => String::new(),
    };
    said
}
