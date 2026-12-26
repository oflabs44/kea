//! The notifications of the servers in this window: which of them have a card, and the list behind the bell. The list is
//! that of the servers, and nothing of it is kept here.

use kea_client::{Level, Notification, NotificationState, PaneId, Sender};
use kea_nvim::talk::{self, Note, Says};

use crate::link::Answer;
use crate::machine::{At, On};

/// One that an agent, a script, or a plugin sent, or an old one of an editor, as a card.
#[derive(Clone, PartialEq)]
pub struct Sent {
    pub id: On<u64>,
    /// Who says it.
    pub who: String,
    pub one: Notification,
    /// `None`: nobody read them yet.
    pub details: Option<String>,
}

/// Where it has a card. An editor shows its own ones, so they are not here.
pub struct Placed {
    pub id: On<u64>,
    /// `None`: in the corner of the window.
    pub pane: Option<On<PaneId>>,
    pub details: Option<String>,
}

impl Placed {
    pub fn new(id: On<u64>, pane: Option<On<PaneId>>) -> Placed {
        let details = None;
        Placed { id, pane, details }
    }
}

/// What the window waits for.
pub enum For {
    Details,
    /// The command of the action with this number, from 1. With the pane that had the keys then, and the time.
    Does(u64, Option<On<PaneId>>, f64),
}

#[derive(Default)]
pub struct Notices {
    pub placed: Vec<Placed>,
    pub asks: Vec<(On<u64>, For, Answer)>,
}

impl Sent {
    pub fn note(&self) -> Note {
        let one = &self.one;
        let mut details = match (&self.details, one.has_details) {
            (Some(details), _) => details.clone(),
            (None, true) => "\u{2026}".to_owned(),
            (None, false) => String::new(),
        };
        // Kea's own buttons say enough.
        if !matches!(one.from, Sender::Kea { .. }) {
            for action in &one.actions {
                let words = action.command.join(" ");
                details += &format!("\n{}: kea {words}", action.label);
            }
        }
        Note {
            number: one.id,
            level: level(one.level),
            says: Says {
                title: one.title.clone(),
                text: one.text.clone().unwrap_or_default(),
                details: details.trim_start_matches('\n').to_owned(),
            },
            times: one.times,
            offer: None,
        }
    }
}

pub fn level(level: Level) -> talk::Level {
    match level {
        Level::Info => talk::Level::Info,
        Level::Warning => talk::Level::Warning,
        Level::Error => talk::Level::Error,
    }
}

/// Neither done nor closed.
pub fn is_open(one: &Notification) -> bool {
    matches!(one.state, NotificationState::New | NotificationState::Seen)
}

/// The pane that it is from.
pub fn pane(at: At, one: &Notification) -> Option<On<PaneId>> {
    match one.from {
        Sender::Kea { pane, .. } => pane.map(|pane| at.on(pane)),
        Sender::Pane { pane, .. } => Some(at.on(pane)),
        Sender::Plugin { .. } | Sender::Unknown => None,
    }
}

/// Those that came since `before`, and need a card of the window.
pub fn new<'a>(
    before: &'a [Notification],
    now: &'a [Notification],
) -> impl Iterator<Item = &'a Notification> {
    let is_new = |one: &&Notification| {
        let old = before.iter().find(|old| old.id == one.id);
        let again = old.is_none_or(|old| (old.since, old.times) != (one.since, one.times));
        one.state == NotificationState::New && (again || old.is_some_and(|old| !is_open(old)))
    };
    // Its editor shows it. One about a task has no pane.
    let of_editor = |one: &&Notification| matches!(one.from, Sender::Kea { pane: Some(_), .. });
    now.iter().filter(move |one| !of_editor(one) && is_new(one))
}
