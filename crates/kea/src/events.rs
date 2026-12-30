//! `kea events`: prints each change of the server as it comes.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::os::fd::AsFd;

use kea_client::{
    Changed, Connection, Content, Error, Layout, Notification, NotificationState, Pane, PaneId,
    PaneStatus, Position, Project, Seen, Stage, StateCopy, TabId, Task, Text, Turn, TurnEnd,
    Worker, WorkerState,
};
use serde_json::json;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

use crate::cli::{Failure, Line, clean, editor, folder, program, selection, status};
use crate::tasks;

/// Goes on until the connection ends, or nobody reads the output any more. A reader that is slow
/// stops only this: the server then sends several changes as one.
///
/// A lost connection to another machine comes back, and the server gives what changed since the last
/// event, or everything when it is a new one.
pub async fn follow(mut line: Line, json: bool) -> Result<(), Failure> {
    let mut follower = Follower {
        output: Output::new().map_err(cannot_write)?,
        json,
        last: None,
        copy: StateCopy::default(),
    };
    loop {
        let lost = match follower.follow(line.connection()).await {
            Ok(()) => return Ok(()),
            Err(Stop::Failed(why)) => return Err(why),
            Err(Stop::Lost(why)) => why,
        };
        let link = match line {
            Line::Here(_) => return Err(lost.into()),
            Line::There(link) => link,
        };
        line = tokio::select! {
            back = crate::cli::again(*link, lost) => Line::There(Box::new(back?)),
            () = follower.output.closed() => return Ok(()),
        };
    }
}

fn cannot_write(e: io::Error) -> Failure {
    Failure::Other(format!("cannot write the output: {e}"))
}

struct Follower {
    output: Output,
    json: bool,
    /// What the output has.
    last: Option<Position>,
    /// The state at that moment. Only for a person, who gets the differences.
    copy: StateCopy,
}

enum Stop {
    Lost(Error),
    Failed(Failure),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Stop {
        match error.is_lost() {
            true => Stop::Lost(error),
            false => Stop::Failed(error.into()),
        }
    }
}

impl Follower {
    async fn follow(&mut self, connection: &Connection) -> Result<(), Stop> {
        let mut turns = connection.turns();
        let mut changes = connection.subscribe(self.last.clone()).await?;
        loop {
            let (position, text) = tokio::select! {
                // First the state that has the pane.
                biased;
                changed = changes.next() => {
                    let changed = changed?;
                    let position = changed.position.clone();
                    (Some(position), self.text(changed).map_err(Stop::Failed)?)
                }
                // An error: this was too slow, and some are lost.
                Ok(turn) = turns.recv() => (None, self.turn(&turn)),
                () = self.output.closed() => return Ok(()),
            };
            match self.output.write(text.as_bytes()).await {
                Ok(()) => self.last = position.or(self.last.take()),
                // Linux says "reset" when a reader closed its socket with something unread in it, and
                // macOS can say "not connected".
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::BrokenPipe
                            | ErrorKind::ConnectionReset
                            | ErrorKind::NotConnected
                    ) =>
                {
                    return Ok(());
                }
                Err(e) => return Err(Stop::Failed(cannot_write(e))),
            }
        }
    }

    fn turn(&self, turn: &Turn) -> String {
        if self.json {
            return json!({ "turn": turn }).to_string() + "\n";
        }
        let revision = self.last.as_ref().map_or(0, |last| last.revision);
        let what = match turn.ended {
            TurnEnd::Done => "ended its turn",
            TurnEnd::Stopped => "was stopped in its turn",
            TurnEnd::Failed => "ended its turn with an error",
            TurnEnd::Left => "left its conversation",
            TurnEnd::Unknown => "did something that this Kea does not know",
        };
        let (pane, agent, id) = (turn.pane.0, clean(&turn.agent), clean(&turn.conversation));
        let file = folder(turn.file.clone());
        format!("{revision}  pane {pane}: {agent} {what}, conversation {id} in {file}\n")
    }

    fn text(&mut self, changed: Changed) -> Result<String, Failure> {
        if self.json {
            let line = serde_json::to_string(&changed);
            return Ok(line.map_err(|e| Failure::Other(e.to_string()))? + "\n");
        }
        let copy = &mut self.copy;
        let revision = changed.position.revision;
        let is_first = copy.position().is_none();
        let before = copy.projects().to_vec();
        let workers = copy.workers().to_vec();
        let statuses = copy.statuses().to_vec();
        let seen = copy.seen().cloned();
        let notifications = copy.notifications().to_vec();
        let tasks = copy.tasks().to_vec();
        copy.apply(changed)?;
        let mut text = match is_first {
            true => format!("{revision}  projects now: {}\n", copy.projects().len()),
            false => lines(revision, &before, copy.projects()),
        };
        for worker in copy.workers().iter().filter(|now| !workers.contains(now)) {
            text += &trouble(revision, worker);
        }
        text += &new_statuses(revision, &statuses, copy.statuses());
        if copy.seen() != seen.as_ref() {
            text += &new_seen(revision, copy.seen());
        }
        text += &notified(revision, &notifications, copy.notifications());
        // Those that were there before are no news, as for the projects.
        if !is_first {
            text += &new_tasks(revision, &tasks, copy.tasks());
        }
        Ok(text)
    }
}

/// The standard output, without a buffer.
enum Output {
    /// A pipe, a socket, or a terminal: the system tells when it can take more, and when its
    /// reader is gone.
    Watched(AsyncFd<File>),
    /// The system has nothing to tell, as for a file.
    Plain(File),
}

impl Output {
    #[expect(
        unsafe_code,
        reason = "tokio cannot check that a descriptor stays open"
    )]
    fn new() -> io::Result<Output> {
        let file = File::from(io::stdout().as_fd().try_clone_to_owned()?);
        // Only for writing: see `closed`.
        // SAFETY: the file is a copy of the standard output that only the `AsyncFd` has, and it is
        // never replaced.
        let watched = unsafe { AsyncFd::register_with_interest(file, Interest::WRITABLE) };
        Ok(match watched {
            Ok(watched) => Output::Watched(watched),
            Err(e) => Output::Plain(e.into_parts().0),
        })
    }

    /// Writes all of it, also when the output does not block. We never choose that, but the flag
    /// belongs to the pipe, and another program that has it can set it.
    async fn write(&self, mut text: &[u8]) -> io::Result<()> {
        while !text.is_empty() {
            let mut file = match self {
                Output::Watched(watched) => watched.get_ref(),
                Output::Plain(file) => file,
            };
            let written = match (file.write(text), self) {
                // Waits only after a try: `closed` may have used up the news that there is room.
                (Err(e), Output::Watched(watched)) if e.kind() == ErrorKind::WouldBlock => {
                    let write = |mut file: &File| file.write(text);
                    watched.async_io(Interest::WRITABLE, write).await
                }
                (written, _) => written,
            };
            match written {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(len) => text = &text[len..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Ends when nobody can read the output any more, as in `kea events | head -1`. Without it,
    /// that would wait for one more change. It can be dropped at any moment.
    ///
    /// It asks only about writing. That the other side of a socket will not *write* any more says
    /// nothing about its reading. What the systems say about writing:
    ///
    /// | | Linux, `poll(2)` and `epoll_ctl(2)` | macOS, `EVFILT_WRITE` in `kqueue(2)` |
    /// | --- | --- | --- |
    /// | A pipe without a reader | `EPOLLERR` | `EV_EOF` |
    /// | A Unix socket whose other end is closed | `EPOLLHUP` | `EV_EOF` |
    /// | A terminal that is gone | `EPOLLHUP` | `EV_EOF` |
    ///
    /// Not seen here, but by the next write: a socket whose other side closed only its reading,
    /// and a closed TCP connection, which looks as if only the writing was closed.
    async fn closed(&self) {
        if let Output::Watched(watched) = self {
            while let Ok(mut guard) = watched.writable().await {
                if guard.ready().is_write_closed() {
                    return;
                }
                // Only room for more.
                guard.clear_ready();
            }
        }
        std::future::pending().await
    }
}

/// A line for a worker that cannot be used. What the others have is in their projects.
fn trouble(revision: u64, worker: &Worker) -> String {
    let what = match worker.state {
        WorkerState::Connecting | WorkerState::Running { .. } => return String::new(),
        WorkerState::Orphan { .. } => "runs programs, and belongs to no project",
        WorkerState::Silent => "does not answer",
        WorkerState::Foreign => "belongs to another Kea",
        WorkerState::TooOld { .. } => "is too old for this server",
        WorkerState::TooNew { .. } => "is too new for this server",
    };
    let of = (worker.project).map_or_else(String::new, |id| format!(" of project {}", id.0));
    format!("{revision}  worker {}{of}: {what}\n", worker.id.as_str())
}

/// A line for another file, cursor, or selection of the editor that agents see.
fn new_seen(revision: u64, now: Option<&Seen>) -> String {
    let Some(seen) = now else {
        return format!("{revision}  no editor is seen any more\n");
    };
    let selected = (seen.selection.as_ref()).map_or("nothing selected".to_owned(), |range| {
        format!("selected {}", selection(range))
    });
    let file = folder(seen.file.clone());
    let cursor = (seen.cursor.as_ref()).map_or_else(String::new, |at| {
        format!(", cursor at {}:{}", at.line, at.column)
    });
    format!(
        "{revision}  pane {} is seen: {file}{cursor}, {selected}\n",
        seen.pane.0
    )
}

/// A line for each notification that is new, or that the person did something with.
fn notified(revision: u64, before: &[Notification], now: &[Notification]) -> String {
    let changed = now.iter().filter(|one| !before.contains(one));
    let line = |one: &Notification| {
        let what = match one.state {
            NotificationState::New => format!("new, {}", clean(&one.title)),
            NotificationState::Seen => "seen".to_owned(),
            NotificationState::Dismissed => "dismissed".to_owned(),
            NotificationState::Done { action } => {
                let action = one.actions.get(action.saturating_sub(1) as usize);
                format!("done, {}", action.map_or("", |action| &action.label))
            }
        };
        format!("{revision}  notification {}: {what}\n", one.id)
    };
    changed.map(line).collect()
}

/// A line for each task that is different, such as `task 28: done, Prices with tax`.
fn new_tasks(revision: u64, before: &[Task], now: &[Task]) -> String {
    let mut text = String::new();
    for new in now.iter().filter(|new| !before.contains(new)) {
        let (state, title) = (tasks::state(new), clean(&new.title));
        text += &format!("{revision}  task {}: {state}, {title}\n", new.id);
    }
    for old in before
        .iter()
        .filter(|old| now.iter().all(|new| new.id != old.id))
    {
        text += &format!("{revision}  task {} is gone\n", old.id);
    }
    text
}

/// A line for each program that has another status, or none any more.
fn new_statuses(revision: u64, before: &[PaneStatus], now: &[PaneStatus]) -> String {
    let mut text = String::new();
    // How full it is changes with each turn, and is no other status.
    let without = |status: &PaneStatus| {
        let mut status = status.clone();
        status.reported.context = None;
        status
    };
    let known: Vec<_> = before.iter().map(without).collect();
    for new in now.iter().filter(|new| !known.contains(&without(new))) {
        let status = status(new.reported.status);
        text += &format!("{revision}  pane {} says: {status}\n", new.pane.0);
    }
    for old in before {
        if now.iter().all(|new| new.pane != old.pane) {
            text += &format!("{revision}  pane {} has no status any more\n", old.pane.0);
        }
    }
    text
}

/// A line for each project that is different.
fn lines(revision: u64, before: &[Project], now: &[Project]) -> String {
    let mut text = String::new();
    let mut line = |project: &Project, what: &str| {
        text += &format!("{revision}  {}: {what}\n", clean(&project.name));
    };
    for old in before {
        if now.iter().all(|new| new.id != old.id) {
            line(old, "removed");
        }
    }
    for new in now {
        match before.iter().find(|old| old.id == new.id) {
            Some(old) if old == new => {}
            Some(old) => {
                let what = differences(old, new);
                match what.is_empty() {
                    // Its parts go one by one.
                    true if new.stage.goes() => line(new, stage(new.stage)),
                    true => line(new, "layout changed"),
                    false => line(new, &what.join(", ")),
                }
            }
            None => {
                let nothing = Project {
                    folders: Vec::new(),
                    tabs: Vec::new(),
                    hidden: Vec::new(),
                    comments: Vec::new(),
                    notes_folder: None,
                    orchestrator: None,
                    remote_control: None,
                    worker: None,
                    ..new.clone()
                };
                let mut what = vec![format!("new project {}", new.id.0)];
                what.extend(differences(&nothing, new));
                line(new, &what.join(", "));
            }
        }
    }
    text
}

/// What is different, and not each step: a client can get several changes as one. Nothing when only
/// the layout is.
fn differences(old: &Project, new: &Project) -> Vec<String> {
    let mut found = Vec::new();
    if old.name != new.name {
        found.push(format!("renamed from {}", clean(&old.name)));
    }
    if old.place.is_local() != new.place.is_local() {
        found.push(match new.place.is_local() {
            true => "local now".to_owned(),
            false => "not local any more".to_owned(),
        });
    }
    if stage(old.stage) != stage(new.stage) {
        found.push(stage(new.stage).to_owned());
    }
    let missing = |from: &[Text], other: &[Text]| -> Vec<String> {
        let missing = from.iter().filter(|path| !other.contains(path));
        missing.map(|path| folder(path.clone())).collect()
    };
    for path in missing(&new.folders, &old.folders) {
        found.push(format!("folder {path} added"));
    }
    for path in missing(&old.folders, &new.folders) {
        found.push(format!("folder {path} removed"));
    }

    let tabs = |project: &Project| -> BTreeMap<TabId, Option<String>> {
        (project.tabs.iter())
            .map(|tab| (tab.id, tab.name.clone()))
            .collect()
    };
    let (old_tabs, new_tabs) = (tabs(old), tabs(new));
    for (id, name) in &new_tabs {
        let name = name.as_deref().map(clean).unwrap_or_default();
        match old_tabs.get(id) {
            None if name.is_empty() => found.push(format!("tab {} opened", id.0)),
            None => found.push(format!("tab {} opened as {name}", id.0)),
            Some(old) if *old != new_tabs[id] => {
                found.push(format!("tab {} renamed to {name}", id.0));
            }
            Some(_) => {}
        }
    }
    let (old_panes, new_panes) = (places(old), places(new));
    for (id, (place, pane)) in &new_panes {
        let old = old_panes.get(id);
        let what = match (old.map(|(place, _)| place), place) {
            (Some(old), new) if old == new => None,
            (_, None) => Some("hidden".to_owned()),
            (None, Some(tab)) => Some(format!("opened in tab {}", tab.0)),
            (Some(_), Some(tab)) => Some(format!("shown in tab {}", tab.0)),
        };
        found.extend(what.map(|what| format!("pane {} {what}", id.0)));
        match (old.and_then(|(_, old)| old.name.as_ref()), &pane.name) {
            (old, new) if old == new.as_ref() => {}
            (_, Some(name)) => found.push(format!("pane {} named {}", id.0, clean(name.as_str()))),
            (_, None) => found.push(format!("pane {} has no name now", id.0)),
        }
        if old.is_none_or(|(_, old)| old.content != pane.content) {
            match &pane.content {
                Content::Terminal(terminal) => {
                    found.push(format!("pane {}: {}", id.0, program(terminal)));
                }
                Content::Editor(shown) => found.push(format!("pane {}: {}", id.0, editor(shown))),
                Content::View(view) => {
                    found.push(format!(
                        "pane {}: the view of {}",
                        id.0,
                        clean(&view.plugin)
                    ));
                }
                Content::Empty | Content::Unknown(_) => {}
            }
        }
    }
    if old.remote_control != new.remote_control
        && let Some(to) = new.remote_control
    {
        found.push(format!("remote control is {}", to.word()));
    }
    if old.orchestrator != new.orchestrator {
        found.push(match new.orchestrator {
            Some(pane) => format!("pane {} is the orchestrator", pane.0),
            None => "no orchestrator now".to_owned(),
        });
    }
    for id in old_panes.keys().filter(|id| !new_panes.contains_key(id)) {
        found.push(format!("pane {} ended", id.0));
    }
    for id in old_tabs.keys().filter(|id| !new_tabs.contains_key(id)) {
        found.push(format!("tab {} closed", id.0));
    }
    found
}

fn stage(stage: Stage) -> &'static str {
    match stage {
        Stage::Active => "not archived any more",
        Stage::Archiving => "its panes end, to archive it",
        Stage::Archived => "archived",
        Stage::Removing | Stage::Removed => "is being removed",
    }
}

/// Each pane, and its tab. `None`: it is hidden.
pub fn places(project: &Project) -> BTreeMap<PaneId, (Option<TabId>, &Pane)> {
    fn add<'a>(
        places: &mut BTreeMap<PaneId, (Option<TabId>, &'a Pane)>,
        tab: TabId,
        layout: &'a Layout,
    ) {
        match layout {
            Layout::Pane(pane) => {
                places.insert(pane.id, (Some(tab), pane));
            }
            Layout::Split { parts, .. } => {
                (parts.iter()).for_each(|part| add(places, tab, &part.layout));
            }
        }
    }
    let mut places: BTreeMap<_, _> = (project.hidden.iter())
        .map(|hidden| (hidden.pane.id, (None, &hidden.pane)))
        .collect();
    for tab in &project.tabs {
        add(&mut places, tab.id, &tab.layout);
    }
    places
}
