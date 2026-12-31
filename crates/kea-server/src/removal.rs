//! Removing a project for good: all that Kea keeps for it goes, on each computer and in the account. The code is no part
//! of a project, so its folders stay, and so do the own files of the agents.
//!
//! | Stage | What goes on |
//! | --- | --- |
//! | [`Stage::Removing`] | It is on the disk before anything ends. Then the panes and the open tasks end: see `archive` |
//! | [`Stage::Removed`] | Nothing runs. Each part goes for itself: the small folder, the saved conversations, what the account has |
//! | not in the state | All parts are gone |
//!
//! So whoever began it can be in one of the panes, a part that cannot go now does not keep the others, and [`run`] does
//! the rest: after a crash, with a connection again, or when another computer removed the project.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::state::{Owner, Project, ProjectId, Stage};
use kea_protocol::text::Text;
use tokio::task::spawn_blocking;
use tokio::time::{MissedTickBehavior, interval};

use crate::conversations::Named;
use crate::core::{Core, Phase};
use crate::editor::on_path;
use crate::model::{Model, ProjectRef};
use crate::notes::{self, Beside, Fate};
use crate::{cloud, notify, tasks};

/// The next try of what could not go.
const AGAIN: Duration = Duration::from_secs(30);

/// Whoever deletes the parts of a project has it, so that two never do it at the same time.
#[derive(Default)]
pub struct Removals(pub tokio::sync::Mutex<()>);

/// What one try did not delete.
#[derive(Default)]
pub struct Rest {
    /// It never goes: it is more than the notes of the project. Each with the reason.
    pub stays: Vec<String>,
    /// It could not go now. The next try begins with it.
    pub left: Vec<String>,
    /// The account did not say yet that it is gone there.
    pub waits: Option<String>,
}

/// What would go with a project, for somebody who decides.
#[derive(Default)]
pub struct Goes {
    pub goes: Vec<String>,
    /// The files in its small folder that are no notes, such as code. It is in `goes` too.
    pub others: Option<String>,
    pub stays: Vec<String>,
}

impl Goes {
    /// For who did not say that all of it may go.
    pub fn asks(&self, name: &str) -> String {
        let lines = |all: &[String]| {
            all.iter()
                .map(|one| format!("\n- {one}"))
                .collect::<String>()
        };
        let mut says = "nothing changed. This would be deleted for good:".to_owned();
        says += &match self.goes.is_empty() {
            true => "\n- the project itself, which has nothing else".to_owned(),
            false => lines(&self.goes),
        };
        says += "\nThis stays:\n- the folders that were added to it, their repositories, and the own files of the agents";
        says += &lines(&self.stays);
        says += &format!("\nTo delete it: kea project remove {name:?} --delete-all-data");
        says + &format!("\nTo only put it away, with all it has: kea project archive {name:?}")
    }
}

fn path(folder: &Text) -> PathBuf {
    PathBuf::from(std::ffi::OsString::from(folder.clone()))
}

fn counted(count: usize, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        count => format!("{count} {one}s"),
    }
}

/// What must not go with the small folder of this project.
fn beside(model: &Model, id: ProjectId, home: &Path) -> Beside {
    let named = |project: &Project, folder: &Text| (path(folder), project.name.clone());
    let all = model.projects.iter();
    let code = all.clone().flat_map(|project| {
        let folders = project.folders.iter();
        folders.map(|folder| named(project, folder))
    });
    let others = all.filter(|project| project.id != id);
    let notes = others.filter_map(|project| Some(named(project, project.notes_folder.as_ref()?)));
    Beside {
        home: home.to_owned(),
        code: code.collect(),
        notes: notes.collect(),
    }
}

/// Changes nothing.
pub async fn goes(core: &Arc<Core>, project: ProjectId) -> Goes {
    let (mut goes, mut others, mut stays) = (Vec::new(), None, Vec::new());
    let found = core.look(|model| {
        let at = model.position(&ProjectRef::Id(project)).ok()?;
        let own = model.projects[at].clone();
        let tasks = model.tasks.iter().filter(|task| task.project == project);
        let named = Named::of(&model.projects, &own, &core.machine);
        Some((
            tasks.count(),
            named,
            beside(model, project, &core.home),
            own,
        ))
    });
    let Some((tasks, named, beside, own)) = found else {
        return Goes::default();
    };
    if tasks > 0 {
        goes.push(format!(
            "{} with all that was said in them",
            counted(tasks, "task")
        ));
    }
    let git = git(core).await;
    let store = core.saves.store.clone();
    let folder = own.notes_folder.as_ref().map(path);
    let looked = spawn_blocking(move || {
        let fate = folder.map(|folder| {
            let fate = notes::fate(&folder, &beside, git.as_deref());
            (fate, notes::others(&folder), folder)
        });
        (fate, store.count(&named))
    });
    let (fate, conversations) = looked.await.unwrap_or_default();
    match fate {
        Some((Ok(Some(Fate::Stays(why))), _, folder)) => {
            stays.push(format!("{}: it {why}", folder.display()));
        }
        Some((Ok(None) | Err(_), count, folder)) => {
            goes.push(format!("the README and the notes: {}", folder.display()));
            if count > 0 {
                let short = match folder.strip_prefix(&core.home) {
                    Ok(inside) => Path::new("~").join(inside),
                    Err(_) => folder,
                };
                let says = format!("{} in {}", counted(count, "other file"), short.display());
                // Another computer can have files that did not come here yet.
                goes.push(match own.place.is_local() {
                    true => says.clone(),
                    false => format!("{says}, counted on this computer"),
                });
                others = Some(says);
            }
        }
        Some((Ok(Some(Fate::Gone)), ..)) | None => {}
    }
    if conversations > 0 {
        goes.push(counted(conversations, "saved conversation"));
    }
    if !own.place.is_local() {
        goes.push("all of it in your Cloudflare account, and on your other computers".to_owned());
    }
    Goes {
        goes,
        others,
        stays,
    }
}

async fn git(core: &Core) -> Option<PathBuf> {
    let (env, _) = core.login.get().await;
    on_path(&env, "git")
}

/// Deletes each part of a project in which nothing runs any more, and then the project itself. What cannot go stays in
/// the state, so that the next try knows of it. Only for who has `core.removals`.
pub async fn clear(core: &Arc<Core>, id: ProjectId) -> Rest {
    let mut rest = Rest::default();
    let found = core.look(|model| {
        let at = model.position(&ProjectRef::Id(id)).ok()?;
        let own = model.projects[at].clone();
        let named = Named::of(&model.projects, &own, &core.machine);
        (own.stage == Stage::Removed).then_some((own, named, beside(model, id, &core.home)))
    });
    let Some((own, named, beside)) = found else {
        return rest;
    };
    // First, so that the others hear it while this one works.
    cloud::remove(core, &own);
    if let Some(folder) = own.notes_folder.as_ref().map(path) {
        match clear_notes(core, &own, folder.clone(), beside).await {
            Ok(fate) => {
                if let Fate::Stays(why) = fate {
                    (rest.stays).push(format!("{}: it {why}", folder.display()));
                }
                core.learn(|model| {
                    if let Ok(project) = model.project(&ProjectRef::Id(id)) {
                        project.notes_folder = None;
                    }
                });
            }
            Err(why) => rest.left.push(format!("{}: {why}", folder.display())),
        }
    }
    if let Err(refusal) = tasks::delete_all(core, id).await {
        rest.left.push(format!("its tasks: {}", refusal.why));
    }
    if let Err(why) = clear_conversations(core, named).await {
        rest.left.push(format!("its saved conversations: {why}"));
    }
    rest.waits = cloud::is_removed(core, &own).await.err();
    if rest.left.is_empty() && rest.waits.is_none() {
        core.learn(|model| {
            let key = own.key(&core.machine);
            model.projects.retain(|project| project.id != id);
            // The account knows of the others.
            if own.place.is_local() && own.owner == (Owner::Here {}) {
                model.removed.push(id);
            }
            model.forget_in_sidebar(&key);
        });
    }
    rest
}

async fn clear_notes(
    core: &Core,
    own: &Project,
    folder: PathBuf,
    beside: Beside,
) -> Result<Fate, String> {
    // Git would write into the folder while it goes.
    if !cloud::keeps_no_files(core, own).await {
        return Err("Git still works in it".to_owned());
    }
    let git = git(core).await;
    let deleted = spawn_blocking(move || notes::delete(&folder, &beside, git.as_deref()));
    let deleted = deleted.await.map_err(|e| e.to_string())?;
    deleted.map_err(|e| e.to_string())
}

async fn clear_conversations(core: &Arc<Core>, project: Named) -> Result<(), String> {
    let core = core.clone();
    let deleted = spawn_blocking(move || {
        // It waits for a save that goes on, and then none comes any more.
        core.saves.forget(project.id);
        core.saves.store.delete(&project)
    });
    let deleted = deleted.await.map_err(|e| e.to_string())?;
    deleted.map_err(|why| why.to_string())
}

/// Clears what nobody waits for, for as long as the server runs.
pub async fn run(core: Arc<Core>) {
    let mut revisions = core.revisions();
    let mut again = interval(AGAIN);
    again.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // As they were after the last try. The person hears of each one once.
    let mut tried: BTreeMap<ProjectId, Arc<Project>> = BTreeMap::new();
    let mut told: Vec<ProjectId> = Vec::new();
    loop {
        revisions.borrow_and_update();
        let removed = || {
            core.look(|model| {
                let all = model.projects.iter();
                let all = all.filter(|one| one.stage == Stage::Removed);
                all.map(|one| (one.id, one.clone())).collect::<Vec<_>>()
            })
        };
        let all = removed();
        tried.retain(|id, _| all.iter().any(|(one, _)| one == id));
        told.retain(|id| all.iter().any(|(one, _)| one == id));
        for (id, project) in all {
            if tried.get(&id) == Some(&project) {
                continue;
            }
            let alone = core.removals.0.lock().await;
            let rest = clear(&core, id).await;
            drop(alone);
            if let Some((_, now)) = removed().into_iter().find(|(one, _)| *one == id) {
                tried.insert(id, now);
            }
            let says = [rest.stays, rest.left].concat();
            if !says.is_empty() && !told.contains(&id) {
                told.push(id);
                let title = format!(
                    "{} is removed, but something of it is still here",
                    project.name
                );
                notify::of_kea(&core, &title, says.join("\n")).await;
            }
        }
        tokio::select! {
            // The sender is in `core`.
            _ = revisions.changed() => {}
            _ = again.tick() => tried.clear(),
            () = core.cloud.listed.notified() => tried.clear(),
            () = core.reaches(Phase::Stopping) => return,
        }
    }
}
