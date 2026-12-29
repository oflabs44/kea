//! `agent open`: another conversation in the pane of an agent that runs. The link of the agent opens it, in the same
//! process, so its role, its tasks, what somebody has half typed there, and what the agent runs in the background stay.
//!
//! The link gets it from `message next`, in the place of a message. So it never comes between a message and its turn.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use kea_protocol::rpc::Reason;
use kea_protocol::state::{PaneId, Status};
use tokio::time::timeout;

use crate::core::{Core, Phase};
use crate::messages::{Link, NO_AGENT, change_link};
use crate::model::{Model, PaneRef, Refusal, refuse};
use crate::pick::harmless;
use crate::registry::{Answer, Registry, fields};
use crate::resume::is_id;

/// An agent that rests fetches it at once, or within a second when a turn just ended.
pub const FETCHES: Duration = Duration::from_secs(5);
/// Claude Code needs some 100 ms, and more for a long conversation.
const OPENS: Duration = Duration::from_secs(30);

/// Only in memory. What the link did not fetch is gone with the command that asked: nothing opens when nobody waits for
/// it any more.
pub struct Opening {
    pane: PaneId,
    conversation: String,
    state: State,
}

/// ```text
/// Asked -> Given, when the link fetches it
/// Given -> Over, when the link says how it went
/// Given -> Left, when the command that asked ends before that
/// ```
///
/// One that is left goes when the link says how it went, or ends. Until then nobody else gets this conversation.
#[derive(Clone, PartialEq)]
enum State {
    Asked,
    Given(Link),
    Left(Link),
    /// With why it did not open.
    Over(Result<(), String>),
}

/// What somebody who asked hears.
enum Went {
    /// The link said how it went.
    Said(Result<(), String>),
    NotFetched,
    /// The link had it, and said nothing.
    Unknown,
}

/// The one that asked for it, as long as it waits.
struct Asks<'a> {
    core: &'a Core,
    pane: PaneId,
}

impl Asks<'_> {
    fn state(&self) -> State {
        let mut state = State::Asked;
        change(self.core, self.pane, |now| state = now.clone());
        state
    }

    async fn over(&self) -> Result<(), String> {
        let mut changes = self.core.messages.changes();
        loop {
            changes.borrow_and_update();
            if let State::Over(how) = self.state() {
                return how;
            }
            // The sender is in `core`.
            let _ = changes.changed().await;
        }
    }
}

impl Drop for Asks<'_> {
    fn drop(&mut self) {
        let all = &self.core.messages.openings;
        let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(at) = all.iter().position(|one| one.pane == self.pane) else {
            return;
        };
        match &all[at].state {
            State::Given(link) => all[at].state = State::Left(link.clone()),
            State::Asked | State::Left(_) | State::Over(_) => drop(all.remove(at)),
        }
    }
}

fn change(core: &Core, pane: PaneId, change: impl FnOnce(&mut State)) {
    let all = &core.messages.openings;
    let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(one) = all.iter_mut().find(|one| one.pane == pane) {
        change(&mut one.state);
    }
}

/// Whether it can still open there: the agent did not end meanwhile.
fn is_on(one: &Opening) -> bool {
    !matches!(&one.state, State::Left(link) if !link.lives())
}

/// The pane where this conversation opens just now.
pub fn pane_for(core: &Core, conversation: &str) -> Option<PaneId> {
    let all = &core.messages.openings;
    let all = all.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = all.iter().filter(|one| is_on(one));
    all.find(|one| one.conversation == conversation)
        .map(|one| one.pane)
}

/// For this link: what it opens now. It gets it once.
pub fn take(core: &Core, link: &Link) -> Option<String> {
    let all = &core.messages.openings;
    let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
    let one = (all.iter_mut()).find(|one| one.pane == link.pane && one.state == State::Asked)?;
    one.state = State::Given(link.clone());
    Some(one.conversation.clone())
}

/// This link is done with what it got: it has that conversation now, or not, and then this is `why`.
pub fn settle(core: &Core, link: &Link, why: &str) {
    let all = &core.messages.openings;
    let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
    let has_it = |one: &Opening| match &one.state {
        State::Given(by) | State::Left(by) => by.is_same_agent(link),
        State::Asked | State::Over(_) => false,
    };
    let Some(at) = all.iter().position(has_it) else {
        return;
    };
    if matches!(all[at].state, State::Left(_)) {
        all.remove(at);
        return;
    }
    let is_open = link.conversation.as_ref() == Some(&all[at].conversation);
    all[at].state = State::Over(is_open.then_some(()).ok_or_else(|| why.to_owned()));
    drop(all);
    core.messages.wake();
}

pub fn add(all: &mut Registry) {
    all.add_wait(
        "agent.open",
        "Opens another conversation in the pane of a Claude Code that rests, in the same process: what is half typed, \
         what runs in the background, its tasks, and its role stay. The one before stays in its file",
        open,
    );
    all.add_work(
        "agent.opened",
        "For the link in an agent: how it went with the conversation that 'message next' named",
        opened,
    );
}

fields! {
    struct Opens {
        /// The pane of the agent
        pane: PaneRef,
        /// The ID of the conversation. 'kea pane again' says which one a pane has
        conversation: String,
    }

    struct Before {
        /// The ID of the conversation that the pane had until now, to go back
        before: String,
    }

    struct Done {
        /// The ID of the conversation
        conversation: String,
        /// Why it did not open
        why: Option<String>,
    }

    struct Nothing {}
}

/// Whether the agent rests, and which conversation it has.
fn rests(core: &Core, pane: PaneId) -> Result<String, Refusal> {
    core.look(|model| {
        let saved = core.messages.read(model);
        if saved.agent_in(pane, model).is_none() {
            return refuse(Reason::NoLink, NO_AGENT);
        }
        let Some(now) = saved.conversation_in(pane) else {
            let why = "the link of this agent cannot open another conversation. Claude Code can, after 'kea guide claude' and a new start";
            return refuse(Reason::NoLink, why);
        };
        match busy(core, model, pane) {
            Some(why) => refuse(Reason::Running, format!("{why}. Try again later")),
            None => Ok(now.to_owned()),
        }
    })
}

/// Why the link of an agent can change nothing there now.
pub fn busy(core: &Core, model: &Model, pane: PaneId) -> Option<&'static str> {
    let mut all = model.shown_statuses().into_iter();
    let says = all.find(|says| says.pane == pane);
    match says.map(|says| says.reported.status) {
        Some(Status::Working) => Some("the agent works"),
        Some(Status::Blocked { .. }) => Some("the agent waits for an answer of the person"),
        _ if core.messages.read(model).is_stopped(pane) => Some(
            "somebody stopped this agent with Esc, and can want to say something first, so it waits until somebody types to it",
        ),
        Some(Status::Idle | Status::Done | Status::Error) | None => None,
    }
}

/// Two agents must not go on with the same conversation: none of them sees what the other one does.
fn is_nowhere_else(core: &Core, pane: PaneId, conversation: &str) -> Result<(), Refusal> {
    let other = core.look(|model| {
        let saved = core.messages.read(model);
        let linked = saved.panes_with(conversation).find(|other| *other != pane);
        linked.or_else(|| {
            // One whose link says nothing, or that has none.
            let mut all = model.terminals_that_run().into_iter();
            let is_it = |(other, terminal): &(PaneId, _)| {
                *other != pane
                    && saved.conversation_in(*other).is_none()
                    && core.resumes.of(terminal).is_some_and(|again| {
                        again
                            .goes_on_with()
                            .is_some_and(|(_, id)| id == conversation)
                    })
            };
            all.find(is_it).map(|(other, _)| other)
        })
    });
    match other {
        None => Ok(()),
        Some(PaneId(other)) => {
            let why = format!(
                "this conversation is open in pane {other}, and two agents must not go on with it"
            );
            refuse(Reason::InUse, why)
        }
    }
}

async fn open(core: Arc<Core>, args: Opens) -> Result<Answer<Before>, Refusal> {
    let Opens { pane, conversation } = args;
    if !is_id(&conversation) {
        return refuse(Reason::InvalidParams, "this is no ID of a conversation");
    }
    let pane = core.look(|model| model.resolve(&pane))?;
    let before = rests(&core, pane)?;
    if before == conversation {
        return Ok(Before { before }.into());
    }
    let asks = {
        let all = &core.messages.openings;
        let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(is_on);
        if all
            .iter()
            .any(|one| one.pane == pane || one.conversation == conversation)
        {
            let why = "another command opens this conversation, or one in this pane, just now";
            return refuse(Reason::InUse, why);
        }
        all.push(Opening {
            pane,
            conversation: conversation.clone(),
            state: State::Asked,
        });
        Asks { core: &core, pane }
    };
    // After it is in the list, so that of two commands for the same one, the second always sees the first.
    is_nowhere_else(&core, pane, &conversation)?;
    core.messages.wake();
    let over = async {
        if let Ok(over) = timeout(FETCHES, asks.over()).await {
            return Went::Said(over);
        }
        // From here on, the link does not get it any more.
        let mut is_given = false;
        change(&core, pane, |state| match state {
            State::Asked => *state = State::Over(Err(String::new())),
            State::Given(_) | State::Left(_) | State::Over(_) => is_given = true,
        });
        if !is_given {
            return Went::NotFetched;
        }
        let over = timeout(OPENS, asks.over()).await;
        over.map_or(Went::Unknown, Went::Said)
    };
    let went = tokio::select! {
        went = over => went,
        () = core.reaches(Phase::Stopping) => Went::Unknown,
    };
    if !matches!(went, Went::Said(Ok(())) | Went::Unknown) {
        // A person who began to type there is the better reason.
        rests(&core, pane)?;
    }
    match went {
        Went::Said(Ok(())) => Ok(Before { before }.into()),
        Went::Said(Err(why)) => {
            let why = format!("the agent did not open it, and goes on with its own: {why}");
            refuse(Reason::InvalidParams, why)
        }
        Went::NotFetched => {
            let why = "nothing changed: the agent is not at its prompt. A dialog can be open there, or something works in its background";
            refuse(Reason::Running, why)
        }
        Went::Unknown => {
            let PaneId(pane) = pane;
            let why = format!(
                "nobody knows if it opened. 'kea pane again {pane}' says which conversation the pane has"
            );
            refuse(Reason::NoAnswer, why)
        }
    }
}

async fn opened(core: Arc<Core>, args: Done) -> Result<Answer<Nothing>, Refusal> {
    let Done { conversation, why } = args;
    if !is_id(&conversation) {
        return refuse(Reason::InvalidParams, "this is no ID of a conversation");
    }
    let is_open = why.is_none();
    let link = change_link(&core, move |now, _| {
        if is_open {
            *now = Some(conversation);
        }
    })
    .await?;
    let why: String = harmless(&why.unwrap_or_default())
        .chars()
        .take(300)
        .collect();
    settle(&core, &link, &why);
    Ok(Nothing {}.into())
}
