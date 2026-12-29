//! What the person should know, from Kea, an agent, a script, or a plugin: one list for all, which stays over a restart.
//! A change counts at once, and its file comes after it, so that a slow or full disk holds nothing up.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_nvim::talk::{self as note, Note, Offer, Says};
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Action, Level, Notification, NotificationState as State, Notified, PaneId, ProjectId, Sender,
};
use kea_protocol::worker::ProgramId;
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::core::Core;
use crate::messages::Caller;
use crate::model::{Model, Refusal, refuse};
use crate::pick::{harmless, turns_or_hides};
use crate::registry::{Answer, Fields, Lines, Object, Registry, choices, fields};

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
/// Of a card about a task. The task has the whole text.
const LONGEST_GIST: usize = 120;
/// In bytes.
const LONGEST_DETAILS: usize = 16 << 10;
const LONGEST_LABEL: usize = 30;
const LONGEST_COMMAND: usize = 300;
/// So many rows does a list have when nobody asks for more: agents read it.
const LISTED: u64 = 20;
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

/// Those of an editor have its program as the begin of their key ([`Note::key`]).
fn is_offer(one: &Notification, is_it: impl Fn(&str) -> bool) -> bool {
    matches!(one.from, Sender::Kea { .. })
        && !one.actions.is_empty()
        && one.key.as_deref().is_some_and(is_it)
}

/// Takes over the errors, warnings, and offers of an editor, in the step in which the card comes. It waits for no disk.
pub fn hear(
    model: &mut Model,
    program: ProgramId,
    before: &[(Note, PaneId)],
    now: &[(Note, PaneId)],
) {
    let mut list = model.notifications.clone();
    let all = Arc::make_mut(&mut list);
    for (note, pane) in now {
        let old = before.iter().find(|(old, _)| old.number == note.number);
        let key = note.key(program.0);
        match old {
            None => {
                let project = project_of(model, *pane);
                all.hear(key, note, *pane, project);
            }
            Some((old, _)) if old.times != note.times => all.again(&key, note.times),
            Some(_) => {}
        }
    }
    // What it offers no more has no sense any more.
    let is_there = |key: &str| now.iter().any(|(note, _)| note.key(program.0) == key);
    for (old, _) in before.iter().filter(|(old, _)| old.offer.is_some()) {
        let key = old.key(program.0);
        if !is_there(&key) {
            all.offers_nothing(|one| one == key);
        }
    }
    model.notifications = list;
}

/// What the button of the card does, as a command.
fn action(PaneId(pane): PaneId, offer: Offer) -> Action {
    let command = match offer {
        Offer::Show(buffer) => format!("editor bring {pane} {buffer}"),
        Offer::Colours(buffer) => format!("editor colours {pane} --get --buffer {buffer}"),
        Offer::Restart => format!("editor restart {pane} --ask"),
    };
    Action {
        label: offer.says().to_owned(),
        command: command.split(' ').map(str::to_owned).collect(),
    }
}

fn project_of(model: &Model, pane: PaneId) -> Option<ProjectId> {
    let at = model.project_with(pane).ok()?;
    Some(model.projects[at].id)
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
        // A card can still have the button of an action.
        let plain = |old: &Notification| is_one(old) && old.actions.is_empty();
        let next = over.or_else(|| self.list.iter().position(plain));
        if let Some(at) = next.or_else(|| self.list.iter().position(&is_one)) {
            self.list.remove(at);
        }
    }

    fn go(&mut self, id: u64, way: Way) -> Result<Nothing, Refusal> {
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
        Ok(Nothing {})
    }

    fn hear(&mut self, key: String, note: &Note, pane: PaneId, project: Option<ProjectId>) {
        let Says {
            title,
            text,
            details,
        } = &note.says;
        let new = Notification {
            key: Some(key),
            title: cut(title, LONGEST_TITLE),
            text: (!text.is_empty()).then(|| text.clone()),
            level: match note.level {
                note::Level::Error => Level::Error,
                note::Level::Warning => Level::Warning,
                note::Level::Info | note::Level::Progress => Level::Info,
            },
            from: Sender::Kea {
                pane: Some(pane),
                task: None,
            },
            project,
            times: note.times,
            actions: note
                .offer
                .map(|offer| action(pane, offer))
                .into_iter()
                .collect(),
            ..empty()
        };
        self.add(new, (!details.is_empty()).then(|| raw(details).into()));
    }

    /// An editor said the same again. The list can have lost it meanwhile.
    fn again(&mut self, key: &str, times: u64) {
        let is_it = |one: &&mut Notification| {
            matches!(one.from, Sender::Kea { .. }) && one.key.as_deref() == Some(key)
        };
        if let Some(one) = self.list.iter_mut().find(is_it) {
            (one.times, one.since, one.state) = (times, now(), State::New);
            self.revision += 1;
        }
    }

    /// Whether this Neovim offers something.
    pub fn offers(&self, program: ProgramId) -> bool {
        let begin = format!("{}/", program.0);
        let mut list = self.list.iter();
        list.any(|one| is_offer(one, |key| key.starts_with(&begin)))
    }

    /// It ended, so its buffers have other numbers in the next one.
    pub fn ended(&mut self, program: ProgramId) {
        let begin = format!("{}/", program.0);
        self.offers_nothing(|key| key.starts_with(&begin));
    }

    fn offers_nothing(&mut self, is_it: impl Fn(&str) -> bool) {
        for one in self.list.iter_mut().filter(|one| is_offer(one, &is_it)) {
            one.actions.clear();
            self.revision += 1;
        }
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
        "Take back a notification, such as one that has no sense any more",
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
        /// What the person can do, as a label, '=', and a command of Kea without 'kea', such as 'Show it = edit /srv/cart.rs --line 20'. Three times at most. Only the person starts it
        action: Option<Vec<Action>>,
    }

    struct Number {
        /// The number of the notification
        notification: u64,
    }

    struct List {
        /// How many, the newest ones. Without it: 20
        last: Option<u64>,
    }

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

fn empty() -> Notification {
    Notification {
        id: 0,
        key: None,
        title: String::new(),
        text: None,
        has_details: false,
        level: Level::Info,
        from: Sender::Unknown,
        project: None,
        since: now(),
        times: 1,
        actions: Vec::new(),
        state: State::New,
    }
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

/// Safe to show, with a sign where it is cut.
fn cut(text: &str, most: usize) -> String {
    // A card has no lines: a break of one would be a sign for something unknown.
    let text = harmless(&text.trim().replace("\r\n", " ").replace('\n', " "));
    match text.char_indices().nth(most) {
        Some(_) => text.chars().take(most - 1).chain(['…']).collect(),
        None => text,
    }
}

/// What a text of an agent is about, for one short line: its first line, without the marks of Markdown.
pub fn gist(text: &str) -> String {
    let mut lines = text.lines().map(str::trim);
    let line = lines.find(|line| !line.is_empty() && !line.starts_with("```"));
    let line = line.unwrap_or_default();
    // A list, a heading, or a quote begins with its marks.
    let line = line.trim_start_matches(['#', '>']).trim_start();
    let line = line
        .strip_prefix("- ")
        .or(line.strip_prefix("* "))
        .unwrap_or(line);
    let mut line = line.replace("**", "").replace('`', "");
    // A link is its words.
    while let Some(middle) = line.find("](")
        && let Some(start) = line[..middle].rfind('[')
        && let Some(end) = line[middle..].find(')')
    {
        let words = line[start + 1..middle].to_owned();
        line.replace_range(start..=middle + end, &words);
    }
    cut(&line, LONGEST_GIST)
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
/// `plugin`: the one that sends it.
fn check(core: &Core, action: &Action, plugin: Option<&str>) -> Result<(), Refusal> {
    let Action { label, command } = action;
    let wrong = |why: &str| refuse(Reason::InvalidParams, format!("`action` {label:?} {why}"));
    let is_safe = |text: &String| harmless(text) == *text;
    if label.trim().is_empty() || label.chars().count() > LONGEST_LABEL || !is_safe(label) {
        return wrong("needs a label of 1 to 30 characters");
    }
    let length: usize = command.iter().map(|word| word.chars().count()).sum();
    if length > LONGEST_COMMAND || !command.iter().all(is_safe) {
        return wrong("has a command with more than 300 characters, or with some that hide");
    }
    let name = |len| command[..len].join(".");
    let names: Vec<_> = (1..=command.len()).map(name).collect();
    let is_it = |name: &String| names.contains(name);
    let mut all = core.commands().into_iter();
    if !all.any(|one| is_it(&one.name) || one.short.as_ref().is_some_and(is_it)) {
        return wrong("is no command of the server");
    }
    match plugin {
        Some(name) if !core.plugins.offers(name, command) => wrong(
            "is nothing that this plugin may do. It can be a command of the plugin, or a line that begins with 'kea' \
             in \"run\" of its plugin.json, but not 'notify'",
        ),
        _ => Ok(()),
    }
}

/// Kea itself tells the person of a task that no agent hears of. The next one of this task takes its place.
pub async fn of_task(
    core: &Arc<Core>,
    (task, project): (u64, ProjectId),
    level: Level,
    title: &str,
    text: String,
) {
    let new = Notification {
        key: Some(format!("task/{task}")),
        title: cut(title, LONGEST_TITLE),
        text: Some(cut(&text, LONGEST_TEXT)),
        from: Sender::Kea {
            pane: None,
            task: Some(task),
        },
        project: Some(project),
        level,
        ..empty()
    };
    let added = change(core, |all, _| {
        all.add(new, None);
        Ok(())
    });
    // It refuses nothing but a state that is too large, and the task itself says it too.
    let _ = added.await;
}

/// For a machine that the person limited: Kea says in these what somebody wrote about a task, or to an agent. That there
/// is one may be seen.
pub fn hide_texts(all: &mut [Notification]) {
    for one in all {
        if matches!(one.from, Sender::Kea { pane: None, .. }) {
            one.text = None;
        }
    }
}

/// Something that no agent hears, and that is about no task here. A long text is in the details as a whole.
pub async fn of_kea(core: &Arc<Core>, title: &str, text: String) {
    let is_long = text.chars().nth(LONGEST_TEXT).is_some();
    let details = is_long.then(|| text.as_str().into());
    let new = Notification {
        title: cut(title, LONGEST_TITLE),
        text: Some(cut(&text, LONGEST_TEXT)),
        from: Sender::Kea {
            pane: None,
            task: None,
        },
        level: Level::Info,
        ..empty()
    };
    let added = change(core, |all, _| {
        all.add(new, details);
        Ok(())
    });
    // The list refuses nothing but a state that is too large.
    let _ = added.await;
}

/// What is wrong with the saved conversations. The next one with this key takes the place of the one before.
pub async fn of_saving(core: &Arc<Core>, key: &str, title: &str, text: String) {
    let new = Notification {
        key: Some(key.to_owned()),
        title: cut(title, LONGEST_TITLE),
        text: Some(cut(&text, LONGEST_TEXT)),
        from: Sender::Kea {
            pane: None,
            task: None,
        },
        level: Level::Error,
        ..empty()
    };
    let added = change(core, |all, _| {
        all.add(new, None);
        Ok(())
    });
    // As for `of_kea`.
    let _ = added.await;
}

/// Changes the list, and waits for the disk, but not for long. The change counts in any case.
async fn change<R>(
    core: &Arc<Core>,
    change: impl FnOnce(&mut Notifications, &Model) -> Result<R, Refusal>,
) -> Result<Answer<R>, Refusal> {
    let (result, revision) = core.act(|draft| {
        let mut all = draft.model.notifications.clone();
        let result = change(Arc::make_mut(&mut all), &draft.model)?;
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
    let chain = Caller::chain();
    // It could be a program of a plugin, and nobody can tell any more.
    if chain.is_empty() && Caller::is_known() {
        return refuse(Reason::System, "the program that sent this is gone");
    }
    let plugin = core.plugins.of_program(&chain);
    send_from(&core, args, plugin).await
}

pub async fn send_for_plugin(core: &Arc<Core>, name: &str, args: Object) -> Result<(), Refusal> {
    let sent = send_from(core, Send::read(args)?, Some(name.to_owned())).await;
    sent.map(drop)
}

async fn send_from(
    core: &Arc<Core>,
    args: Send,
    plugin: Option<String>,
) -> Result<Answer<Number>, Refusal> {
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
    (actions.iter()).try_for_each(|action| check(core, action, plugin.as_deref()))?;
    let text = args.text.map(|text| {
        let lines: Vec<_> = text.trim().lines().map(harmless).collect();
        lines.join("\n")
    });
    let details = args.details.map(|details| raw(&details));
    let details = details.filter(|raw| !raw.is_empty()).map(Arc::from);
    let mut new = Notification {
        key: args.key.map(|key| cut(&key, LONGEST_TITLE)),
        title: cut(title, LONGEST_TITLE),
        text: text.filter(|text| !text.is_empty()),
        level: args.level.unwrap_or(Level::Info),
        actions,
        ..empty()
    };
    if let Some(text) = &mut new.text
        && let Some((end, _)) = text.char_indices().nth(LONGEST_TEXT - 1)
    {
        text.truncate(end);
        text.push('…');
    }
    let chain = Caller::chain();
    let sent = change(core, |all, model| {
        if let Some(name) = plugin {
            new.from = Sender::Plugin { name };
        } else if let Some(pane) = chain.iter().find_map(|id| model.pane_of_process(*id)) {
            let name = model.name_of(pane);
            new.from = Sender::Pane { pane, name };
            new.project = project_of(model, pane);
        }
        Ok(Number {
            notification: all.add(new, details),
        })
    });
    sent.await
}

async fn list(core: Arc<Core>, args: List) -> Result<Answer<Listed>, Refusal> {
    let last = args.last.unwrap_or(LISTED) as usize;
    let (notifications, all) = core.look(|model| {
        let all = &model.notifications.list;
        let shown = all[all.len().saturating_sub(last)..].iter().cloned();
        let shown = shown.map(Notified::Notification);
        // Those wait, so all of them are there.
        let shown: Vec<_> = shown.chain(model.notified_questions()).collect();
        (shown, all.len())
    });
    let notices = match all > last {
        true => vec![format!("the last {last} of {all}. '--last' gives more")],
        false => Vec::new(),
    };
    let result = Listed { notifications };
    Ok(Answer { result, notices })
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
    let done = change(&core, |all, _| all.go(id, Way::Dismiss));
    done.await
}

async fn mark(core: Arc<Core>, args: Mark) -> Result<Answer<Nothing>, Refusal> {
    let way = args.action.map_or(Way::See, Way::Do);
    let mut ids = args.notifications.into_iter();
    let done = change(&core, |all, _| {
        ids.try_fold(Nothing {}, |_, id| all.go(id, way))
    });
    done.await
}
