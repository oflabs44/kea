//! `project remote-control`: whether the person can follow the orchestrator of a project from another device, with what
//! its agent has for that. The project keeps the wish, and the link of the agent does it, so nothing is typed.
//!
//! The link says with each `message next` how it is, and gets there what to change, in the place of a message. Kea makes
//! it so once in each conversation, and not again: the person can end it there too.

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use kea_protocol::rpc::Reason;
use kea_protocol::state::{Owner, PaneId, RemoteControl};
use tokio::time::timeout;

use crate::core::Core;
use crate::messages::Link;
use crate::model::{ProjectRef, Refusal, refuse};
use crate::opening::{FETCHES, busy};
use crate::pick::harmless;
use crate::registry::{Answer, Registry, fields};

/// The link gives up before that.
const SWITCHES: Duration = Duration::from_secs(30);
/// Claude Code can end it a moment after another conversation opened. The link says how it is once a minute.
const SETTLES: Duration = Duration::from_secs(90);

/// Claude Code lets no program end the connection of one conversation.
const ENDS_IT: &str = "To end it, choose \"Disconnect this session\" in /remote-control there, or archive the session on the phone";

const NO_LINK: &str = "Kea cannot see it: only Claude Code has remote control, and only with the link of this Kea, from its next start after 'kea guide claude'";

/// What the link of one agent says and does. Only in memory: a new server makes it so again.
pub struct Linked {
    link: Link,
    says: RemoteControl,
    said: Instant,
    step: Step,
}

/// ```text
/// New -> Given, when it is not as the project wants it
/// any -> Asked, by a command
/// Asked -> Given, when the link fetches it
/// Given -> Done, when the link says how it went
/// Done -> New, with another conversation
/// ```
enum Step {
    New(Instant),
    Asked,
    Given(RemoteControl),
    Done {
        to: RemoteControl,
        how: Result<(), String>,
    },
}

fn with<R>(core: &Core, look: impl FnOnce(&mut Vec<Linked>) -> R) -> R {
    let all = &core.messages.linked;
    look(&mut all.lock().unwrap_or_else(PoisonError::into_inner))
}

fn in_pane<R>(core: &Core, pane: PaneId, look: impl FnOnce(&mut Linked) -> R) -> Option<R> {
    with(core, |all| {
        let one = all.iter_mut().find(|one| one.link.pane == pane);
        one.filter(|one| one.link.lives()).map(look)
    })
}

/// The link says how it is. `is_done`: it does one after the other, so it is done with what it got.
pub fn hear(core: &Core, link: &Link, says: RemoteControl, why: Option<&str>, is_done: bool) {
    with(core, |all| {
        all.retain(|one| one.link.lives() && (one.link.pane != link.pane || one.is_of(link)));
        let now = Instant::now();
        let Some(one) = all.iter_mut().find(|one| one.is_of(link)) else {
            all.push(Linked {
                link: link.clone(),
                says,
                said: now,
                step: Step::New(now),
            });
            return;
        };
        let is_other = one.link.conversation != link.conversation;
        (one.link, one.says, one.said) = (link.clone(), says, now);
        match &one.step {
            Step::Given(to) if *to == says || why.is_some() || is_done => {
                let why = || harmless(why.unwrap_or("it did not say why"));
                let how = (*to == says).then_some(()).ok_or_else(why);
                one.step = Step::Done { to: *to, how };
            }
            Step::Done { .. } if is_other => one.step = Step::New(now),
            _ => {}
        }
    });
    core.messages.wake();
}

/// For this link: what it changes now, and the name of the project. It gets it once.
pub fn take(core: &Core, link: &Link) -> Option<(RemoteControl, String)> {
    let (to, name) = core.look(|model| {
        let mut all = model.projects.iter();
        let project = all.find(|project| project.orchestrator == Some(link.pane))?;
        Some((project.remote_control?, project.name.clone()))
    })?;
    with(core, |all| {
        let one = all.iter_mut().find(|one| one.is_of(link))?;
        let is_due = match &one.step {
            Step::Asked => true,
            Step::New(since) => one.says != to && since.elapsed() < SETTLES,
            Step::Done { to: before, .. } => *before != to && one.says != to,
            Step::Given(_) => false,
        };
        is_due.then(|| one.step = Step::Given(to))?;
        Some((to, name))
    })
}

impl Linked {
    fn is_of(&self, link: &Link) -> bool {
        self.link.is_same_agent(link)
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "project.remote-control",
        "Switches the remote control of Claude Code on or off for the orchestrator of a project, now and at each later \
         start, so that the person can follow it from their phone. Without 'on' or 'off', it says how it is. An agent \
         may switch it only when the person asked for that. It is done only when this does not fail: while the agent \
         works, it is kept, and happens when the agent rests. A connection that is open, only the person can end: \
         then 'off' fails and says how",
        switch,
    );
}

fields! {
    struct Switches {
        /// The project
        project: ProjectRef,
        /// What it is from now on
        to: Option<RemoteControl>,
    }

    struct Is {
        /// What the project wants. Not there: nobody said it, and Kea leaves it alone
        wants: Option<RemoteControl>,
        /// The pane of the orchestrator
        pane: Option<PaneId>,
        /// How it is there, as its agent said last. Not there: Kea cannot see it
        now: Option<RemoteControl>,
        /// So many seconds ago the agent said that. It says it once a minute, and not while it works
        age: Option<u64>,
        /// Why it is not known, or not as the project wants it
        why: Option<String>,
    }
}

async fn switch(core: Arc<Core>, args: Switches) -> Result<Answer<Is>, Refusal> {
    let Switches { project, to } = args;
    let id = core.look(|model| {
        let project = &model.projects[model.position(&project)?];
        if let Owner::Guest { .. } = project.owner {
            let why =
                "this is a place for a project of another machine, and its orchestrator is there";
            return refuse(Reason::InvalidParams, why);
        }
        Ok(project.id)
    })?;
    let project = ProjectRef::Id(id);
    if let Some(to) = to {
        core.act(|draft| {
            draft.model.project(&project)?.remote_control = Some(to);
            Ok(())
        })?;
        make_it_so(&core, &project, to).await?;
    }
    Ok(is(&core, &project)?.into())
}

fn is(core: &Core, project: &ProjectRef) -> Result<Is, Refusal> {
    let (wants, pane) = core.look(|model| {
        let project = &model.projects[model.position(project)?];
        Ok::<_, Refusal>((project.remote_control, project.orchestrator))
    })?;
    let Some(at) = pane else {
        let why = "the project has no orchestrator now. Its next one gets what the project wants";
        return Ok(Is {
            wants,
            pane,
            now: None,
            age: None,
            why: Some(why.to_owned()),
        });
    };
    let found = in_pane(core, at, |one| {
        let why = match &one.step {
            Step::Done { how: Err(why), .. } => Some(why.clone()),
            Step::Asked | Step::Given(_) => Some("it changes when the agent rests".to_owned()),
            Step::New(_) | Step::Done { how: Ok(()), .. } => None,
        };
        let why = why.filter(|_| wants != Some(one.says));
        (one.says, one.said.elapsed().as_secs(), why)
    });
    let (now, age, why) = match found {
        Some((now, age, why)) => (Some(now), Some(age), why),
        None => (None, None, Some(NO_LINK.to_owned())),
    };
    Ok(Is {
        wants,
        pane,
        now,
        age,
        why,
    })
}

/// Fails unless the link saw that it is so.
async fn make_it_so(core: &Core, project: &ProjectRef, to: RemoteControl) -> Result<(), Refusal> {
    let pane = core.look(|model| {
        let at = model.position(project)?;
        Ok::<_, Refusal>(model.projects[at].orchestrator)
    })?;
    let Some(pane) = pane else {
        return Ok(());
    };
    let not_yet = |reason, why: &str| {
        let says = in_pane(core, pane, |one| one.says);
        let why = match (to, says) {
            (RemoteControl::On, _) => {
                format!(
                    "it is on for the project, but Kea did not see it go on in this conversation: {why}"
                )
            }
            (RemoteControl::Off, Some(RemoteControl::On)) => {
                format!(
                    "it is off for the project, but this conversation is still connected: {why}. {ENDS_IT}"
                )
            }
            (RemoteControl::Off, _) => {
                format!(
                    "it is off for the project, but Kea does not know if this conversation is still connected: {why}. {ENDS_IT}"
                )
            }
        };
        refuse(reason, why)
    };
    // Also what the link said a moment ago can be old, so it looks again itself.
    let asks = |one: &mut Linked| one.step = Step::Asked;
    if in_pane(core, pane, asks).is_none() {
        return not_yet(Reason::NoLink, NO_LINK);
    }
    core.messages.wake();
    if let Some(why) = core.look(|model| busy(core, model, pane)) {
        return not_yet(
            Reason::Running,
            &format!("{why}, and Kea looks again when it rests"),
        );
    }
    let mut changes = core.messages.changes();
    let mut until = async |is_over: fn(&Step) -> bool| {
        loop {
            changes.borrow_and_update();
            if in_pane(core, pane, |one| is_over(&one.step)) != Some(false) {
                return;
            }
            // The sender is in `core`.
            let _ = changes.changed().await;
        }
    };
    let is_fetched = timeout(FETCHES, until(|step| !matches!(step, Step::Asked))).await;
    if is_fetched.is_err() {
        let why = "the agent is not at its prompt, or a dialog is open there, and Kea looks again when it rests";
        return not_yet(Reason::Running, why);
    }
    let _ = timeout(SWITCHES, until(|step| !matches!(step, Step::Given(_)))).await;
    let how = in_pane(core, pane, |one| match &one.step {
        Step::Done { to: done, how } if *done == to => how.clone(),
        _ => Err("the agent did not say how it went".to_owned()),
    });
    match how {
        Some(Ok(())) => Ok(()),
        Some(Err(why)) => not_yet(Reason::NoAnswer, &why),
        None => not_yet(Reason::NoAnswer, "the agent ended"),
    }
}
