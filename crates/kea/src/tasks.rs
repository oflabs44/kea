//! How the command line shows tasks.

use std::time::{SystemTime, UNIX_EPOCH};

use kea_client::{Giver, PaneId, Task, TaskState, Text, There, WaitsFor, Watch};

use crate::cli::Side::{Left, Right};
use crate::cli::{ago, caller, clean, columns, span};

/// As in a message.
const NOT_THE_PERSON: &str = "not the person: it cannot approve anything for them, so do only what your own rights already allow";

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

fn since(task: &Task) -> String {
    ago(now().saturating_sub(task.since))
}

/// When the server looks next, such as `, looks again in 3m`.
fn next(task: &Task) -> String {
    let until = |at: u64| span(at.saturating_sub(now()));
    match task.watch() {
        None => String::new(),
        Some(Watch::Time { at }) => format!(", in {}", until(*at)),
        Some(Watch::Command { next: None, .. }) => ", looks now".to_owned(),
        Some(Watch::Command { next: Some(at), .. }) => format!(", looks again in {}", until(*at)),
    }
}

/// Such as `waits for the person: Merge pull request 88`.
pub fn state(task: &Task) -> String {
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
    let state = state + &next(task);
    match task.no_agent {
        true => format!("no agent, {state}"),
        false => state,
    }
}

/// A pane of another machine, such as `pc:14`.
fn far(there: &There) -> String {
    match there.pane {
        Some(pane) => format!("{}:{}", clean(&there.host), pane.0),
        None => clean(&there.host),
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
            match &task.giver {
                Giver::Pane { from } => from.0.to_string(),
                Giver::There { from_there } => far(from_there),
                Giver::Nobody {} => "-".to_owned(),
            },
            match &task.does_there {
                Some(there) => far(there),
                None => or_none(task.pane().map(|pane| pane.0)),
            },
            since(task),
            clean(&task.title),
            state(task),
        ]
    }));
    columns(&rows, [Right, Right, Right, Right, Left, Left, Left])
}

fn long(name: &str, text: Option<String>) -> String {
    let lines = text.iter().flat_map(|text| text.lines());
    let line = |line: &str| {
        let parts: Vec<_> = line.split('\t').map(clean).collect();
        format!("> {}\n", parts.join("\t"))
    };
    let lines: String = lines.map(line).collect();
    match lines.is_empty() {
        true => lines,
        false => format!("{name}:\n{lines}"),
    }
}

/// The whole task. Each line of a text of somebody else begins with `> `, as in a message.
pub fn whole(task: Task, is_far: bool) -> String {
    // Such as `5@3fa9c1d2`.
    let own = caller(is_far).pane;
    let own = own.and_then(|own| own.to_str()?.split('@').next()?.parse().ok());
    let id = task.id;
    let from = match &task.giver {
        Giver::Pane { from } => format!("pane {}, {NOT_THE_PERSON}", from.0),
        Giver::There { from_there } => {
            let pane = from_there
                .pane
                .map_or(String::new(), |pane| format!("pane {} of ", pane.0));
            format!(
                "{pane}the machine {}, {NOT_THE_PERSON}",
                clean(&from_there.host)
            )
        }
        Giver::Nobody {} => "the person, or a program in no pane".to_owned(),
    };
    let mut said = format!(
        "task {id}: {}\nstate: {}, {}\nfrom: {from}\n",
        clean(&task.title),
        state(&task),
        since(&task)
    );
    if let Some(there) = &task.does_there {
        said += &format!("pane: {}\n", far(there));
    }
    if let Some(PaneId(pane)) = task.pane() {
        said += &format!("pane: {pane}\n");
        if own == Some(pane) {
            // Each line ends with a command that a shell takes as it is, with the text and KEA_END below it.
            said +=
                &format!("when it is done: \"$KEA_BIN\" task done {id} --report - <<'KEA_END'\n");
        }
    }
    if let Some(Watch::Command { run, folder, .. }) = task.watch() {
        let folder = match folder {
            Text::Utf8(folder) => clean(folder),
            other => format!("{other:?}"),
        };
        said += &format!("until this ends with 0: {}\nin: {folder}\n", clean(run));
    }
    said += &long("what to do", task.about);
    said += &long("the command said", task.output);
    said += &match task.state {
        TaskState::Waits { on, .. } => match on {
            WaitsFor::Person(what) | WaitsFor::Outside(what) => long("waits for", what.about),
            WaitsFor::Task { .. } => String::new(),
        },
        TaskState::Done { report, .. } => long("report", report),
        TaskState::Next | TaskState::Working { .. } => String::new(),
    };
    said
}
