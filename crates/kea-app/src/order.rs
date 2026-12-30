//! Keeps what a person does in its order. An action such as a split gives the keys to another pane, and
//! that pane is there only when the server has answered. What a person types until then is for it.

use kea_client::{PaneId, Refused, TabId};
use serde_json::{Map, Value};

use crate::command::Action;
use crate::keys::Typed;
use crate::link::{Answer, Ended};
use crate::machine::{At, On};
use crate::panel::Choice;

/// The window says that it waits only after this time, in seconds. Mostly it is over before.
const SLOW: f64 = 0.3;
/// After this time, the keys go to the pane that has the focus: a lost answer does not hold them for
/// ever. The server gives a program 5 seconds to end, and a close waits for that. A close that needs longer loses the keys that came after it.
const LONGEST: f64 = 8.0;
/// So many things are kept. A key that is held for all of [`LONGEST`] is less.
const MOST: usize = 1000;

/// `Direct` becomes `Waits` with an action that gives the keys to another pane, and that becomes `Direct`
/// with its answer, after [`LONGEST`], or with a click that comes before any key.
pub enum Order {
    /// What a person does happens at once.
    Direct,
    Waits(Wait),
}

pub struct Wait {
    to: To,
    /// The one that does the action.
    machine: At,
    answer: Answer,
    /// On the clock of the window.
    since: f64,
    /// For [`SLOW`].
    is_slow: bool,
    kept: Vec<Did>,
}

/// Where the keys go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum To {
    NewPane,
    /// The editor that a link opened, in whatever tab. A link to something else leaves them where they are.
    Linked,
    NewTab,
    /// An empty pane, where a program starts.
    Start(PaneId),
    /// A hidden pane that comes back to a tab.
    Back(PaneId),
    /// The pane that has the focus after this, such as when one is closed.
    Next,
}

/// What a person did.
#[derive(Debug)]
pub enum Did {
    Text(String),
    Paste(String),
    Key(kea_term::Key),
    Chose(Choice),
}

impl Did {
    /// A key as it was typed. A copy and a paste are of the window.
    pub fn typed(typed: Typed) -> Option<Did> {
        match typed {
            Typed::Text(text) => Some(Did::Text(text)),
            Typed::Key(key) => Some(Did::Key(key)),
            Typed::Copy | Typed::Paste => None,
        }
    }
}

/// What becomes of it.
pub enum Taken {
    Now(Did),
    Kept,
    /// There is no room for more.
    Dropped,
}

/// How the waiting ended.
#[derive(Debug, PartialEq)]
pub enum End {
    /// The keys go to this tab and this pane. Without one, they go to the pane that has the focus.
    Goes(At, Option<On<TabId>>, Option<On<PaneId>>),
    /// The server did not do it, and this is why.
    Refused(Refused),
    /// No answer came.
    Late,
    /// The connection ended.
    Lost,
}

impl Order {
    /// The keys wait for this answer. An action before it that still waits counts more.
    pub fn wait(&mut self, to: To, machine: At, answer: Answer, now: f64) {
        if let Order::Direct = self {
            *self = Order::Waits(Wait {
                to,
                machine,
                answer,
                since: now,
                is_slow: false,
                kept: Vec::new(),
            });
        }
    }

    pub fn take(&mut self, did: Did) -> Taken {
        match self {
            Order::Direct => Taken::Now(did),
            // An Enter too much after the choice in the panel. The pane that comes back can hold a
            // question of an agent, and nobody has seen it yet.
            Order::Waits(wait)
                if matches!(wait.to, To::Back(_))
                    && wait.kept.is_empty()
                    && matches!(&did, Did::Key(key) if *key == kea_term::Key::ENTER) =>
            {
                Taken::Kept
            }
            Order::Waits(wait) if wait.kept.len() < MOST => {
                wait.kept.push(did);
                Taken::Kept
            }
            Order::Waits(_) => Taken::Dropped,
        }
    }

    /// Somebody clicked elsewhere. With no key before that, nothing has to wait.
    /// Nor does one machine wait for another: then the keys before it are dropped. True: some were.
    pub fn click(&mut self, machine: At) -> bool {
        let Order::Waits(wait) = self else {
            return false;
        };
        let drops = !wait.kept.is_empty();
        if drops && wait.machine == machine {
            return false;
        }
        *self = Order::Direct;
        drops
    }

    /// Ends the waiting when it is over. Gives what was kept, which the caller does now, in this order.
    pub fn settle(&mut self, now: f64) -> Option<(End, Vec<Did>, Map<String, Value>)> {
        let Order::Waits(wait) = self else {
            return None;
        };
        let mut did = Map::new();
        let end = match wait.answer.take() {
            Some(Ended::Did(result)) => {
                let end = wait.to.goes(wait.machine, &result);
                did = result;
                end
            }
            Some(Ended::Refused(why)) => End::Refused(why),
            Some(Ended::Lost) => End::Lost,
            None if now >= wait.since + LONGEST => End::Late,
            None => return None,
        };
        let kept = std::mem::take(&mut wait.kept);
        *self = Order::Direct;
        Some((end, kept, did))
    }

    /// Whether what [`Order::says`] gives has changed, and when to look again.
    pub fn look(&mut self, now: f64) -> (bool, Option<f64>) {
        let Order::Waits(wait) = self else {
            return (false, None);
        };
        let slow = wait.since + SLOW;
        let is_slow = now >= slow;
        let was_slow = std::mem::replace(&mut wait.is_slow, is_slow);
        let next = if is_slow { wait.since + LONGEST } else { slow };
        (is_slow != was_slow, Some(next))
    }

    pub fn waits(&self) -> bool {
        matches!(self, Order::Waits(_))
    }

    /// The next key is for an empty pane that is not there yet.
    pub fn awaits_empty(&self) -> bool {
        let Order::Waits(wait) = self else {
            return false;
        };
        match wait.kept.last() {
            None => matches!(wait.to, To::NewPane | To::NewTab),
            Some(Did::Chose(Choice::Act(action))) => {
                matches!(action, Action::Split(_) | Action::NewTab)
            }
            Some(Did::Chose(Choice::NewTab(_))) => true,
            Some(_) => false,
        }
    }

    /// For the person, when it takes long.
    pub fn says(&self) -> Option<&'static str> {
        match self {
            Order::Waits(wait) if wait.is_slow => Some(match wait.to {
                To::NewPane => "Opening a pane… What you type goes there.",
                To::Linked => "Opening the file…",
                To::NewTab => "Opening a tab… What you type goes there.",
                To::Start(_) => "Starting… What you type goes to the program.",
                To::Back(_) => "Bringing the pane back… What you type goes there.",
                To::Next => "Going to the next pane… What you type goes there.",
            }),
            Order::Waits(_) | Order::Direct => None,
        }
    }
}

impl To {
    /// `result`: of the command.
    pub fn goes(self, machine: At, result: &Map<String, Value>) -> End {
        let id = |name| result.get(name).and_then(Value::as_u64);
        let tab = id("tab").map(|tab| machine.on(TabId(tab)));
        match self {
            To::NewPane => End::Goes(
                machine,
                None,
                id("pane").map(|pane| machine.on(PaneId(pane))),
            ),
            To::Linked => End::Goes(
                machine,
                tab,
                id("pane").map(|pane| machine.on(PaneId(pane))),
            ),
            To::NewTab => End::Goes(machine, tab, None),
            To::Start(pane) => End::Goes(machine, None, Some(machine.on(pane))),
            To::Back(pane) => End::Goes(machine, tab, Some(machine.on(pane))),
            To::Next => End::Goes(machine, None, None),
        }
    }
}
