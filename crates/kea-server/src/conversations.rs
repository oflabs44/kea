//! What an agent and the person said and did, read from the agent's own file into the common form
//! ([`kea_protocol::conversation`]). Kea keeps nothing of it here.
//!
//! These files hold secrets. So no error and no log has a text of them.

mod claude;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kea_protocol::rpc::Reason;
use kea_protocol::state::Content;
use kea_protocol::text::Text;
use tokio::time::timeout;

use crate::core::Core;
use crate::messages::Caller;
use crate::model::{PaneRef, Refusal, refuse};
use crate::registry::{Answer, Lines, Registry, fields};
use crate::resume::{KEEPS, is_id};
use claude::{Index, Unreadable};

/// The most text of one answer. In JSON it can take twice as much, and that still fits in a message.
const MOST_TEXT: usize = 1 << 20;
/// A file of 300 MB takes a second or two. A disk that does not answer takes for ever.
const READS: Duration = Duration::from_secs(60);

/// The place of whoever reads a conversation now. One at a time, so that many large ones do not take all disks and
/// processors. It has where the lines of the last one are, until all of it is read.
#[derive(Clone, Default)]
pub struct Reads(Arc<Mutex<Option<Index>>>);

pub fn add(all: &mut Registry) {
    all.add_wait(
        "conversation.show",
        "Print what the person and an agent said and did, in one form for each agent: all of it, also long outputs, so \
         send it to a file or `less`. With `--json`, each line is one JSON object. Only for Claude Code now",
        show,
    );
}

fields! {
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
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    len: u64,
    step: usize,
    byte: usize,
}

impl Place {
    fn read(text: &str) -> Option<Place> {
        let mut parts = text.split('.');
        let place = Place {
            len: parts.next()?.parse().ok()?,
            step: parts.next()?.parse().ok()?,
            byte: parts.next()?.parse().ok()?,
        };
        parts.next().is_none().then_some(place)
    }

    fn write(self) -> String {
        format!("{}.{}.{}", self.len, self.step, self.byte)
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
    let work = tokio::task::spawn_blocking(move || {
        let (file, notices) = match (id, file) {
            (Some(id), _) => find(&home, &id)?,
            (None, file) => (file.unwrap_or_default(), Vec::new()),
        };
        let result = part(&reads, &file, place).or_else(|why| match why {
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
    });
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

/// The file with this ID, and what the caller should know about it.
fn find(home: &Path, id: &str) -> Result<(PathBuf, Vec<String>), Refusal> {
    let mut found = Vec::new();
    for keeps in &KEEPS {
        let folders = fs::read_dir(home.join(keeps.folder));
        for folder in folders.into_iter().flatten().flatten() {
            let file = folder.path().join(format!("{id}.{}", keeps.ending));
            if let Ok(about) = file.metadata()
                && about.is_file()
            {
                found.push((about.modified().ok(), file));
            }
        }
    }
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

fn part(reads: &Reads, file: &Path, from: Option<Place>) -> Result<Shown, Unreadable> {
    let mut kept = reads.0.lock().unwrap_or_else(PoisonError::into_inner);
    let index = kept.take().filter(|index| match from {
        Some(from) => index.is_of(file, from.len),
        None => false,
    });
    let index = match index {
        Some(index) => index,
        None => Index::of(file, from.map(|from| from.len))?,
    };
    let len = index.len();
    let mut place = from.unwrap_or(Place {
        len,
        step: 0,
        byte: 0,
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
        *kept = Some(index);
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
        let long = "aé漢".repeat(MOST_TEXT / 2);
        let folder = std::env::temp_dir();
        let file = folder.join(format!("kea-talk-{}-parts.jsonl", std::process::id()));
        fs::write(&file, said("p1", &long)).unwrap();
        let reads = Reads::default();
        let (mut text, mut place, mut parts) = (String::new(), None, 0);
        loop {
            let Shown {
                text: Lines(more),
                next,
            } = part(&reads, &file, place).unwrap();
            assert!(more.len() <= MOST_TEXT);
            (text, parts) = (text + &more, parts + 1);
            fs::write(&file, said("p1", &long) + &said("p2", "Later")).unwrap();
            // As when another one read something else meanwhile.
            *reads.0.lock().unwrap() = None;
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
        assert_eq!(lines.len(), 2);
        assert!(lines[1]["text"] == *long);
    }
}
