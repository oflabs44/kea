//! `project remote-control`: whether the person can follow the orchestrator of a project from another device, with what
//! its agent has for that. The project keeps the wish, and the link of the agent does it, so nothing is typed.
//!
//! The link says with each `message next` how it is, and gets there what to change, in the place of a message. Kea makes
//! it so once in each conversation, and not again: the person can end it there too.

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use kea_protocol::client::Kind;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Owner, PaneId, RemoteControl};
use serde_json::Value;
use tokio::time::timeout;

use crate::core::Core;
use crate::messages::Link;
use crate::model::{ProjectRef, Refusal, refuse};
use crate::opening::{FETCHES, busy};
use crate::pick::harmless;
use crate::registry::{Answer, Argument, Registry, fields};

/// The link gives up before that.
const SWITCHES: Duration = Duration::from_secs(30);
/// Claude Code can end it a moment after another conversation opened, so Kea looks for so long after it was right. The
/// link says how it is once a minute.
const SETTLES: Duration = Duration::from_secs(90);

/// Claude Code lets no program end the connection of one conversation.
const ENDS_IT: &str = "To end it, choose \"Disconnect this session\" in /remote-control there. Or archive the session on the phone, but Kea cannot tell that from a lost network, until that Claude starts again";

const NO_LINK: &str = "Kea cannot see it: only Claude Code has remote control, and only with the link of this Kea, from its next start after 'kea guide claude'";

const NOT_SAID: &str = "its link did not say it yet, or is older than this Kea, and then a new start of that Claude helps";

/// How it is in one agent, as its link says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    /// Nobody is connected, and nothing there can still connect.
    Off,
    /// A `/remote-control` is open there, and can still connect.
    Asked,
    On,
    /// Not connected now, but Claude Code can connect by itself, such as after a lost network.
    Unknown,
}

impl Connection {
    const ALL: [(Connection, &str); 4] = [
        (Connection::Off, "off"),
        (Connection::Asked, "asked"),
        (Connection::On, "on"),
        (Connection::Unknown, "unknown"),
    ];

    fn is(self, wanted: RemoteControl) -> bool {
        match wanted {
            RemoteControl::On => self == Connection::On,
            RemoteControl::Off => self == Connection::Off,
        }
    }

    /// Whether Kea does something without a command. For `off`, it can only say that somebody is connected.
    fn needs(self, wanted: RemoteControl) -> bool {
        match wanted {
            RemoteControl::On => self != Connection::On,
            RemoteControl::Off => self == Connection::On,
        }
    }

    /// Why it is not off.
    fn why(self) -> Option<&'static str> {
        match self {
            Connection::Off => None,
            Connection::Asked => Some("a /remote-control is open there, and can still connect"),
            Connection::On => Some("only the person can end this connection"),
            Connection::Unknown => Some(
                "it just started, or lost its connection, and Claude Code can connect again by itself",
            ),
        }
    }
}

impl Argument for Connection {
    fn kind() -> Kind {
        Kind::Choice(Connection::ALL.map(|(_, word)| word.to_owned()).into())
    }

    fn read(value: Value) -> Option<Connection> {
        let all = Connection::ALL.into_iter();
        let mut all = all.filter(|(_, word)| value == *word);
        all.next().map(|(is, _)| is)
    }

    fn write(self) -> Value {
        let mut all = Connection::ALL.into_iter();
        all.find(|(is, _)| *is == self)
            .map_or(Value::Null, |(_, word)| word.into())
    }
}

/// What the link of one agent says and does. Only in memory: a new server makes it so again.
pub struct Linked {
    link: Link,
    says: Connection,
    said: Instant,
    step: Step,
}

/// ```text
/// New -> Settles, when it is as the project wants it
/// New, Settles -> Given, when it is not
/// any -> Asked, by a command
/// Asked -> Given, when the link fetches it
/// Given -> Done, when the link says how it went
/// Given -> Asked, when the link did not do it, because the agent began to work
/// Settles, Done -> New, with another conversation
/// ```
enum Step {
    /// However long the first turn takes: nobody tried it yet.
    New,
    Settles(Instant),
    Asked,
    Given(RemoteControl),
    Done {
        to: RemoteControl,
        how: Result<(), String>,
    },
}

impl Step {
    /// Whether the link gets now that the project wants it `to`.
    fn is_due(&mut self, says: Connection, to: RemoteControl, now: Instant) -> bool {
        if matches!(self, Step::New) && says.is(to) {
            *self = Step::Settles(now);
        }
        match self {
            Step::Asked => true,
            Step::New => says.needs(to),
            Step::Settles(since) => says.needs(to) && now.duration_since(*since) < SETTLES,
            Step::Done { to: before, .. } => *before != to && says.needs(to),
            Step::Given(_) => false,
        }
    }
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
pub fn hear(core: &Core, link: &Link, says: Connection, why: Option<&str>, is_done: bool) {
    with(core, |all| {
        all.retain(|one| one.link.lives() && (one.link.pane != link.pane || one.is_of(link)));
        let now = Instant::now();
        let Some(one) = all.iter_mut().find(|one| one.is_of(link)) else {
            all.push(Linked {
                link: link.clone(),
                says,
                said: now,
                step: Step::New,
            });
            return;
        };
        let is_other = one.link.conversation != link.conversation;
        (one.link, one.says, one.said) = (link.clone(), says, now);
        match &one.step {
            Step::Given(to) if says.is(*to) => {
                one.step = Step::Done {
                    to: *to,
                    how: Ok(()),
                }
            }
            Step::Given(to) if let Some(why) = why => {
                one.step = Step::Done {
                    to: *to,
                    how: Err(harmless(why)),
                }
            }
            // Before it runs the command, it says `Asked`.
            Step::Given(RemoteControl::On) if says != Connection::Asked => one.step = Step::Asked,
            Step::Given(_) if is_done => one.step = Step::Asked,
            Step::Settles(_) | Step::Done { .. } if is_other => one.step = Step::New,
            _ => {}
        }
    });
    core.messages.wake();
}

/// For this link: what it changes now, and the name of the project. It gets it once.
pub fn take(core: &Core, link: &Link) -> Option<(RemoteControl, String)> {
    // Under one look, so that nobody takes the wish back between the two.
    core.look(|model| {
        let mut all = model.projects.iter();
        let project = all.find(|project| project.orchestrator == Some(link.pane))?;
        let to = project.remote_control?;
        with(core, |all| {
            let one = all.iter_mut().find(|one| one.is_of(link))?;
            let is_due = one.step.is_due(one.says, to, Instant::now());
            is_due.then(|| one.step = Step::Given(to))
        })?;
        Some((to, project.name.clone()))
    })
}

/// Why it is not off in this pane, in a sentence.
fn not_off(PaneId(pane): PaneId, says: Option<Connection>, why: &str) -> String {
    match says {
        Some(Connection::On) => format!("pane {pane} is still connected: {why}"),
        _ => format!("Kea does not know if pane {pane} is still connected: {why}"),
    }
}

/// The agents of the project that are connected, or can still become it, but not its orchestrator: one that was it
/// before stays connected.
fn others(core: &Core, project: &ProjectRef) -> Result<Vec<String>, Refusal> {
    core.look(|model| {
        let project = &model.projects[model.position(project)?];
        let saved = core.messages.read(model);
        let panes = project.panes().map(|pane| pane.id);
        // One whose link names no conversation has no remote control, such as Pi.
        let panes = panes.filter(|pane| {
            project.orchestrator != Some(*pane) && saved.conversation_in(*pane).is_some()
        });
        let open = panes.filter_map(|pane| {
            let says = in_pane(core, pane, |one| match one.step {
                // It can be about to run it.
                Step::Given(RemoteControl::On) if one.says == Connection::Off => Connection::Asked,
                _ => one.says,
            });
            let why = says.map_or(Some(NOT_SAID), Connection::why)?;
            Some(not_off(pane, says, why))
        });
        Ok(open.collect())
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
        /// How it is there, as its agent said last. `asked`: a /remote-control is open there. `unknown`: not connected now, but it can connect again by itself. Not there: Kea cannot see it
        now: Option<Connection>,
        /// So many seconds ago the agent said that. It says it once a minute, and not while it works
        age: Option<u64>,
        /// Why it is not known, or not as the project wants it, also in its other agents after `off`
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
    let found = pane.and_then(|at| {
        in_pane(core, at, |one| {
            let why = match (&one.step, wants) {
                (Step::Asked | Step::Given(_), _) => Some("it changes when the agent rests"),
                (_, Some(RemoteControl::Off)) => one.says.why(),
                (Step::Done { how: Err(why), .. }, _) => Some(why.as_str()),
                (Step::New | Step::Settles(_) | Step::Done { how: Ok(()), .. }, _) => None,
            };
            let why = why.filter(|_| wants.is_none_or(|to| !one.says.is(to)));
            (
                one.says,
                one.said.elapsed().as_secs(),
                why.map(str::to_owned),
            )
        })
    });
    let (now, age, why) = match (pane, found) {
        (_, Some((now, age, why))) => (Some(now), Some(age), why),
        (Some(_), None) => (None, None, Some(NO_LINK.to_owned())),
        (None, None) => {
            let why =
                "the project has no orchestrator now. Its next one gets what the project wants";
            (None, None, Some(why.to_owned()))
        }
    };
    let mut all: Vec<String> = why.into_iter().collect();
    if wants == Some(RemoteControl::Off) {
        all.extend(others(core, project)?);
    }
    Ok(Is {
        wants,
        pane,
        now,
        age,
        why: (!all.is_empty()).then(|| all.join("; ")),
    })
}

/// Fails unless the links saw that it is so.
async fn make_it_so(core: &Core, project: &ProjectRef, to: RemoteControl) -> Result<(), Refusal> {
    let pane = core.look(|model| {
        let at = model.position(project)?;
        Ok::<_, Refusal>(model.projects[at].orchestrator)
    })?;
    let failed = match pane {
        Some(pane) => switched(core, pane, to).await.err(),
        None => None,
    };
    let failed = failed.map(|(reason, why)| (reason, why, pane));
    if to == RemoteControl::On {
        let Some((reason, why, _)) = failed else {
            return Ok(());
        };
        let why = format!(
            "it is on for the project, but Kea did not see it go on in this conversation: {why}"
        );
        return refuse(reason, why);
    }
    let others = others(core, project)?;
    let reason = match &failed {
        Some((reason, ..)) => *reason,
        None if others.is_empty() => return Ok(()),
        None => Reason::NoAnswer,
    };
    let leads = failed.and_then(|(_, why, pane)| {
        let says = in_pane(core, pane?, |one| one.says);
        Some(not_off(pane?, says, &why))
    });
    let all: Vec<String> = leads.into_iter().chain(others).collect();
    let all = all.join("; ");
    refuse(
        reason,
        format!("it is off for the project, but {all}. {ENDS_IT}"),
    )
}

/// The orchestrator does it now. Else why its link did not see that it is so.
async fn switched(core: &Core, pane: PaneId, to: RemoteControl) -> Result<(), (Reason, String)> {
    // Also what the link said a moment ago can be old, so it looks again itself.
    let asks = |one: &mut Linked| one.step = Step::Asked;
    if in_pane(core, pane, asks).is_none() {
        return Err((Reason::NoLink, NO_LINK.to_owned()));
    }
    core.messages.wake();
    let is_busy = || {
        let why = core.look(|model| busy(core, model, pane))?;
        let why = format!("{why}, and Kea looks again when it rests");
        Some((Reason::Running, why))
    };
    if let Some(busy) = is_busy() {
        return Err(busy);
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
    let not_at_prompt = || {
        let why = "the agent is not at its prompt, or a dialog is open there, and Kea looks again when it rests";
        is_busy().unwrap_or_else(|| (Reason::Running, why.to_owned()))
    };
    let is_fetched = timeout(FETCHES, until(|step| !matches!(step, Step::Asked))).await;
    if is_fetched.is_err() {
        return Err(not_at_prompt());
    }
    let _ = timeout(SWITCHES, until(|step| !matches!(step, Step::Given(_)))).await;
    let how = in_pane(core, pane, |one| match &one.step {
        Step::Done { to: done, how } if *done == to => {
            Some(how.clone().map_err(|why| match (to, one.says.why()) {
                (RemoteControl::Off, Some(why)) => why.to_owned(),
                _ => why,
            }))
        }
        // It began to work in this moment.
        Step::Asked => None,
        _ => Some(Err("the agent did not say how it went".to_owned())),
    });
    match how {
        Some(Some(how)) => how.map_err(|why| (Reason::NoAnswer, why)),
        Some(None) => Err(not_at_prompt()),
        None => Err((Reason::NoAnswer, "the agent ended".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_after_it_was_right_the_time_to_look_ends() {
        let (on, now) = (RemoteControl::On, Instant::now());
        let after = |seconds| now + Duration::from_secs(seconds);
        // The first turn took ten minutes.
        assert!(Step::New.is_due(Connection::Off, on, after(600)));
        // Another conversation opened, and Claude Code ends the connection a moment later.
        let mut step = Step::New;
        assert!(!step.is_due(Connection::On, on, after(600)));
        assert!(step.is_due(Connection::Unknown, on, after(660)));
        // The person ended it.
        assert!(!step.is_due(Connection::Off, on, after(700)));
        // Without a command, `off` says only that somebody is connected.
        assert!(!Step::New.is_due(Connection::Unknown, RemoteControl::Off, now));
        assert!(Step::New.is_due(Connection::On, RemoteControl::Off, now));
    }
}
