//! When a conversation is saved: after each turn, and at the moments when an agent says nothing. One thread does it, one
//! conversation after the other, and no agent waits for it.
//!
//! | An agent says nothing | Then this looks |
//! | --- | --- |
//! | It was killed, its pane ended, or it went to another conversation | [`changed`], from the look at all programs that `resume` does anyway |
//! | No server ran | [`start`]: at the conversation of each pane, and at each one that is saved |
//! | A compaction | At the next of all these |
//!
//! The same moments tell which project is which: its number is another one when it left this computer and came back.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock};
use std::time::Duration;
use std::{io, thread};

use kea_protocol::state::{Life, PaneId, ProjectId, Terminal};
use kea_protocol::worker::ProgramId;
use tokio::runtime::Handle;

use super::store::{Done, Named, Store, Trouble, Unread, Which};
use super::{Terminals, files};
use crate::core::Core;
use crate::model::Model;
use crate::resume::{KEEPS, Resumes};
use crate::{notify, sys};

/// After one that failed, when no turn ends before that.
const AGAIN: Duration = Duration::from_secs(300);

pub struct Saves {
    pub store: Store,
    /// Each project as it was last, also one that is gone: a place for guests goes with its last pane, and what was said
    /// there is saved only after that.
    known: Mutex<BTreeMap<ProjectId, Named>>,
    /// The projects that somebody removed. Nothing of them is saved any more. Whoever saves or names reads it meanwhile, so
    /// that none of it comes after the deletion, and neither waits for the other.
    removed: RwLock<BTreeSet<ProjectId>>,
    wanted: Mutex<Vec<Wanted>>,
    came: Condvar,
}

#[derive(Clone)]
struct Wanted {
    which: Which,
    /// `None`: nobody said it, so it is the one that was written last.
    file: Option<PathBuf>,
}

impl Saves {
    pub fn new(profile: &Path) -> Saves {
        Saves {
            store: Store::new(profile),
            known: Mutex::default(),
            removed: RwLock::default(),
            wanted: Mutex::default(),
            came: Condvar::new(),
        }
    }

    /// Saves it soon. One that waits already is saved once.
    pub fn want(&self, which: Which, file: Option<PathBuf>) {
        let mut wanted = self.wanted.lock().unwrap_or_else(PoisonError::into_inner);
        match wanted.iter_mut().find(|one| one.which == which) {
            Some(one) => one.file = file.or(one.file.take()),
            None => wanted.push(Wanted { which, file }),
        }
        self.came.notify_one();
    }

    /// From now on, nothing of this project is saved. It waits for a save that goes on.
    pub fn forget(&self, project: ProjectId) {
        let mut removed = self.removed.write().unwrap_or_else(PoisonError::into_inner);
        removed.insert(project);
    }

    /// The one that waits longest. `None`: none came for so long.
    fn next(&self, most: Option<Duration>) -> Option<Wanted> {
        let wanted = self.wanted.lock().unwrap_or_else(PoisonError::into_inner);
        let is_empty = |wanted: &mut Vec<Wanted>| wanted.is_empty();
        let mut wanted = match most {
            None => {
                (self.came.wait_while(wanted, is_empty)).unwrap_or_else(PoisonError::into_inner)
            }
            Some(most) => {
                let waited = self.came.wait_timeout_while(wanted, most, is_empty);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
        };
        (!wanted.is_empty()).then(|| wanted.remove(0))
    }
}

/// The conversation that the program of each pane has or had last, and the pane when the program runs.
pub type OfPanes = BTreeMap<ProgramId, (Which, Option<PaneId>)>;

/// What a look finds.
pub struct Look {
    panes: OfPanes,
    projects: Vec<Named>,
}

pub fn look(core: &Core) -> Look {
    Look {
        panes: of_panes(core),
        projects: projects(core),
    }
}

pub fn projects(core: &Core) -> Vec<Named> {
    core.look(|model| see(core, model))
}

/// All that are in Kea now. Whoever says that a conversation is to be saved sees them first, so that its project is known
/// also when it is gone by then.
pub fn see(core: &Core, model: &Model) -> Vec<Named> {
    let all = model.projects.iter();
    let all: Vec<_> = all
        .map(|project| Named::of(&model.projects, project, &core.machine))
        .collect();
    let known = &core.saves.known;
    let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
    known.extend(all.iter().map(|project| (project.id, project.clone())));
    all
}

/// As it is now, or as it was last. `None`: it was gone before this server started.
fn project_of(core: &Core, id: ProjectId) -> Option<Named> {
    let here = projects(core).into_iter().map(|one| one.id).collect();
    let known = &core.saves.known;
    let known = known.lock().unwrap_or_else(PoisonError::into_inner);
    let project = known.get(&id)?.clone();
    Some(Named { here, ..project })
}

pub fn of_panes(core: &Core) -> OfPanes {
    of_terminals(&core.look(|model| model.all_terminals()), &core.resumes)
}

pub fn of_terminals(terminals: &Terminals, resumes: &Resumes) -> OfPanes {
    let one = |(project, pane, terminal): &(ProjectId, PaneId, Terminal)| {
        let again = resumes.of(terminal)?;
        let (agent, id) = again.conversation()?;
        let agent = KEEPS.iter().find(|keeps| keeps.agent == agent)?.agent;
        let which = Which {
            project: *project,
            agent,
            id: id.to_owned(),
        };
        // Or it waits for its turn after a restart.
        let runs = matches!(terminal.state, Life::Running { .. } | Life::Starting)
            || resumes.comes_back(terminal);
        Some((terminal.program, (which, runs.then_some(*pane))))
    };
    terminals.iter().filter_map(one).collect()
}

/// Between two looks, these came or went. One that came is saved too, so that a server that starts knows of it.
pub async fn changed(core: &Arc<Core>, before: &Look, now: &Look) {
    let is_new = |project: &&Named| !before.projects.contains(project);
    let new = now.projects.iter().filter(is_new).cloned().collect();
    name(core, new, false).await;
    let (before, now) = (&before.panes, &now.panes);
    let differs = |all: &OfPanes, program: &ProgramId, which: &Which| {
        all.get(program).is_none_or(|(other, _)| other != which)
    };
    let gone = before
        .iter()
        .filter(|(program, (which, _))| differs(now, program, which));
    let new = now
        .iter()
        .filter(|(program, (which, _))| differs(before, program, which));
    for (_, (which, _)) in gone.chain(new) {
        core.saves.want(which.clone(), None);
    }
}

/// Writes down which projects these are. `makes`: also of those that have no folder here yet, because the next save cannot
/// know it. When it fails, that save does what it can.
pub async fn name(core: &Arc<Core>, all: Vec<Named>, makes: bool) {
    if all.is_empty() {
        return;
    }
    let core = core.clone();
    let named = tokio::task::spawn_blocking(move || {
        let store = &core.saves.store;
        let removed = &core.saves.removed;
        let removed = removed.read().unwrap_or_else(PoisonError::into_inner);
        for project in all.iter().filter(|project| !removed.contains(&project.id)) {
            if makes || store.has_folder(project.id) {
                let _ = store.name(project);
            }
        }
    });
    let _ = named.await;
}

/// Once, at the start, before any program comes back.
pub fn start(core: &Arc<Core>) -> io::Result<()> {
    for (which, _) in of_panes(core).into_values() {
        core.saves.want(which, None);
    }
    let (core, runtime) = (core.clone(), Handle::current());
    let thread = thread::Builder::new().name("kea conversations".to_owned());
    thread.spawn(move || {
        sys::be_nice();
        run(&core, &runtime);
    })?;
    Ok(())
}

fn run(core: &Arc<Core>, runtime: &Handle) {
    let store = &core.saves.store;
    for project in projects(core) {
        if store.has_folder(project.id) {
            let _ = store.name(&project);
        }
    }
    // What a server before did not finish, or did not see, and what the disk lost.
    for saved in store.all(None) {
        let wanted = match &saved {
            Ok(saved) => {
                store.tidy(saved, &core.home);
                let is_wanted = saved.is_old(&core.home) || saved.has_lost();
                (is_wanted && !saved.is_second()).then(|| saved.which())
            }
            Err(unread @ Unread { why, .. }) => {
                matches!(why, Trouble::Damaged(_)).then(|| unread.which())
            }
        };
        if let Some(which) = wanted.flatten() {
            let file = saved.ok().and_then(|saved| saved.own_file(&core.home));
            core.saves.want(which, file);
        }
    }
    let mut failed: Vec<Wanted> = Vec::new();
    // What the person heard last. `None`: all is saved.
    let mut told: Option<String> = None;
    let mut with_gaps = 0;
    let tell = |key, title, text: String| {
        let core = core.clone();
        runtime.spawn(async move { notify::of_saving(&core, key, title, text).await });
    };
    loop {
        let Some(one) = core.saves.next((!failed.is_empty()).then_some(AGAIN)) else {
            for one in failed.drain(..) {
                core.saves.want(one.which, one.file);
            }
            continue;
        };
        failed.retain(|other| other.which != one.which);
        // One conversation that this cannot do must not keep the others from it.
        let done = catch_unwind(AssertUnwindSafe(|| save(core, &one)));
        let why = match done {
            Ok(Ok(Done { lost, .. })) => {
                if lost > 0 {
                    with_gaps += 1;
                    let text = format!(
                        "The disk lost a part of {with_gaps} of them, and the agent has no file of it any more. What is \
                         left stays. 'kea conversation list' says which."
                    );
                    tell("lost", "Saved conversations have a gap", text);
                }
                None
            }
            Ok(Err(why)) => Some(why),
            Err(_) => Some("Kea has a fault there".to_owned()),
        };
        if let Some(why) = why {
            let project = one.which.project;
            failed.push(one);
            if told.as_ref() != Some(&why) {
                let name = core.look(|model| model.name_of_project(project));
                let of = name.map_or(String::new(), |name| format!(" of {name}"));
                let text = format!(
                    "A conversation{of}: {why}. What was saved before is safe, and what came after it is only in the \
                     file of the agent. Kea tries it again."
                );
                tell("conversations", "Conversations are not saved", text);
                told = Some(why);
            }
        } else if failed.is_empty() {
            told = None;
        }
    }
}

fn save(core: &Core, one: &Wanted) -> Result<Done, String> {
    let Wanted { which, file } = one;
    let removed = &core.saves.removed;
    let removed = removed.read().unwrap_or_else(PoisonError::into_inner);
    if removed.contains(&which.project) {
        return Ok(Done::default());
    }
    let newest = || {
        let found = files(&core.home, &which.id).into_iter();
        let own = found.filter(|(agent, ..)| *agent == which.agent);
        own.max_by_key(|(_, modified, _)| *modified)
            .map(|(.., file)| file)
    };
    // It is gone when the agent deleted it, or wrote nothing yet.
    let file = file.clone().filter(|file| file.is_file()).or_else(newest);
    let project = project_of(core, which.project);
    let store = &core.saves.store;
    let saved = store.save(which, project.as_ref(), &core.home, file.as_deref());
    saved.map_err(|why| why.to_string())
}
