//! When a conversation is saved: after each turn, and at the moments when an agent says nothing. One thread does it, one
//! conversation after the other, and no agent waits for it.
//!
//! | An agent says nothing | Then this looks |
//! | --- | --- |
//! | It was killed, its pane ended, or it went to another conversation | [`changed`], from the look at all programs that `resume` does anyway |
//! | No server ran | [`start`]: at the conversation of each pane, and at each one that is saved |
//! | A compaction | At the next of all these |

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;
use std::{io, thread};

use kea_protocol::state::{Level, Life, PaneId, ProjectId, Terminal};
use kea_protocol::worker::ProgramId;
use tokio::runtime::Handle;

use super::store::{Store, Which};
use super::{Terminals, files};
use crate::core::Core;
use crate::resume::{KEEPS, Resumes};
use crate::{notify, sys};

/// After one that failed, when no turn ends before that.
const AGAIN: Duration = Duration::from_secs(300);

pub struct Saves {
    pub store: Store,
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
        let runs = matches!(terminal.state, Life::Running { .. } | Life::Starting);
        Some((terminal.program, (which, runs.then_some(*pane))))
    };
    terminals.iter().filter_map(one).collect()
}

/// Between two looks, these came or went. One that came is saved too, so that a server that starts knows of it.
pub fn changed(core: &Core, before: &OfPanes, now: &OfPanes) {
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
    // What a server before did not finish, or did not see.
    for saved in core.saves.store.all(None) {
        if saved.is_old(&core.home)
            && let Some(which) = saved.which()
        {
            core.saves.want(which, saved.own_file(&core.home));
        }
    }
    let mut failed: Vec<Wanted> = Vec::new();
    // What the person heard last. `None`: all is saved.
    let mut told: Option<String> = None;
    let tell = |level, title, text: String| {
        let core = core.clone();
        runtime.spawn(async move { notify::of_saving(&core, level, title, text).await });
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
            Ok(Ok(())) => None,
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
                tell(Level::Error, "Conversations are not saved", text);
                told = Some(why);
            }
        } else if failed.is_empty() && told.take().is_some() {
            let text = "Nothing is missing.".to_owned();
            tell(Level::Info, "Conversations are saved again", text);
        }
    }
}

fn save(core: &Core, one: &Wanted) -> Result<(), String> {
    let Wanted { which, file } = one;
    let newest = || {
        let found = files(&core.home, &which.id).into_iter();
        let own = found.filter(|(agent, ..)| *agent == which.agent);
        own.max_by_key(|(_, modified, _)| *modified)
            .map(|(.., file)| file)
    };
    // It is gone when the agent deleted it, or wrote nothing yet.
    let file = file.clone().filter(|file| file.is_file()).or_else(newest);
    let Some(file) = file else {
        return Ok(());
    };
    let name = core.look(|model| model.name_of_project(which.project));
    let store = &core.saves.store;
    let saved = store.save(which, name.as_deref(), &core.home, &file);
    saved.map(drop).map_err(|why| why.to_string())
}
