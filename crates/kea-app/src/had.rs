//! What another machine had when it was last connected, in a file for each one. So a new window has its rows too, also
//! while that machine is away.
//!
//! The file has names, the order, and the kinds of agents. It has no path, no command, no title of a task, and nothing
//! of a screen.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use kea_client::{
    Content, Layout, MachineId, Pane, PaneStatus, Profile, Project, Task, TaskState, Text,
    WaitsFor, Wanted,
};
use serde::{Deserialize, Serialize};

use crate::footer;
use crate::link::Work;

#[derive(Serialize, Deserialize)]
struct Saved {
    /// In seconds since 1970.
    seen: u64,
    #[serde(flatten)]
    had: Had,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Had {
    projects: Vec<Project>,
    statuses: Vec<PaneStatus>,
    /// They say who works for whom.
    tasks: Vec<Task>,
}

/// The file of one machine.
pub struct File {
    path: PathBuf,
    machine: MachineId,
    /// What is in it, as far as this window knows.
    last: Option<Had>,
}

/// The folder with these files.
pub fn folder(profile: &Profile) -> Result<PathBuf, String> {
    Ok(profile.folder()?.join("had"))
}

/// Takes away the files of all other machines.
pub fn keep_only(folder: &Path, machines: &[MachineId]) {
    let names: Vec<_> = machines.iter().map(name).collect();
    for file in fs::read_dir(folder).into_iter().flatten().flatten() {
        let own = file.file_name();
        // A new one that is just written has another end.
        if own.to_string_lossy().ends_with(".json") && names.iter().all(|name| own != **name) {
            let _ = fs::remove_file(file.path());
        }
    }
}

fn name(machine: &MachineId) -> String {
    format!("{}.json", String::from(machine.clone()))
}

impl File {
    pub fn new(folder: &Path, machine: &MachineId) -> File {
        File {
            path: folder.join(name(machine)),
            machine: machine.clone(),
            last: None,
        }
    }

    pub fn is_of(&self, machine: &MachineId) -> bool {
        self.machine == *machine
    }

    /// With when that was. A file that makes no sense counts as none: the next connection writes it again.
    pub fn read(&mut self) -> Option<(u64, Work)> {
        let Saved { seen, had } = serde_json::from_slice(&fs::read(&self.path).ok()?).ok()?;
        self.last = Some(had.clone());
        let Had {
            projects,
            statuses,
            tasks,
        } = had;
        let work = Work {
            machine: Some(self.machine.clone()),
            projects,
            statuses,
            tasks,
            ..Work::default()
        };
        Some((seen, work))
    }

    /// The machine has this now. Only what the rows need of it counts as new.
    pub fn has(&mut self, work: &Work) {
        let had = Had::of(work);
        if self.last.as_ref() != Some(&had) {
            self.write(had);
        }
    }

    /// The machine was there until now.
    pub fn ends(&mut self) {
        if let Some(had) = self.last.take() {
            self.write(had);
        }
    }

    pub fn remove(&mut self) {
        self.last = None;
        let _ = fs::remove_file(&self.path);
    }

    /// When it cannot be written, only the next window misses it.
    fn write(&mut self, had: Had) {
        let seen = footer::time();
        let saved = Saved { seen, had };
        let _ = self.try_write(&saved);
        self.last = Some(saved.had);
    }

    fn try_write(&self, saved: &Saved) -> io::Result<()> {
        if let Some(folder) = self.path.parent() {
            (DirBuilder::new().recursive(true).mode(0o700)).create(folder)?;
        }
        // Another window can write the same file.
        let new = self.path.with_extension(std::process::id().to_string());
        let mut open = OpenOptions::new();
        let open = open.write(true).create(true).truncate(true).mode(0o600);
        open.open(&new)?.write_all(&serde_json::to_vec(saved)?)?;
        fs::rename(&new, &self.path)
    }
}

impl Had {
    fn of(work: &Work) -> Had {
        let statuses = work.statuses.iter().cloned().map(|mut status| {
            let reported = &mut status.reported;
            (reported.asks, reported.model, reported.since) = (None, None, None);
            reported.context = None;
            status
        });
        Had {
            projects: work.projects.iter().cloned().map(project).collect(),
            statuses: statuses.collect(),
            tasks: work.tasks.iter().cloned().map(task).collect(),
        }
    }
}

fn nothing() -> Text {
    Text::Utf8(String::new())
}

fn project(mut project: Project) -> Project {
    project.folders.clear();
    project.comments.clear();
    (project.worker, project.notes_folder) = (None, None);
    let tabs = project.tabs.iter_mut();
    tabs.for_each(|tab| panes(&mut tab.layout));
    let hidden = project.hidden.iter_mut();
    hidden.for_each(|hidden| pane(&mut hidden.pane));
    project
}

fn panes(layout: &mut Layout) {
    match layout {
        Layout::Pane(one) => pane(one),
        Layout::Split { parts, .. } => parts.iter_mut().for_each(|part| panes(&mut part.layout)),
    }
}

fn pane(pane: &mut Pane) {
    pane.folder = nothing();
    match &mut pane.content {
        Content::Terminal(terminal) => terminal.command = last_part(&terminal.command),
        Content::Editor(editor) => {
            (editor.command, editor.root) = (nothing(), None);
            editor.file = last_part(&editor.file);
        }
        // It can have anything.
        unknown @ Content::Unknown(_) => *unknown = Content::Empty,
        Content::Empty | Content::View(_) => {}
    }
}

/// The name of a file or a program, which its row shows.
fn last_part(path: &Text) -> Text {
    let path = PathBuf::from(std::ffi::OsString::from(path.clone()));
    let name = path.file_name().map(|name| name.to_owned());
    name.map_or_else(nothing, Text::from)
}

/// It has no title from then on: so one sees that it is only here for the tree of the rows.
fn task(mut task: Task) -> Task {
    let entries = (0, 0);
    task.title.clear();
    (task.about, task.done_when, task.last, task.output) = (None, None, None, None);
    (task.entries, task.questions) = entries;
    match &mut task.state {
        TaskState::Waits { on, .. } => {
            *on = WaitsFor::Outside(Wanted {
                title: String::new(),
                about: None,
                question: None,
                watch: None,
            });
        }
        TaskState::Done { report, .. } => *report = None,
        TaskState::Next | TaskState::Working { .. } => {}
    }
    task
}
