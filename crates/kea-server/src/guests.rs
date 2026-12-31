//! What a local project started on other machines, after somebody archived or removed it. It is in a place for guests
//! there, which only that machine can end, so this server asks for it: at once, and again when a machine comes that was
//! away. A removed project is gone here by then, so the state keeps its number: `removed` in the model.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::state::{Owner, ProjectId, Stage, There};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::core::{Core, Phase};
use crate::{Away, FarGuests, NotEnded, far, notify, sys};

/// Longer than a program there has to end.
const LONGEST: Duration = Duration::from_secs(20);

/// Whoever asks the other machines has it, so that two never do it at the same time. These projects are done, until the
/// next machine comes.
#[derive(Default)]
pub struct Guests(pub tokio::sync::Mutex<BTreeSet<Away>>);

/// Asks the machines that are there now. Gives what is still on each, with its name.
async fn ask(core: &Arc<Core>, projects: &[Away]) -> Vec<(String, NotEnded)> {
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
            let lost = |_| Err(NotEnded::Lost("it does not answer".to_owned()));
            Some((name, ended.unwrap_or_else(lost).err()?))
        });
    }
    asked.join_all().await.into_iter().flatten().collect()
}

/// For the command that put the project away, which has `core.guests`. Gives what a person must know.
pub async fn end(core: &Arc<Core>, done: &mut BTreeSet<Away>, id: ProjectId) -> Vec<String> {
    let all = away(core).into_iter();
    let is_it = |one: &Away| matches!(one, Away::Archived(own) | Away::Removed(own) if *own == id);
    let Some(project) = all.filter(is_it).last() else {
        return Vec::new();
    };
    let left = ask(core, &[project]).await.into_iter();
    let mut says: Vec<_> = left
        .map(|(name, NotEnded::Lost(why) | NotEnded::Refused(why))| {
            format!("something of the project is still on {name}: {why}")
        })
        .collect();
    done.insert(project);
    let missing = far::machines(core).1;
    if !missing.is_empty() {
        let what = match project {
            Away::Archived(_) => "What still runs there for the project ends",
            Away::Removed(_) => "What is there of the project goes",
        };
        says.push(format!(
            "{} cannot be reached now. {what} when Kea reaches it again",
            missing.join(", ")
        ));
    }
    says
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

/// Does what no command waits for, for as long as the server runs: its pane can have ended with the project, or the
/// machine was away.
pub async fn run(core: Arc<Core>) {
    let mut revisions = core.revisions();
    let mut arrivals = core.far.arrivals();
    loop {
        revisions.borrow_and_update();
        let mut done = core.guests.0.lock().await;
        let all = away(&core);
        done.retain(|one| all.contains(one));
        let new: Vec<_> = all.difference(&done).copied().collect();
        if !new.is_empty() {
            let left = ask(&core, &new).await.into_iter();
            done.extend(new);
            // One that was lost comes again.
            let refused = left.filter_map(|(name, why)| match why {
                NotEnded::Refused(why) => Some(format!("{name}: {why}")),
                NotEnded::Lost(_) => None,
            });
            let refused: Vec<_> = refused.collect();
            if !refused.is_empty() {
                let title =
                    "Something of an archived or removed project is still on another computer";
                notify::of_kea(&core, title, refused.join("\n")).await;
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
