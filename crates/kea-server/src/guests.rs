//! What an archived local project started on other machines. It is in a place for guests there, which only that machine
//! can end, so this server asks for it: at once, and again when a machine comes that was away.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::state::{Owner, ProjectId, Stage, There};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::core::{Core, Phase};
use crate::{FarGuests, far, notify, sys};

/// Longer than a program there has to end.
const LONGEST: Duration = Duration::from_secs(20);

/// Whoever asks the other machines has it, so that two never do it at the same time. These projects are done, until the
/// next machine comes.
#[derive(Default)]
pub struct Guests(pub tokio::sync::Mutex<BTreeSet<ProjectId>>);

/// What did not end on the machines that are there now, in words for a person.
async fn ask(core: &Arc<Core>, projects: &[ProjectId]) -> Vec<String> {
    let mut asked = JoinSet::new();
    for (machine, name) in far::machines(core).0 {
        let guests = FarGuests {
            on: machine,
            name: name.clone(),
            from: There {
                machine: core.machine.clone(),
                host: sys::host_name(),
                pane: None,
                name: None,
                app: None,
                project: None,
                guest_of: None,
            },
            projects: projects.to_vec(),
        };
        let ends = (core.others.ends)(guests, far::agent(core));
        asked.spawn(async move {
            let ended = timeout(LONGEST, ends).await;
            let why = match ended.unwrap_or_else(|_| Err("it does not answer".to_owned())) {
                Ok(()) => return None,
                Err(why) => why,
            };
            Some(format!("not all of it ended on {name}: {why}"))
        });
    }
    asked.join_all().await.into_iter().flatten().collect()
}

/// For the command that archived it, which has `core.guests`. Gives what a person must know.
pub async fn end(core: &Arc<Core>, done: &mut BTreeSet<ProjectId>, id: ProjectId) -> Vec<String> {
    if !archived(core).contains(&id) {
        return Vec::new();
    }
    let mut says = ask(core, &[id]).await;
    done.insert(id);
    let away = far::machines(core).1;
    if !away.is_empty() {
        says.push(format!(
            "{} cannot be reached now. What still runs there for the project ends when Kea reaches it again",
            away.join(", ")
        ));
    }
    says
}

/// The local projects that are put away. One in the account ends on each computer by itself.
fn archived(core: &Core) -> BTreeSet<ProjectId> {
    core.look(|model| {
        let all = model.projects.iter().filter(|project| {
            project.stage == Stage::Archived
                && project.place.is_local()
                && project.owner == Owner::Here {}
        });
        all.map(|project| project.id).collect()
    })
}

/// Does what no command waits for, for as long as the server runs: its pane can have ended with the project, or the
/// machine was away.
pub async fn run(core: Arc<Core>) {
    let mut revisions = core.revisions();
    let mut arrivals = core.far.arrivals();
    loop {
        revisions.borrow_and_update();
        let mut done = core.guests.0.lock().await;
        let all = archived(&core);
        done.retain(|id| all.contains(id));
        let new: Vec<_> = all.difference(&done).copied().collect();
        if !new.is_empty() {
            let says = ask(&core, &new).await;
            done.extend(new);
            if !says.is_empty() {
                let title = "Something of an archived project still runs";
                notify::of_kea(&core, title, says.join("\n")).await;
            }
        }
        drop(done);
        tokio::select! {
            // The sender is in `core`.
            _ = revisions.changed() => {}
            _ = arrivals.changed() => core.guests.0.lock().await.clear(),
            () = core.reaches(Phase::Stopping) => return,
        }
    }
}
