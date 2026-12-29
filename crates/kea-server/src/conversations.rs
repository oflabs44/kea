//! What an agent and the person said and did, read from the agent's own file into the common form
//! ([`kea_protocol::conversation`]). Kea keeps nothing of it here.
//!
//! These files hold secrets. So no error and no log has a text of them.

mod claude;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use kea_protocol::client::{Turn, TurnEnd};
use kea_protocol::rpc::Reason;
use kea_protocol::state::Content;
use kea_protocol::text::Text;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::core::Core;
use crate::messages::Caller;
use crate::model::{PaneRef, Refusal, refuse};
use crate::registry::{Answer, Lines, Registry, choices, fields};
use crate::resume::{self, KEEPS, is_id};
use claude::{Index, Unreadable};

/// The most text of one answer. In JSON it can take twice as much, and that still fits in a message.
const MOST_TEXT: usize = 1 << 20;
/// A file of 300 MB takes a second or two. A disk that does not answer takes for ever.
const READS: Duration = Duration::from_secs(60);
/// A file that nobody wrote to for so long has the whole turn.
const RESTS: Duration = Duration::from_millis(300);
const LONGEST_REST: Duration = Duration::from_secs(3);
/// To find a file.
const LOOKS: Duration = Duration::from_secs(5);

/// So many read at the same time, so that many large ones do not take all disks and processors. A disk that does not
/// answer holds one place.
const MOST_READERS: usize = 4;
/// Of so many conversations the server knows where the lines are, while somebody reads them part by part.
const MOST_KEPT: usize = 8;

/// Who reads a conversation now, and where the lines are of those that nobody has read to the end yet. The one that was
/// asked for last is at the end.
#[derive(Clone)]
pub struct Reads {
    places: Arc<Semaphore>,
    kept: Arc<Mutex<Vec<Index>>>,
}

impl Default for Reads {
    fn default() -> Reads {
        Reads {
            places: Arc::new(Semaphore::new(MOST_READERS)),
            kept: Arc::default(),
        }
    }
}

impl Reads {
    fn take(&self, is_it: impl Fn(&Index) -> bool) -> Option<Index> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let at = kept.iter().position(is_it)?;
        Some(kept.remove(at))
    }

    fn keep(&self, index: Index) {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.len() == MOST_KEPT {
            kept.remove(0);
        }
        kept.push(index);
    }
}

pub fn add(all: &mut Registry) {
    all.add_wait(
        "conversation.show",
        "Print what the person and an agent said and did, in one form for each agent: all of it, also long outputs, so \
         send it to a file or `less`. With `--json`, each line is one JSON object. Only for Claude Code now",
        show,
    );
    all.add_wait(
        "agent.turn",
        "For the link in an agent: says that its turn ended, or that it leaves its conversation",
        turn,
    );
}

fields! {
    struct Nothing {}

    struct Says {
        /// How the turn ended. `left`: no turn, the agent leaves this conversation
        ended: Ended,
        /// The agent's own ID of the conversation
        conversation: String,
        /// The agent's own file with the conversation
        file: Text,
    }

    struct Wanted {
        /// The pane with the agent. Without it, an ID, or a file, in a pane of Kea: that pane
        pane: Option<PaneRef>,
        /// The agent's own ID of the conversation, also of one that no pane has
        id: Option<String>,
        /// The agent's own file with the conversation
        file: Option<Text>,
        /// For a program: `next` of the answer before
        after: Option<String>,
    }

    struct Shown {
        /// The next part of the form, as lines of JSON. The end of a part can be in the middle of a line
        text: Lines,
        /// Where the next part begins. Without it: that was all
        next: Option<String>,
    }
}

/// Where a part begins: so much of the file counts, and so many steps and bytes of the next one were given.
#[derive(Debug, Clone, PartialEq)]
struct Place {
    len: u64,
    step: usize,
    byte: usize,
    /// Of the conversation. A pane can have another one by now.
    id: String,
}

impl Place {
    fn read(text: &str) -> Option<Place> {
        let mut parts = text.splitn(4, '.');
        Some(Place {
            len: parts.next()?.parse().ok()?,
            step: parts.next()?.parse().ok()?,
            byte: parts.next()?.parse().ok()?,
            id: parts.next()?.to_owned(),
        })
    }

    fn write(self) -> String {
        format!("{}.{}.{}.{}", self.len, self.step, self.byte, self.id)
    }
}

async fn show(core: Arc<Core>, args: Wanted) -> Result<Answer<Shown>, Refusal> {
    let place = args.after.as_deref().map(|after| match Place::read(after) {
        Some(place) => Ok(place),
        None => refuse(Reason::InvalidParams, "`after` is not from an answer"),
    });
    let place = place.transpose()?;
    let wanted = (args.pane, args.id, args.file);
    if !matches!(wanted, (Some(_), None, None)) && Caller::is_limited() {
        let why = "the settings of this machine allow yours only the conversation of a pane";
        return refuse(Reason::NotAllowed, why);
    }
    let (id, file) = match wanted {
        (Some(pane), None, None) => (Some(of_pane(&core, &pane)?), None),
        (None, Some(id), None) if is_id(&id) => (Some(id), None),
        (None, Some(_), None) => return refuse(Reason::InvalidParams, "`id` is no ID"),
        (None, None, Some(file)) => (None, Some(PathBuf::from(std::ffi::OsString::from(file)))),
        _ => {
            let why = "say one of these: a pane, `id`, or `file`";
            return refuse(Reason::InvalidParams, why);
        }
    };
    let (home, reads) = (core.home.clone(), core.conversations.clone());
    let places = reads.places.clone();
    let work = move || {
        let (file, notices) = match (id, file) {
            (Some(id), _) => find(&home, &id)?,
            (None, file) => (file.unwrap_or_default(), Vec::new()),
        };
        let id = file.file_stem().unwrap_or_default().to_string_lossy();
        if place.as_ref().is_some_and(|place| place.id != id) {
            let why = "this is another conversation than the one that `after` is from. Begin again without `after`";
            return refuse(Reason::InvalidParams, why);
        }
        let result = part(&reads, &file, &id, place).or_else(|why| match why {
            Unreadable::System(why) => {
                refuse(Reason::System, format!("cannot read the file: {why}"))
            }
            Unreadable::NotKnown(why) => refuse(
                Reason::System,
                format!("cannot read the conversation: {why}"),
            ),
            Unreadable::Changed => refuse(
                Reason::System,
                "the file of the agent changed while it was read. Ask again",
            ),
        })?;
        Ok(Answer { result, notices })
    };
    let work = async {
        let place = places.acquire_owned().await;
        tokio::task::spawn_blocking(move || {
            let _until_the_end = place;
            work()
        })
        .await
    };
    match timeout(READS, work).await {
        Ok(done) => done.unwrap_or_else(|_| refuse(Reason::System, "the reader failed")),
        Err(_) => refuse(Reason::NoAnswer, "the disk does not answer"),
    }
}

/// The ID of the conversation in a pane, also of an agent that has ended.
fn of_pane(core: &Core, pane: &PaneRef) -> Result<String, Refusal> {
    let terminal = core.look(|model| {
        let (pane, _) = model.look(model.resolve(pane)?)?;
        match &pane.content {
            Content::Terminal(terminal) => Ok(terminal.clone()),
            _ => refuse(Reason::NoTerminal, "the pane has no terminal"),
        }
    })?;
    let again = core.resumes.of(&terminal);
    match again.as_ref().and_then(|again| again.conversation()) {
        Some((agent, id)) if KEEPS.iter().any(|keeps| keeps.agent == agent) => Ok(id.to_owned()),
        Some((agent, _)) => {
            let why = format!("Kea cannot read a conversation of {agent} yet");
            refuse(Reason::NoLink, why)
        }
        None => {
            let why = "no agent in this pane said which conversation it has. Claude Code says it with its first \
                       message, when it has the plugin of 'kea guide claude'. Or take `--id`";
            refuse(Reason::NoLink, why)
        }
    }
}

/// Each file with this ID: its agent, when it was written, and where it is.
fn files(home: &Path, id: &str) -> Vec<(&'static str, Option<SystemTime>, PathBuf)> {
    let mut found = Vec::new();
    for keeps in &KEEPS {
        let folders = fs::read_dir(home.join(keeps.folder));
        for folder in folders.into_iter().flatten().flatten() {
            let file = folder.path().join(format!("{id}.{}", keeps.ending));
            if let Ok(about) = file.metadata()
                && about.is_file()
            {
                found.push((keeps.agent, about.modified().ok(), file));
            }
        }
    }
    found
}

/// Whether this file is the conversation of this agent with this ID.
fn is_one(home: &Path, agent: &str, id: &str, file: &Path) -> bool {
    let Ok(file) = file.canonicalize() else {
        return false;
    };
    let is_it = |found: &Path| found.canonicalize().is_ok_and(|found| found == file);
    is_id(id)
        && files(home, id)
            .iter()
            .any(|(of, _, found)| *of == agent && is_it(found))
}

choices! {
    Ended { Done = "done", Stopped = "stopped", Failed = "failed", Left = "left" }
}

#[derive(Clone, Copy)]
enum Ended {
    Done,
    Stopped,
    Failed,
    Left,
}

/// Only an agent itself says it, and only of its own pane: so no pane is named. It is no proof:
/// see [`resume::agent_that_calls`].
async fn turn(core: Arc<Core>, args: Says) -> Result<Answer<Nothing>, Refusal> {
    let Some((pane, agent)) = resume::agent_that_calls(&core) else {
        let why = "only an agent in a pane of Kea can say this, of itself";
        return refuse(Reason::NoLink, why);
    };
    let Says {
        ended,
        conversation,
        file,
    } = args;
    let (home, id) = (core.home.clone(), conversation.clone());
    let path = PathBuf::from(std::ffi::OsString::from(file.clone()));
    let look = tokio::task::spawn_blocking(move || is_one(&home, agent, &id, &path));
    match timeout(LOOKS, look).await {
        Ok(Ok(true)) => {}
        Ok(_) => {
            let why = format!("this is no file of a conversation of {agent} with this ID");
            return refuse(Reason::InvalidParams, why);
        }
        Err(_) => return refuse(Reason::NoAnswer, "the disk does not answer"),
    }
    let rests = PathBuf::from(std::ffi::OsString::from(file.clone()));
    let turn = Turn {
        pane,
        agent: agent.to_owned(),
        conversation,
        file,
        ended: match ended {
            Ended::Done => TurnEnd::Done,
            Ended::Stopped => TurnEnd::Stopped,
            Ended::Failed => TurnEnd::Failed,
            Ended::Left => TurnEnd::Left,
        },
    };
    // The agent can end now, and with it the program that asks.
    tokio::task::spawn_blocking(move || {
        rest(&rests);
        core.tell_turn(turn);
    });
    Ok(Nothing {}.into())
}

/// Claude Code writes the last answer some 80 ms after it says that the turn ended. The next turn can write on for long,
/// so this has an end.
fn rest(file: &Path) {
    let len = || file.metadata().map(|about| about.len()).ok();
    let (begun, mut before) = (Instant::now(), len());
    while begun.elapsed() < LONGEST_REST {
        sleep(RESTS);
        let now = len();
        if now == before {
            return;
        }
        before = now;
    }
}

/// The file with this ID, and what the caller should know about it.
fn find(home: &Path, id: &str) -> Result<(PathBuf, Vec<String>), Refusal> {
    let mut found: Vec<_> = files(home, id)
        .into_iter()
        .map(|(_, modified, file)| (modified, file))
        .collect();
    found.sort();
    let count = found.len();
    let Some((_, file)) = found.pop() else {
        let why =
            "this machine has no conversation with this ID. Claude Code deletes old ones itself";
        return refuse(Reason::InvalidParams, why);
    };
    let notices = match count {
        1 => Vec::new(),
        _ => vec![format!(
            "{count} files have this ID. This is the one that was written last"
        )],
    };
    Ok((file, notices))
}

fn part(reads: &Reads, file: &Path, id: &str, from: Option<Place>) -> Result<Shown, Unreadable> {
    let len = from.as_ref().map(|from| from.len);
    let index = match len.and_then(|len| reads.take(|index| index.is_of(file, len))) {
        Some(index) => index,
        None => Index::of(file, len)?,
    };
    let len = index.len();
    let mut place = from.unwrap_or(Place {
        len,
        step: 0,
        byte: 0,
        id: id.to_owned(),
    });
    let mut text = String::new();
    let next = loop {
        let Some(lines) = index.step(place.step)? else {
            break None;
        };
        let rest = lines.get(place.byte..).ok_or(Unreadable::Changed)?;
        let room = MOST_TEXT - text.len();
        if rest.len() <= room {
            text += rest;
            place.step += 1;
            place.byte = 0;
            continue;
        }
        // One that fits in the next part stays whole, so it is read once more and not cut.
        if text.is_empty() {
            let end = rest.floor_char_boundary(room);
            text += &rest[..end];
            place.byte += end;
        }
        break Some(place.write());
    };
    if next.is_some() {
        reads.keep(index);
    }
    Ok(Shown {
        text: Lines(text),
        next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An output that is larger than a part, with characters of several bytes, while the agent writes on.
    #[test]
    fn the_parts_together_are_the_whole() {
        let said = |id: &str, text: &str| {
            format!(
                "{{\"type\":\"user\",\"uuid\":\"{id}\",\"message\":{{\"content\":\"{text}\"}}}}\n"
            )
        };
        let later = said("p2", "Later");
        let (begun, rest) = later.split_at(20);
        let long = "aé漢".repeat(MOST_TEXT / 2);
        let folder = std::env::temp_dir();
        let file = folder.join(format!("kea-talk-{}-parts.jsonl", std::process::id()));
        fs::write(&file, said("p1", &long) + begun).unwrap();
        let reads = Reads::default();
        let (mut text, mut place, mut parts) = (String::new(), None, 0);
        loop {
            let Shown {
                text: Lines(more),
                next,
            } = part(&reads, &file, "own.1", place).unwrap();
            assert!(more.len() <= MOST_TEXT);
            (text, parts) = (text + &more, parts + 1);
            fs::write(&file, said("p1", &long) + begun + rest).unwrap();
            // As when many others read something else meanwhile.
            reads.take(|_| true);
            match next {
                Some(next) => place = Some(Place::read(&next).unwrap()),
                None => break,
            }
        }
        assert!(parts > 3);
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[1]["text"] == *long);
        assert_eq!(lines[2]["kind"], "line that is not whole");
    }

    /// Finding the lines of a large one takes a second. With one place for all, two readers did it again for each part.
    #[test]
    fn readers_do_not_push_each_other_out() {
        let long = "a".repeat(MOST_TEXT);
        let line = format!(r#"{{"type":"user","uuid":"p1","message":{{"content":"{long}"}}}}"#);
        let folder = std::env::temp_dir();
        let files = ["one", "two"]
            .map(|name| folder.join(format!("kea-talk-{}-{name}.jsonl", std::process::id())));
        let reads = Reads::default();
        let begin = |file: &PathBuf| {
            fs::write(file, format!("{line}\n")).unwrap();
            part(&reads, file, "own", None).unwrap().next.unwrap()
        };
        let next = files.each_ref().map(begin);
        for (file, next) in files.iter().zip(next) {
            // Now nobody can find its lines again.
            fs::remove_file(file).unwrap();
            assert!(part(&reads, file, "own", Place::read(&next)).is_ok());
        }
    }
}
