//! What the person should know, from Kea, an agent, a script, or a plugin: one list for all, which stays over a restart.
//! A change counts at once, and its file comes after it, so that a slow or full disk holds nothing up.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Action, Level, Notification, NotificationState as State, Notified, PaneId, Sender,
};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::core::Core;
use crate::messages::Caller;
use crate::model::{Model, Refusal, refuse};
use crate::pick::{harmless, turns_or_hides};
use crate::registry::{Answer, Lines, Registry, choices, fields};

/// Beside `state.json`.
pub const NAME: &str = "notifications.json";
/// It goes up with each new state, level, or sender: an older Kea puts the file aside for one that it does not know.
const VERSION: u32 = 1;
const MOST: usize = 100;
/// Of one sender. Its own oldest goes, so that a loud script takes no other one away.
const MOST_OF_ONE: usize = 20;
const MOST_ACTIONS: usize = 3;
/// In characters. With them, the whole list fits into one message beside the largest state.
const LONGEST_TITLE: usize = 100;
const LONGEST_TEXT: usize = 1000;
/// In bytes.
const LONGEST_DETAILS: usize = 16 << 10;
const LONGEST_LABEL: usize = 30;
const LONGEST_COMMAND: usize = 300;
/// So long a sender waits for the disk.
const DISK: Duration = Duration::from_secs(2);

#[derive(Clone, Serialize, Deserialize)]
pub struct Notifications {
    version: u32,
    /// Each change raises it.
    pub revision: u64,
    next: u64,
    /// The oldest first.
    pub list: Vec<Notification>,
    /// Of those that have some, by their numbers.
    details: BTreeMap<u64, Arc<str>>,
}

impl Default for Notifications {
    fn default() -> Notifications {
        Notifications {
            version: VERSION,
            revision: 0,
            next: 1,
            list: Vec::new(),
            details: BTreeMap::new(),
        }
    }
}

pub fn encode(all: &Arc<Notifications>) -> Cow<'_, [u8]> {
    Cow::from(serde_json::to_vec(&**all).expect("it has only string keys"))
}

/// A file that it cannot use is put aside: the person must not wait for old notifications.
pub fn load(folder: &Path) -> Notifications {
    let path = folder.join(NAME);
    let read = match fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Notifications::default(),
        read => read.map_err(|e| e.to_string()),
    };
    let read = read.and_then(|bytes| {
        let all: Notifications = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        match all.version {
            VERSION => Ok(all),
            other => Err(format!("it has version {other}")),
        }
    });
    read.unwrap_or_else(|why| {
        let aside = folder.join(format!("{NAME}.broken-{}", now()));
        let moved = match fs::rename(&path, &aside) {
            Ok(()) => format!("It is now {}", aside.display()),
            Err(e) => format!("It cannot be moved away: {e}"),
        };
        let path = path.display();
        // Whoever started the server can have closed this.
        let _ = writeln!(
            io::stderr(),
            "kea serve: cannot use {path}: {why}. {moved}. The notifications begin anew"
        );
        Notifications::default()
    })
}

/// What somebody does with a notification.
#[derive(Clone, Copy)]
enum Way {
    See,
    Do(u64),
    Dismiss,
}

/// Every way from one state to the next. `None`: it stays as it is.
fn go(state: State, way: Way) -> Option<State> {
    match (state, way) {
        (State::New, Way::See) => Some(State::Seen),
        (_, Way::See) => None,
        // Also again, such as after a download that failed.
        (_, Way::Do(action)) => Some(State::Done { action }),
        (State::New | State::Seen, Way::Dismiss) => Some(State::Dismissed),
        (State::Done { .. } | State::Dismissed, Way::Dismiss) => None,
    }
}

fn is_same(one: &Sender, other: &Sender) -> bool {
    match (one, other) {
        (Sender::Pane { pane: one, .. }, Sender::Pane { pane: other, .. }) => one == other,
        (Sender::Kea { .. }, Sender::Kea { .. }) => true,
        _ => one == other,
    }
}

impl Notifications {
    /// `new`: its number and how often it came do not count yet.
    fn add(&mut self, mut new: Notification, details: Option<Arc<str>>) -> u64 {
        let is_old = |old: &Notification| {
            new.key.is_some() && old.key == new.key && is_same(&old.from, &new.from)
        };
        match self.list.iter().position(is_old) {
            Some(at) => {
                let old = self.list.remove(at);
                new.id = old.id;
                if (&old.title, &old.text) == (&new.title, &new.text) {
                    new.times = old.times + 1;
                }
            }
            None => {
                new.id = self.next;
                self.next += 1;
            }
        }
        let id = new.id;
        let own = self.list.iter().filter(|old| is_same(&old.from, &new.from));
        if own.count() >= MOST_OF_ONE {
            self.forget(|old| is_same(&old.from, &new.from));
        } else if self.list.len() >= MOST {
            self.forget(|_| true);
        }
        new.has_details = details.is_some();
        self.list.push(new);
        self.details.remove(&id);
        self.details.extend(details.map(|details| (id, details)));
        let list = &self.list;
        self.details
            .retain(|id, _| list.iter().any(|one| one.id == *id));
        self.revision += 1;
        id
    }

    /// The oldest of these goes, and first one that is over.
    fn forget(&mut self, is_one: impl Fn(&Notification) -> bool) {
        let is_over =
            |old: &Notification| matches!(old.state, State::Done { .. } | State::Dismissed);
        let over = self.list.iter().position(|old| is_one(old) && is_over(old));
        if let Some(at) = over.or_else(|| self.list.iter().position(is_one)) {
            self.list.remove(at);
        }
    }

    fn go(&mut self, id: u64, way: Way) -> Result<(), Refusal> {
        let one = self.list.iter_mut().find(|one| one.id == id);
        let gone = || {
            Refusal::new(
                Reason::InvalidParams,
                format!("there is no notification {id}"),
            )
        };
        let one = one.ok_or_else(gone)?;
        if let Way::Do(action) = way
            && !(1..=one.actions.len() as u64).contains(&action)
        {
            return refuse(Reason::InvalidParams, "it has no such `action`");
        }
        if let Some(next) = go(one.state, way) {
            one.state = next;
            self.revision += 1;
        }
        Ok(())
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "notify.send",
        "Tell the person something that need not be answered: a card in the window, and a row in the list behind the \
         bell. 'kea events' says when they saw it, did an action, or closed it",
        send,
    );
    all.short("notify.send", "notify");
    all.add_wait(
        "notify.list",
        "Show the last notifications, the oldest first, and the questions of 'pick show' that wait",
        list,
    );
    all.add_wait("notify.show", "Print the details of a notification", show);
    all.add_work(
        "notify.dismiss",
        "Take back a notification that your pane sent. The person can close each of them",
        dismiss,
    );
    all.add_work(
        "notify.mark",
        "For the window: the person saw notifications, or did an action of one",
        mark,
    );
}

choices! {
    Level { Info = "info", Warning = "warning", Error = "error" }
}

fields! {
    struct Send {
        /// What it is about, in one line. After 100 characters it is cut
        title: String,
        /// More about it, 1000 characters at most. '-' reads it from the standard input
        text: Option<String>,
        /// Long and raw, such as the output of a build, 16 KiB at most. The person opens it in the card. '-' reads it from the standard input
        details: Option<String>,
        /// How bad it is. Without it: info
        level: Option<Level>,
        /// Your own name for it, such as 'build'. The next one with this key takes its place
        key: Option<String>,
        /// What the person can do, as a label, '=', and a command of Kea without 'kea', such as 'Show it = edit /srv/cart.rs --line 20'. Three times at most. Only the person starts it, and they see the command
        action: Option<Vec<Action>>,
    }

    struct Number {
        /// The number of the notification
        notification: u64,
    }

    struct List {}

    struct Listed {
        /// Each with who sent it and its state. A question has the number for 'pick question' in place of its own
        notifications: Vec<Notified>,
    }

    struct Shown {
        /// As they came
        details: Lines,
    }

    struct Mark {
        /// The numbers of the notifications
        notifications: Vec<u64>,
        /// The action that the person did, from 1. Without it: they saw them
        action: Option<u64>,
    }

    struct Nothing {}
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

/// `None`: the person at the window, or a program in no pane.
fn caller(chain: &[u32], model: &Model) -> Option<PaneId> {
    chain.iter().find_map(|id| model.pane_of_process(*id))
}

/// Safe to show, with a sign where it is cut.
fn cut(text: &str, most: usize) -> String {
    let text = harmless(text);
    match text.char_indices().nth(most) {
        Some(_) => text.chars().take(most - 1).chain(['…']).collect(),
        None => text,
    }
}

/// Raw output: its lines and tabs stay.
fn raw(text: &str) -> String {
    let text = text.trim_end();
    let end = text.floor_char_boundary(LONGEST_DETAILS);
    let keep = |c: char| match c {
        '\n' | '\t' => c,
        c if c.is_control() || turns_or_hides(c) => char::REPLACEMENT_CHARACTER,
        c => c,
    };
    let mut raw: String = text[..end]
        .replace("\r\n", "\n")
        .chars()
        .map(keep)
        .collect();
    if end < text.len() {
        raw += "\n…";
    }
    raw
}

/// The commands of the window, `settings`, and `theme` are none of the server.
fn check(core: &Core, action: &Action) -> Result<(), Refusal> {
    let Action { label, command } = action;
    let wrong = |why: &str| refuse(Reason::InvalidParams, format!("`action` {label:?} {why}"));
    let is_safe = |text: &String| harmless(text) == *text;
    if label.trim().is_empty() || label.chars().count() > LONGEST_LABEL || !is_safe(label) {
        return wrong("needs a label of 1 to 30 characters");
    }
    // The person sees all of it, so it is never cut.
    let length: usize = command.iter().map(|word| word.chars().count()).sum();
    if length > LONGEST_COMMAND || !command.iter().all(is_safe) {
        return wrong("has a command with more than 300 characters, or with some that hide");
    }
    let name = |len| command[..len].join(".");
    let names: Vec<_> = (1..=command.len()).map(name).collect();
    let is_it = |name: &String| names.contains(name);
    let mut all = core.commands().into_iter();
    match all.any(|one| is_it(&one.name) || one.short.as_ref().is_some_and(is_it)) {
        true => Ok(()),
        false => wrong("is no command of the server"),
    }
}

/// Changes the list, and waits for the disk, but not for long. The change counts in any case.
async fn change<R>(
    core: &Arc<Core>,
    change: impl FnOnce(&mut Notifications, &Model, Option<PaneId>) -> Result<R, Refusal>,
) -> Result<Answer<R>, Refusal> {
    let chain = Caller::chain();
    let (result, revision) = core.act(|draft| {
        let mut all = draft.model.notifications.clone();
        let own = caller(&chain, &draft.model);
        let result = change(Arc::make_mut(&mut all), &draft.model, own)?;
        let revision = all.revision;
        draft.model.notifications = all;
        Ok((result, revision))
    })?;
    let saved = timeout(DISK, core.notifications.tried(revision)).await;
    let notices = match saved {
        Ok(true) => Vec::new(),
        _ => vec!["it is done, but not on the disk yet, so a restart can lose it".to_owned()],
    };
    Ok(Answer { result, notices })
}

async fn send(core: Arc<Core>, args: Send) -> Result<Answer<Number>, Refusal> {
    let title = args
        .title
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty());
    let Some(title) = title else {
        return refuse(Reason::InvalidParams, "`title` is empty");
    };
    let actions = args.action.unwrap_or_default();
    if actions.len() > MOST_ACTIONS {
        return refuse(Reason::InvalidParams, "there are more than three actions");
    }
    actions.iter().try_for_each(|action| check(&core, action))?;
    let text = args.text.map(|text| {
        let lines: Vec<_> = text.trim().lines().map(harmless).collect();
        lines.join("\n")
    });
    let details = args.details.map(|details| raw(&details));
    let details = details.filter(|raw| !raw.is_empty()).map(Arc::from);
    let mut new = Notification {
        id: 0,
        key: args.key.map(|key| cut(&key, LONGEST_TITLE)),
        title: cut(title, LONGEST_TITLE),
        text: text.filter(|text| !text.is_empty()),
        has_details: false,
        level: args.level.unwrap_or(Level::Info),
        from: Sender::Unknown,
        project: None,
        since: now(),
        times: 1,
        actions,
        state: State::New,
    };
    if let Some(text) = &mut new.text
        && let Some((end, _)) = text.char_indices().nth(LONGEST_TEXT - 1)
    {
        text.truncate(end);
        text.push('…');
    }
    let sent = change(&core, |all, model, own| {
        if let Some(pane) = own {
            let name = model.name_of(pane);
            new.from = Sender::Pane { pane, name };
            new.project = model
                .project_with(pane)
                .ok()
                .map(|at| model.projects[at].id);
        }
        Ok(Number {
            notification: all.add(new, details),
        })
    });
    sent.await
}

async fn list(core: Arc<Core>, _: List) -> Result<Answer<Listed>, Refusal> {
    let notifications = core.look(|model| {
        let all = model.notifications.list.iter().cloned();
        all.map(Notified::Notification)
            .chain(model.notified_questions())
            .collect()
    });
    Ok(Listed { notifications }.into())
}

async fn show(core: Arc<Core>, args: Number) -> Result<Answer<Shown>, Refusal> {
    let id = args.notification;
    let found = core.look(|model| model.notifications.details.get(&id).cloned());
    match found {
        Some(details) => Ok(Shown {
            details: Lines(details.to_string()),
        }
        .into()),
        None => refuse(
            Reason::InvalidParams,
            format!("there is no notification {id} with details"),
        ),
    }
}

async fn dismiss(core: Arc<Core>, args: Number) -> Result<Answer<Nothing>, Refusal> {
    let id = args.notification;
    let done = change(&core, move |all, _, own| {
        let is_own =
            |from: &Sender| matches!(from, Sender::Pane { pane, .. } if Some(*pane) == own);
        let mut others = all.list.iter().filter(|one| one.id == id);
        // This stops mistakes, and nobody who wants to cheat: all of them run as the same user.
        if own.is_some() && others.any(|one| !is_own(&one.from)) {
            return refuse(
                Reason::InvalidParams,
                "only its sender and the person can close it",
            );
        }
        all.go(id, Way::Dismiss).map(|()| Nothing {})
    });
    done.await
}

async fn mark(core: Arc<Core>, args: Mark) -> Result<Answer<Nothing>, Refusal> {
    let way = args.action.map_or(Way::See, Way::Do);
    let done = change(&core, move |all, _, own| {
        if own.is_some() {
            return refuse(
                Reason::InvalidParams,
                "only the window says what the person did",
            );
        }
        let mut ids = args.notifications.into_iter();
        ids.try_for_each(|id| all.go(id, way)).map(|()| Nothing {})
    });
    done.await
}
