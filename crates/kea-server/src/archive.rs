//! Putting a project away, and bringing it back. All that it has stays: only what runs in it ends.
//!
//! [`Stage::Archiving`] is on the disk before the first pane ends. So whoever began it can be one of these panes, and
//! after a crash, or when another computer put the project away, [`run`] does the rest.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::rpc::Reason;
use kea_protocol::state::{Content, Owner, PaneId, Project, ProjectId, Stage, TabId};
use tokio::time::{MissedTickBehavior, interval};

use crate::commands::{self, Busy, InTheWay, StillOpen, close, in_the_way};
use crate::core::{Core, Phase};
use crate::editor::{About, Unsaved};
use crate::messages::Caller;
use crate::model::{Closed, Model, ProjectRef, Refusal, refuse};
use crate::registry::{Answer, Registry, fields};
use crate::{cloud, guests, notify, tasks};

/// A pane that did not end can end later without a word, such as after its worker answers again.
pub const AGAIN: Duration = Duration::from_secs(30);

/// Whoever ends the panes of a project has it, so that two never do it at the same time.
#[derive(Default)]
pub struct Archives(pub tokio::sync::Mutex<()>);

fields! {
    struct Archive {
        /// The project
        project: ProjectRef,
        /// What becomes of what is open in it. `end`: all its panes end, also the hidden ones. `ask`: nothing changes, and the result says what is in the way. Without it, a project with panes is refused
        open: Option<StillOpen>,
        /// With `end`: the buffers with text that is not saved and that goes, from the result of `ask`. When there are more, nothing changes, and the result has them all
        buffers: Option<Vec<u64>>,
        /// With `end`: the panes that somebody knows of, from the result of `ask`. When there are more, nothing changes
        panes: Option<Vec<PaneId>>,
        /// With `end`: those of them that somebody knows to be busy, from `busy` of that result. When another one is, nothing changes
        seen: Option<Vec<PaneId>>,
    }

    struct Archived {
        /// Nothing changed, and the project has these panes
        panes: Option<Vec<PaneId>>,
        /// These of them do something or have text that is not saved. Not there: the project is archived
        busy: Option<Vec<PaneId>>,
        /// What each of them does, such as `runs npm`
        why: Option<Vec<String>>,
        /// The files with text that is not saved. An empty one has no name
        files: Option<Vec<String>>,
        /// Their buffers
        buffers: Option<Vec<u64>>,
        /// It is archived here, and not yet in your Cloudflare account or on another computer. Kea goes on by itself
        waits: Option<String>,
    }

    struct Unarchive {
        /// The project
        project: ProjectRef,
    }

    struct Back {
        /// The project
        project: ProjectId,
        /// Its first tab
        tab: TabId,
        /// The pane of its orchestrator, which is empty: `kea pane start` fills it. Not there when the project still had a tab
        pane: Option<PaneId>,
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "project.archive",
        "Put a project away, on all your computers when it is not local. Nothing of it is deleted: its notes, tasks, and \
         conversations stay, and `project unarchive` brings it back. With `--open end`, its panes end first, also those \
         that it started on other computers",
        archive,
    );
    all.add_work(
        "project.unarchive",
        "Bring a project back that was archived, to its place in the sidebar. It gets a tab with an empty pane for its \
         orchestrator",
        unarchive,
    );
}

pub fn panes_of(model: &Model, id: ProjectId) -> Result<Vec<PaneId>, Refusal> {
    let project = &model.projects[model.position(&ProjectRef::Id(id))?];
    Ok(project.panes().map(|pane| pane.id).collect())
}

async fn archive(core: Arc<Core>, args: Archive) -> Result<Answer<Archived>, Refusal> {
    let mut done = Archived {
        panes: None,
        busy: None,
        why: None,
        files: None,
        buffers: None,
        waits: None,
    };
    // Another computer can have put it away just now, and then its panes end already.
    let alone = match args.open {
        Some(StillOpen::Ask) => None,
        Some(StillOpen::End) | None => Some(core.archives.0.lock().await),
    };
    let (id, panes, stage, is_in_use, is_guest) = core.look(|model| {
        let project = &model.projects[model.position(&args.project)?];
        if project.stage.goes() {
            model.is_active(project.id)?;
        }
        // Their machine does it when it archives the project: see `guests`.
        let is_guest = match &project.owner {
            Owner::Here {} => false,
            Owner::Guest { guest_of }
                if Caller::there().is_some_and(|there| there.machine == guest_of.machine) =>
            {
                true
            }
            Owner::Guest { .. } => {
                let why = "this is a place for a project of another machine. Do it on that one";
                return refuse(Reason::InvalidParams, why);
            }
        };
        let panes = panes_of(model, project.id)?;
        let is_in_use = model.is_in_use(project);
        Ok::<_, Refusal>((project.id, panes, project.stage, is_in_use, is_guest))
    })?;
    if stage == Stage::Archived {
        return Ok(done.into());
    }
    cloud::can_archive(&core, id)?;
    if args.open.is_none() && is_in_use {
        let why =
            "something is open in the project. To see what: --open ask. To end it: --open end";
        return refuse(Reason::NotEmpty, why);
    }
    let named = args.buffers.unwrap_or_default();
    let known = (&named[..], args.panes, args.seen);
    if let Some(way) = stops(&core, &panes, args.open, known).await? {
        let (files, buffers) = way.texts();
        return Ok(Archived {
            panes: Some(panes),
            busy: Some(way.busy),
            why: Some(way.why),
            files,
            buffers,
            waits: None,
        }
        .into());
    }
    // The place itself has no stage: it goes when it is empty, and else a project that comes back goes on with it.
    if is_guest {
        return match end_all(&core, id, named).await {
            Ok(()) => Ok(done.into()),
            Err(Stays::All(refusal) | Stays::Some(refusal)) => Err(refusal),
        };
    }
    let guests = guests::Claim::new(&core, id);
    core.act(|draft| draft.model.put_away(&ProjectRef::Id(id)))?;
    if !core.settled().await {
        back(&core, id, stage);
        return refuse(Reason::System, "the state cannot be written to the disk");
    }
    if let Err(stays) = end_all(&core, id, named).await {
        return match stays {
            Stays::All(refusal) => {
                back(&core, id, stage);
                Err(refusal)
            }
            Stays::Some(mut refusal) => {
                refusal.why +=
                    ". Kea tries it again, and the project is archived when all its panes ended";
                Err(refusal)
            }
        };
    }
    drop(alone);
    let mut notices = guests.end().await;
    notices.extend(cloud::hears_of_archive(&core, id).await);
    done.waits = (!notices.is_empty()).then(|| notices.join(". "));
    Ok(Answer {
        result: done,
        notices,
    })
}

/// What the person must hear before the panes of a project end. `None`: they know all of it, and want it. `named`: the
/// buffers whose text may go. `known`: all panes that they know of, and those of them that are busy.
pub async fn stops(
    core: &Arc<Core>,
    panes: &[PaneId],
    open: Option<StillOpen>,
    (named, known, seen): (&[u64], Option<Vec<PaneId>>, Option<Vec<PaneId>>),
) -> Result<Option<InTheWay>, Refusal> {
    let way = in_the_way(core, panes).await?;
    let has_new = |known: Option<Vec<PaneId>>, now: &[PaneId]| {
        known.is_some_and(|known| now.iter().any(|pane| !known.contains(pane)))
    };
    let has_more = way.has_more_than(named) || has_new(known, panes) || has_new(seen, &way.busy);
    Ok((open == Some(StillOpen::Ask) || has_more).then_some(way))
}

/// It is not put away after all. `stage`: the one it had before.
pub fn back(core: &Arc<Core>, id: ProjectId, stage: Stage) {
    core.learn(|model| {
        if let Ok(project) = model.project(&ProjectRef::Id(id)) {
            project.stage = stage;
        }
    });
}

/// Which panes of a project did not end.
pub enum Stays {
    All(Refusal),
    Some(Refusal),
}

/// Ends all that is open in a project that is on its way, and then nothing runs in it. `named`: the buffers whose text may
/// go. Only for who has `core.archives`.
pub async fn end_all(core: &Arc<Core>, id: ProjectId, named: Vec<u64>) -> Result<(), Stays> {
    let unsaved = Unsaved::Drop(About::Named(named));
    // Only an editor can refuse to end, so the others wait for them.
    let (editors, others) = core
        .look(|model| {
            let is_editor = |pane: &PaneId| {
                let found = model.look(*pane);
                found.is_ok_and(|(pane, _)| matches!(pane.content, Content::Editor(_)))
            };
            let panes = panes_of(model, id)?.into_iter();
            Ok::<(Vec<_>, Vec<_>), Refusal>(panes.partition(is_editor))
        })
        .map_err(Stays::All)?;
    (commands::have_started(core, &others).await).map_err(Stays::All)?;
    (commands::answer(core, &others).await).map_err(Stays::All)?;
    let closed = close(core, editors, unsaved.clone(), Busy::End).await;
    let closed = closed.map_err(Stays::All)?;
    if let Some((pane, _)) = closed.iter().find(|(_, how)| *how == Closed::Hidden) {
        let why = format!("pane {} did not end, so the project is still there", pane.0);
        return Err(Stays::All(Refusal::new(Reason::NotEmpty, why)));
    }
    let goes = core.look(|model| {
        let mut all = model.projects.iter();
        all.any(|one| one.id == id && one.stage.goes())
    });
    // Before the agents end, so that nobody hears that the one of a task did.
    match goes {
        true => tasks::cancel_all(core, id).await,
        false => tasks::put_away(core, id).await,
    }
    .map_err(Stays::Some)?;
    let there = core.look(|model| {
        let others = others.into_iter();
        others.filter(|pane| model.look(*pane).is_ok()).collect()
    });
    (close(core, there, unsaved, Busy::End).await).map_err(Stays::Some)?;
    let stage = core.act(|draft| {
        // A place for guests goes with its last pane.
        let Ok(project) = draft.model.project(&ProjectRef::Id(id)) else {
            return Ok(Stage::Archived);
        };
        match project.stage {
            Stage::Archiving | Stage::Removing => draft.model.put_away(&ProjectRef::Id(id)),
            // Somebody brought it back meanwhile.
            stage => Ok(stage),
        }
    });
    match stage.map_err(Stays::Some)? {
        Stage::Archiving | Stage::Removing => {
            let why = "something of the project still runs. To see it: kea worker list";
            Err(Stays::Some(Refusal::new(Reason::NotEmpty, why)))
        }
        Stage::Active | Stage::Archived | Stage::Removed => Ok(()),
    }
}

async fn unarchive(core: Arc<Core>, args: Unarchive) -> Result<Answer<Back>, Refusal> {
    let back = core.act(|draft| {
        let project = draft.model.project(&args.project)?;
        if project.stage.is_active() {
            return refuse(Reason::InvalidParams, "the project is not archived");
        }
        let (id, goes) = (project.id, project.stage.goes());
        if goes {
            draft.model.is_active(id)?;
        }
        let project = draft.model.project(&args.project)?;
        project.stage = Stage::Active;
        if let Some(tab) = project.tabs.first() {
            let tab = tab.id;
            return Ok(Back {
                project: id,
                tab,
                pane: None,
            });
        }
        let folder = project.folders.first().or(project.notes_folder.as_ref());
        let folder = folder.unwrap_or(&draft.home).clone();
        let (tab, pane) = commands::orchestrator_tab(&mut draft.model, id, folder)?;
        Ok(Back {
            project: id,
            tab,
            pane: Some(pane),
        })
    })?;
    let id = back.project;
    Ok(Answer {
        result: back,
        notices: cloud::hears_of_archive(&core, id).await,
    })
}

/// Ends what runs in the projects that are on their way, for as long as the server runs. Text that is not saved never goes
/// here: nobody named it. The project stays in the sidebar until somebody saved or closed it.
pub async fn run(core: Arc<Core>) {
    let mut revisions = core.revisions();
    let mut again = interval(AGAIN);
    again.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // As they were after the last try. The person hears of each one once.
    let mut tried: BTreeMap<ProjectId, Arc<Project>> = BTreeMap::new();
    let mut told: Vec<ProjectId> = Vec::new();
    loop {
        revisions.borrow_and_update();
        let on_their_way = || {
            core.look(|model| {
                let all = model.projects.iter();
                let all = all.filter(|one| matches!(one.stage, Stage::Archiving | Stage::Removing));
                all.map(|one| (one.id, one.clone())).collect::<Vec<_>>()
            })
        };
        let all = on_their_way();
        tried.retain(|id, _| all.iter().any(|(one, _)| one == id));
        told.retain(|id| all.iter().any(|(one, _)| one == id));
        for (id, project) in all {
            if tried.get(&id) == Some(&project) {
                continue;
            }
            let _alone = core.archives.0.lock().await;
            // A command can have done it meanwhile.
            if on_their_way().iter().all(|(one, _)| *one != id) {
                continue;
            }
            let ended = end_all(&core, id, Vec::new()).await;
            if let Some((_, now)) = on_their_way().into_iter().find(|(one, _)| *one == id) {
                tried.insert(id, now);
            }
            if ended.is_err() && !told.contains(&id) {
                told.push(id);
                tell(&core, &project).await;
            }
        }
        tokio::select! {
            // The sender is in `core`.
            _ = revisions.changed() => {}
            _ = again.tick() => tried.clear(),
            () = core.reaches(Phase::Stopping) => return,
        }
    }
}

/// The person hears why a project that they put away on another computer is still here.
async fn tell(core: &Arc<Core>, project: &Project) {
    let Ok(panes) = core.look(|model| panes_of(model, project.id)) else {
        return;
    };
    let files = match in_the_way(core, &panes).await {
        Ok(way) => way.texts,
        Err(_) => return,
    };
    // What only does not answer yet ends by itself.
    if files.is_empty() {
        return;
    }
    let files = names_of(files.into_iter().map(|(_, file)| file));
    let is = match project.stage.goes() {
        true => "removed",
        false => "archived",
    };
    let title = format!("{} is {is}, but not here yet", project.name);
    let text = format!(
        "Not saved on this computer: {files}. Save or close it, and the project goes from the sidebar"
    );
    notify::of_kea(core, &title, text).await;
}

/// Files with text that is not saved, for a person.
pub fn names_of(files: impl IntoIterator<Item = String>) -> String {
    let files = files.into_iter().map(|file| match &file[..] {
        "" => "a text without a name".to_owned(),
        _ => file,
    });
    files.collect::<Vec<_>>().join(", ")
}
