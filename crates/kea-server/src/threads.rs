//! The thread of a task: notes, questions, and answers, so that all about it is in one place. It is saved beside the
//! tasks, in one step with the message that wakes who follows it. An entry is only added, and never changes.

use std::collections::{BTreeMap, BTreeSet};

use std::sync::Arc;

use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Entry, EntryKind, Giver, Level, Message, MessageState, PaneId, Task, Wakes,
};
use serde::{Deserialize, Serialize};

use crate::messages::{self, Saved};
use crate::model::{Model, Refusal, refuse};
use crate::notify;
use crate::tasks::{self, Unheard, now};

/// Of one task. After that, the oldest fall out.
const MOST_ENTRIES: usize = 100;
/// So much of a text goes to who follows, in characters. The rest is in the thread.
const MOST_WOKEN: usize = 2000;
/// Closes a question that blocked its task.
pub const NO_ANSWER: &str = "The task goes on without an answer.";
/// The texts of one thread, in bytes.
const MOST_TEXT: usize = 64 << 10;

pub type Threads = BTreeMap<u64, Thread>;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Thread {
    /// As they came to this computer. [`Thread::sorted`] is what one reads.
    entries: Vec<Kept>,
    /// The panes here that asked to follow it. Who gave the task and who does it follow without that.
    #[serde(default)]
    pub followers: Vec<PaneId>,
    /// So many fell out.
    #[serde(default)]
    pub gone: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Kept {
    /// In the account. `None`: it never went there.
    #[serde(default)]
    pub id: Option<String>,
    /// Its place in the account.
    #[serde(default)]
    pub seq: Option<u64>,
    /// It wakes nobody when it comes to another computer: whom it is for heard it on another way.
    #[serde(default)]
    pub is_quiet: bool,
    #[serde(flatten)]
    pub entry: Entry,
}

impl Kept {
    pub fn new(entry: Entry) -> Kept {
        Kept {
            id: None,
            seq: None,
            is_quiet: false,
            entry,
        }
    }
}

impl Thread {
    /// In the order of the account, which is the same on each computer. What is not there yet comes last.
    fn sorted(&self) -> Vec<&Kept> {
        let mut all: Vec<_> = self.entries.iter().collect();
        all.sort_by_key(|one| one.seq.unwrap_or(u64::MAX));
        all
    }

    /// `after`: only what came to this computer after the entry with this number, so that nobody misses one that
    /// another computer wrote before. With a number that is not there, all.
    pub fn read(&self, after: Option<u64>) -> Vec<Entry> {
        let seen = after.and_then(|after| {
            let mut all = self.entries.iter();
            all.position(|one| one.entry.number == after)
        });
        let new = &self.entries[seen.map_or(0, |seen| seen + 1)..];
        let new: BTreeSet<_> = new.iter().map(|one| one.entry.number).collect();
        let all = self.sorted().into_iter().map(|one| &one.entry);
        all.filter(|one| new.contains(&one.number))
            .cloned()
            .collect()
    }

    /// The last one of [`Thread::sorted`].
    pub fn newest(&self) -> Option<&Entry> {
        let all = self.entries.iter();
        all.max_by_key(|one| one.seq.unwrap_or(u64::MAX))
            .map(|one| &one.entry)
    }

    pub fn kept(&self) -> &[Kept] {
        &self.entries
    }

    pub fn kept_mut(&mut self) -> &mut [Kept] {
        &mut self.entries
    }

    pub fn find(&self, number: u64) -> Option<&Entry> {
        let mut all = self.entries.iter().map(|one| &one.entry);
        all.find(|one| one.number == number)
    }

    /// How many there ever were.
    pub fn count(&self) -> u64 {
        self.entries.len() as u64 + self.gone
    }

    /// The questions without an answer, the oldest first.
    pub fn open(&self) -> Vec<&Entry> {
        let answered: BTreeSet<_> = self.entries.iter().filter_map(Kept::answers).collect();
        let all = self.sorted().into_iter().map(|one| &one.entry);
        all.filter(|one| matches!(one.kind, EntryKind::Question) && !answered.contains(&one.number))
            .collect()
    }

    pub fn has_asked(&self, pane: PaneId) -> bool {
        let by = Giver::Pane { from: pane };
        self.open().iter().any(|one| one.by == by)
    }

    /// `false`: only open questions are left, and it is still too full.
    pub fn add(&mut self, kept: Kept) -> bool {
        self.entries.push(kept);
        self.make_room()
    }

    fn make_room(&mut self) -> bool {
        let is_full = |all: &[Kept]| {
            let text: usize = all.iter().map(|one| one.entry.text.len()).sum();
            all.len() > MOST_ENTRIES || text > MOST_TEXT
        };
        while is_full(&self.entries) {
            let newest = self.entries.last().map(|one| one.entry.number);
            let open: BTreeSet<_> = self.open().iter().map(|one| one.number).collect();
            let sorted = self.sorted();
            let mut old = sorted.iter().filter(|one| {
                Some(one.entry.number) != newest && !open.contains(&one.entry.number)
            });
            // An answer stays as long as its question.
            let note = old.clone().find(|one| match one.entry.kind {
                EntryKind::Note => true,
                EntryKind::Question => false,
                EntryKind::Answer { to } => self.find(to).is_none(),
            });
            let question = || old.find(|one| matches!(one.entry.kind, EntryKind::Question));
            let Some(first) = note.or_else(question).map(|one| one.entry.number) else {
                return false;
            };
            let before = self.entries.len();
            let goes = |one: &Kept| one.entry.number == first || one.answers() == Some(first);
            self.entries.retain(|one| !goes(one));
            self.gone += (before - self.entries.len()) as u64;
        }
        true
    }
}

impl Kept {
    fn answers(&self) -> Option<u64> {
        match self.entry.kind {
            EntryKind::Answer { to } => Some(to),
            EntryKind::Note | EntryKind::Question => None,
        }
    }
}

/// Whether both are the same pane, or both the person.
pub fn is_same(one: &Giver, other: &Giver) -> bool {
    match (one, other) {
        (Giver::There { from_there: a }, Giver::There { from_there: b }) => {
            (&a.machine, a.pane) == (&b.machine, b.pane)
        }
        _ => one == other,
    }
}

/// Who does it, or did.
pub fn doer(task: &Task) -> Option<Giver> {
    let there = task.does_there.clone();
    let there = there.map(|from_there| Giver::There { from_there });
    there.or_else(|| task.by().map(|from| Giver::Pane { from }))
}

/// Whom this entry is for. `None`: nobody.
pub fn is_for(saved: &Saved, task: &Task, by: &Giver, kind: EntryKind) -> Option<Giver> {
    match kind {
        EntryKind::Answer { to } => {
            let thread = saved.threads.get(&task.id);
            return thread
                .and_then(|thread| thread.find(to))
                .map(|one| one.by.clone());
        }
        EntryKind::Question | EntryKind::Note => {}
    }
    match is_same(by, &task.giver) || *by == (Giver::Nobody {}) {
        true => doer(task),
        false => Some(task.giver.clone()),
    }
    .filter(|to| !is_same(to, by))
}

/// The panes here that hear of what happens in the thread of this task: who gave it, who does it, and who asked to.
pub fn followers(saved: &Saved, task: &Task) -> Vec<PaneId> {
    let asked = saved.threads.get(&task.id);
    let asked = asked.iter().flat_map(|thread| &thread.followers).copied();
    let mut all: Vec<_> = (task.giver.pane().into_iter())
        .chain(task.by())
        .chain(asked)
        .collect();
    let mut seen = BTreeSet::new();
    all.retain(|pane| seen.insert(*pane));
    all
}

/// Those whose thread it is may write in it: who gave the task, who does it, who follows it, and the person.
pub fn may_write(saved: &Saved, task: &Task, by: &Giver) -> bool {
    match by {
        Giver::Nobody {} => true,
        Giver::Pane { from } => followers(saved, task).contains(from),
        // Without a pane, it can be the person there.
        Giver::There { from_there } => {
            from_there.pane.is_none()
                || is_same(by, &task.giver)
                || doer(task).is_some_and(|doer| is_same(by, &doer))
        }
    }
}

/// So much of a text that a line can have it, and whether that is all.
pub fn start_of(text: &str) -> (&str, bool) {
    match text.char_indices().nth(MOST_WOKEN) {
        Some((end, _)) => (&text[..end], false),
        None => (text, true),
    }
}

/// Puts a text of somebody here into the thread, and wakes those who are to hear it: all in one step, so that it
/// happens once. `Some`: whom it is for cannot hear it.
pub fn write(
    saved: &mut Saved,
    model: &Model,
    task: &Task,
    (by, kind, text): (Giver, EntryKind, String),
    wakes: bool,
) -> Result<(u64, Option<Unheard>), Refusal> {
    let number = saved.number();
    let who = by.pane().and_then(|pane| model.who_for(pane, task.project));
    let entry = Entry {
        number,
        by,
        who: who.unwrap_or_default(),
        since: now(),
        kind,
        text,
    };
    let mut kept = Kept::new(entry.clone());
    let to = is_for(saved, task, &entry.by, kind);
    // Not in the account: it goes the way of the lines about the task.
    let far = match &to {
        Some(Giver::There { from_there })
            if wakes
                && from_there.pane.is_some()
                && !saved.cloud.is_heard_by(task.id, from_there) =>
        {
            Some(from_there.clone())
        }
        _ => None,
    };
    kept.is_quiet = !wakes || far.is_some();
    let thread = Arc::make_mut(&mut saved.threads)
        .entry(task.id)
        .or_default();
    if !thread.add(kept) {
        let why = "the thread of this task is full of open questions. First they need answers";
        return refuse(Reason::NoRoom, why);
    }
    if !wakes {
        return Ok((number, None));
    }
    if let Some(far) = far {
        tasks::owe_entry(saved, task, &entry, far);
    }
    let unheard = wake(saved, model, task, &entry, true)?;
    Ok((number, unheard))
}

/// The question blocks its task no more, and nobody answered it: who asked goes on.
pub fn close(saved: &mut Saved, task: u64, question: u64) {
    let is_open = |thread: &Thread| thread.open().iter().any(|one| one.number == question);
    let thread = saved.threads.get(&task);
    let Some(asked) = thread
        .filter(|thread| is_open(thread))
        .and_then(|thread| thread.find(question))
    else {
        return;
    };
    let (by, who) = (asked.by.clone(), asked.who.clone());
    let entry = Entry {
        number: saved.number(),
        by,
        who,
        since: now(),
        kind: EntryKind::Answer { to: question },
        text: NO_ANSWER.to_owned(),
    };
    let kept = Kept {
        is_quiet: true,
        ..Kept::new(entry)
    };
    Arc::make_mut(&mut saved.threads)
        .entry(task)
        .or_default()
        .add(kept);
}

/// Each pane here that follows gets it, but who wrote it. `is_own`: somebody of this computer wrote it, so what does
/// not work is refused, and the person hears here what is for them.
pub fn wake(
    saved: &mut Saved,
    model: &Model,
    task: &Task,
    entry: &Entry,
    is_own: bool,
) -> Result<Option<Unheard>, Refusal> {
    let to = is_for(saved, task, &entry.by, entry.kind);
    let there = match &entry.by {
        Giver::There { from_there } => Some(from_there.clone()),
        Giver::Pane { .. } | Giver::Nobody {} => None,
    };
    let from = entry.by.pane();
    // The person hears only of what is for them.
    let mut is_heard = match &to {
        Some(Giver::Nobody {}) => !is_own,
        Some(Giver::Pane { .. }) => false,
        Some(Giver::There { .. }) | None => true,
    };
    let mut all = followers(saved, task);
    // Who asked can be none of them any more, and gets its answer all the same.
    let asked = to.as_ref().and_then(Giver::pane);
    all.extend(asked.filter(|pane| !all.contains(pane)));
    for pane in all.into_iter().filter(|pane| Some(*pane) != from) {
        let for_you = asked == Some(pane);
        if saved.agent_in(pane, model).is_none() {
            continue;
        }
        let counted = match &there {
            Some(there) => saved.count_there(there, pane, now()),
            None => saved.count(from, pane, now()),
        };
        match counted {
            Ok(()) => {}
            Err(refusal) if is_own && for_you => return Err(refusal),
            Err(_) => continue,
        }
        let posted = messages::post(saved, model, |id| Message {
            id,
            from,
            name: from.and_then(|from| model.name_of(from)),
            to: pane,
            answers: None,
            task: Some(task.id),
            entry: Some(Wakes {
                number: entry.number,
                kind: entry.kind,
                for_you,
            }),
            about_role: false,
            plugin: None,
            there: there.clone(),
            since: now(),
            state: MessageState::Waiting,
            delay: None,
            text: entry.text.clone(),
        });
        is_heard |= for_you && posted.is_ok();
    }
    if is_heard || is_own && entry.by == (Giver::Nobody {}) && to.is_none() {
        return Ok(None);
    }
    let (level, what) = match entry.kind {
        EntryKind::Question => (Level::Warning, "A question"),
        EntryKind::Answer { .. } => (Level::Info, "An answer"),
        EntryKind::Note => (Level::Info, "A note"),
    };
    let text = format!("{what}: {}", notify::gist(&entry.text));
    Ok(Some(Unheard::new(task, level, text)))
}

#[cfg(test)]
mod tests {
    use kea_protocol::state::Who;

    use super::*;

    fn entry(number: u64, kind: EntryKind, len: usize) -> Kept {
        Kept::new(Entry {
            number,
            by: Giver::Nobody {},
            who: Who::default(),
            since: 0,
            kind,
            text: "x".repeat(len),
        })
    }

    fn numbers(thread: &Thread) -> Vec<u64> {
        thread.read(None).iter().map(|one| one.number).collect()
    }

    #[test]
    fn a_full_thread_loses_notes_first_and_never_an_open_question() {
        let mut thread = Thread::default();
        let big = 15 << 10;
        thread.add(entry(1, EntryKind::Question, big));
        thread.add(entry(2, EntryKind::Question, big));
        thread.add(entry(3, EntryKind::Answer { to: 2 }, 10));
        thread.add(entry(4, EntryKind::Note, big));
        thread.add(entry(5, EntryKind::Note, big));
        assert_eq!((numbers(&thread), thread.gone), (vec![1, 2, 3, 4, 5], 0));
        assert!(thread.add(entry(6, EntryKind::Note, big)));
        assert_eq!((numbers(&thread), thread.gone), (vec![1, 2, 3, 5, 6], 1));
        assert!(thread.add(entry(7, EntryKind::Question, big)));
        assert!(thread.add(entry(8, EntryKind::Question, big)));
        // A question goes with its answer.
        assert!(thread.add(entry(9, EntryKind::Question, big)));
        assert_eq!((numbers(&thread), thread.gone), (vec![1, 7, 8, 9], 5));
        assert!(!thread.add(entry(10, EntryKind::Question, big)));
        assert_eq!(thread.count(), 10);
    }

    #[test]
    fn what_another_computer_wrote_before_is_new_here_all_the_same() {
        let mut thread = Thread::default();
        thread.add(entry(10, EntryKind::Note, 1));
        let theirs = Kept {
            seq: Some(1),
            ..entry(11, EntryKind::Note, 1)
        };
        thread.add(theirs);
        thread.kept_mut()[0].seq = Some(2);
        assert_eq!(numbers(&thread), [11, 10]);
        assert_eq!(thread.read(Some(10))[0].number, 11);
        assert!(thread.read(Some(11)).is_empty());
    }
}
