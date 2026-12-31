//! What a local project started on other machines, after somebody archived or removed it. It is in a place for guests
//! there, which only that machine can end, so this server asks for it: at once, and again until it is gone. A removed
//! project is gone here by then, so the state keeps its number: `removed` in the model.

use std::collections::{BTreeMap, BTreeSet};
use std::mem::{Discriminant, discriminant};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kea_protocol::hello::MachineId;
use kea_protocol::state::{Owner, ProjectId, Stage, There};
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::archive::{AGAIN, names_of};
use crate::core::{Core, Phase};
use crate::{Away, FarGuests, NotEnded, StillThere, far, notify, sys};

/// Longer than a program there has to end.
const LONGEST: Duration = Duration::from_secs(20);
/// So long a command waits for the other machines. [`run`] goes on with one that is silent.
const SHORTLY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Guests(Mutex<Asked>);

#[derive(Default)]
struct Asked {
    /// A command puts these away now. It asks for them itself, and says what is still there.
    claimed: BTreeSet<ProjectId>,
    /// What each machine has of each project.
    parts: BTreeMap<(Away, MachineId), Part>,
}

#[derive(Default)]
struct Part {
    how: How,
    /// The person heard these reasons.
    told: Vec<Discriminant<NotEnded>>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum How {
    /// That machine is asked as soon as it is there.
    #[default]
    Due,
    /// It was asked, and has something of it. Due again after [`AGAIN`].
    Stays,
    /// It has nothing of it. Due again when a machine comes.
    Gone,
}

impl Guests {
    fn lock(&self) -> MutexGuard<'_, Asked> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn again(&self, is_it: impl Fn(How) -> bool) {
        for part in self.lock().parts.values_mut() {
            if is_it(part.how) {
                part.how = How::Due;
            }
        }
    }
}

struct Ask {
    machine: MachineId,
    /// Of the machine.
    name: String,
    projects: Vec<Away>,
}

/// Asks these machines at the same time. Gives what the person has not heard, each with the name of the machine, and the
/// machines that did not answer.
async fn ask(
    core: &Arc<Core>,
    asks: Vec<Ask>,
    limit: Duration,
) -> (Vec<(String, StillThere)>, Vec<String>) {
    let mut asked = JoinSet::new();
    for one in asks {
        let guests = FarGuests {
            on: one.machine.clone(),
            name: one.name.clone(),
            from: There {
                machine: core.machine.clone(),
                host: sys::host_name(),
                pane: None,
                name: None,
                app: None,
                project: None,
                guest_of: None,
            },
            projects: one.projects.clone(),
        };
        let ends = (core.others.ends)(guests, far::agent(core));
        asked.spawn(async move { (one, timeout(limit, ends).await.ok().flatten()) });
    }
    let (mut new, mut silent) = (Vec::new(), Vec::new());
    for (one, answer) in asked.join_all().await {
        let mut asked = core.guests.lock();
        for project in one.projects {
            let stays = |still: &Vec<StillThere>| still.iter().any(|one| one.project == project);
            let part = asked.parts.entry((project, one.machine.clone()));
            let part = part.or_default();
            part.how = match answer.as_ref().is_none_or(stays) {
                true => How::Stays,
                false => How::Gone,
            };
        }
        let Some(still) = answer else {
            silent.push(one.name);
            continue;
        };
        for still in still {
            let part = asked.parts.entry((still.project, one.machine.clone()));
            let (part, why) = (part.or_default(), discriminant(&still.why));
            if !part.told.contains(&why) {
                part.told.push(why);
                new.push((one.name.clone(), still));
            }
        }
    }
    (new, silent)
}

/// A title and a text for the person.
fn says(machine: &str, still: StillThere) -> (String, String) {
    let is = match still.project {
        Away::Archived(_) => "archived",
        Away::Removed(_) => "removed",
    };
    let text = match still.why {
        NotEnded::Unsaved(files) => format!(
            "Not saved there: {}. Save or close it, and the rest goes by itself",
            names_of(files)
        ),
        NotEnded::Old => {
            "Kea is too old there. Update it, and the rest goes by itself".to_owned()
        }
        NotEnded::NotAllowed => {
            "The settings there limit this computer. Give it 'control' in [allow], and the rest goes by itself"
                .to_owned()
        }
        NotEnded::Other(why) => format!("{why}. Kea tries it again"),
    };
    let title = format!("{} is {is}, but not yet on {machine}", still.name);
    (title, text)
}

/// For the command that puts a project away: until this is gone, only that command asks for the project.
pub struct Claim {
    core: Arc<Core>,
    id: ProjectId,
}

impl Claim {
    pub fn new(core: &Arc<Core>, id: ProjectId) -> Claim {
        let mut asked = core.guests.lock();
        asked.claimed.insert(id);
        // It can have been away before.
        asked.parts.retain(|(project, _), _| project.id() != id);
        Claim {
            core: core.clone(),
            id,
        }
    }

    /// Once the project is away. Gives what a person must know.
    pub async fn end(self) -> Vec<String> {
        let core = &self.core;
        let Some(project) = away(core).into_iter().find(|one| one.id() == self.id) else {
            return Vec::new();
        };
        let (there, mut missing) = far::machines(core);
        let asks = there.into_iter().map(|(machine, name)| Ask {
            machine,
            name,
            projects: vec![project],
        });
        let (new, silent) = ask(core, asks.collect(), SHORTLY).await;
        let new = new.into_iter().map(|(machine, still)| {
            let (title, text) = says(&machine, still);
            format!("{title}. {text}")
        });
        let mut all: Vec<_> = new.collect();
        missing.extend(silent);
        if !missing.is_empty() {
            let what = match project {
                Away::Archived(_) => "What still runs there for the project ends",
                Away::Removed(_) => "What is there of the project goes",
            };
            all.push(format!(
                "{} cannot be reached now. {what} when Kea reaches it again",
                missing.join(", ")
            ));
        }
        all
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.core.guests.lock().claimed.remove(&self.id);
    }
}

/// The local projects that are away. One in the account ends on each computer by itself.
fn away(core: &Core) -> BTreeSet<Away> {
    core.look(|model| {
        let archived = model.projects.iter().filter(|project| {
            project.stage == Stage::Archived
                && project.place.is_local()
                && project.owner == Owner::Here {}
        });
        let archived = archived.map(|project| Away::Archived(project.id));
        let removed = model.removed.iter().copied().map(Away::Removed);
        archived.chain(removed).collect()
    })
}

/// What is due on the machines that are there.
fn due(core: &Core) -> Vec<Ask> {
    let all = away(core);
    let (there, _) = far::machines(core);
    let mut asked = core.guests.lock();
    asked.parts.retain(|(project, _), _| all.contains(project));
    let asks = there.into_iter().map(|(machine, name)| {
        let is_due = |project: &&Away| {
            let part = asked.parts.get(&(**project, machine.clone()));
            !asked.claimed.contains(&project.id()) && part.is_none_or(|part| part.how == How::Due)
        };
        let projects = all.iter().filter(is_due).copied().collect();
        Ask {
            machine,
            name,
            projects,
        }
    });
    asks.filter(|ask| !ask.projects.is_empty()).collect()
}

/// Does what no command waits for, for as long as the server runs: its pane can have ended with the project, the machine
/// was away, or somebody has to save a text there first.
pub async fn run(core: Arc<Core>) {
    let mut revisions = core.revisions();
    let mut arrivals = core.far.arrivals();
    let mut again = interval(AGAIN);
    again.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        revisions.borrow_and_update();
        let (new, _) = ask(&core, due(&core), LONGEST).await;
        for (machine, still) in new {
            let (title, text) = says(&machine, still);
            notify::of_kea(&core, &title, text).await;
        }
        tokio::select! {
            // The sender is in `core`.
            _ = revisions.changed() => {}
            _ = arrivals.changed() => core.guests.again(|_| true),
            _ = again.tick() => core.guests.again(|how| how == How::Stays),
            () = core.reaches(Phase::Stopping) => return,
        }
    }
}
