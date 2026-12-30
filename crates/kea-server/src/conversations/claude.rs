//! Reads a conversation of Claude Code from its own file.
//!
//! The file has a line of JSON for each thing, and a new one only goes to its end. Its format has no description, and
//! changes between versions. All here was seen in files of version 2.1 (December 2026):
//!
//! - Most lines name the one before them, so the lines are a tree. A `/rewind` leaves a branch behind. The last thing that
//!   somebody said is on the branch that counts.
//! - An answer with several tools has a line for each, and each result hangs on its own tool. So the way back from the end
//!   meets only one of them, and the others belong to it by the ID of the answer and of the tool.
//! - A compaction begins a new tree, and says where the old one ended. Often it names a line that was never written. Then
//!   it is the last one before it.
//! - A long output is in a file of its own, and the line has only its start.
//!
//! A file can have hundreds of megabytes, so it is never in memory: one pass notes where each line is and what it hangs
//! on, and then only the lines of the branch are read, one at a time.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use kea_protocol::conversation::{Asked, Choice, End, Entry, FORM, Head, Output, What};
use kea_protocol::text::Text;
use serde::Deserialize;
use serde_json::Value;
use serde_json::error::Category;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

/// The longest line that is read. The longest one seen had 3 MB, with a picture.
const MOST_LINE: u64 = 64 << 20;
/// The most of an output that has a file of its own. The longest one seen had 7 MB.
pub const MOST_OUTPUT: u64 = 32 << 20;

/// Why there is no conversation. No text of the file is in it: that can be a secret.
#[derive(Debug)]
pub enum Unreadable {
    System(io::Error),
    /// It is no conversation, or one that this Kea does not understand.
    NotKnown(String),
    /// The lines are not where they were.
    Changed,
}

impl From<io::Error> for Unreadable {
    fn from(why: io::Error) -> Unreadable {
        Unreadable::System(why)
    }
}

/// Why a line that the first pass took is not in the form as it is.
enum Fault {
    /// It has something that this does not know. A gap takes its place, and the rest goes on.
    Odd,
    Stop(Unreadable),
}

impl From<Unreadable> for Fault {
    fn from(why: Unreadable) -> Fault {
        Fault::Stop(why)
    }
}

/// A long output that was saved, by the name of its file.
pub type SavedOutput = Box<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

/// Where the lines are that count.
pub struct Index {
    /// For one that the agent deleted.
    outputs: Option<SavedOutput>,
    path: PathBuf,
    file: File,
    /// Of the file, when somebody began to read it. What comes later is not in it.
    len: u64,
    head: Head,
    title: Option<String>,
    lines: Vec<Line>,
    steps: Vec<Step>,
    /// The line with the result of each tool.
    results: HashMap<Box<str>, u32>,
}

#[derive(Clone, Copy)]
struct Line {
    at: u64,
    len: u32,
    before: Before,
}

/// What a line hangs on. It is always before it in the file, so there is no circle.
#[derive(Clone, Copy)]
enum Before {
    Nothing,
    Line(u32),
    /// On one that is not there. The last line before it takes its place.
    Lost(Option<u32>),
}

/// A part of the common form.
enum Step {
    Head,
    Gap,
    Line(u32),
    Skipped(String, u64),
}

// ---- The lines, as Claude Code writes them ----

/// What the first pass reads of each line.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sketch<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    uuid: Option<Box<str>>,
    parent_uuid: Option<Box<str>>,
    logical_parent_uuid: Option<Box<str>>,
    #[serde(default)]
    is_sidechain: bool,
    #[serde(default)]
    is_meta: bool,
    subtype: Option<String>,
    cwd: Option<String>,
    session_id: Option<String>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
    #[serde(borrow)]
    attachment: Option<&'a RawValue>,
    #[serde(borrow)]
    sessions: Option<&'a RawValue>,
    #[serde(borrow)]
    ai_title: Option<&'a RawValue>,
    #[serde(borrow)]
    custom_title: Option<&'a RawValue>,
}

/// What the second pass reads of a line that counts.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Whole<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    uuid: Option<String>,
    timestamp: Option<String>,
    #[serde(default)]
    is_compact_summary: bool,
    #[serde(default)]
    is_api_error_message: bool,
    interrupted_message_id: Option<String>,
    origin: Option<Origin>,
    #[serde(borrow)]
    message: Option<Message<'a>>,
    #[serde(borrow)]
    attachment: Option<Queued<'a>>,
    /// Of a command that ran in Claude Code itself.
    content: Option<String>,
    #[serde(borrow)]
    tool_use_result: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Message<'a> {
    id: Option<Box<str>>,
    model: Option<String>,
    #[serde(borrow)]
    content: &'a RawValue,
}

#[derive(Deserialize)]
struct Origin {
    kind: String,
    name: Option<String>,
}

/// A message that came while the agent worked.
#[derive(Deserialize)]
struct Queued<'a> {
    #[serde(borrow)]
    prompt: Option<&'a RawValue>,
    origin: Option<Origin>,
}

#[derive(Deserialize)]
struct Kind {
    #[serde(rename = "type")]
    kind: String,
}

/// A part of a message, for the first pass.
#[derive(Deserialize)]
struct Piece<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    tool_use_id: Option<Box<str>>,
    source: Option<Kind>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
}

impl Piece<'_> {
    /// `None`: it has a place in the form.
    fn strange(&self) -> Option<String> {
        let source = self.source.as_ref().map(|source| &source.kind[..]);
        match (&*self.kind, source) {
            (
                "text" | "tool_use" | "tool_result" | "tool_reference" | "thinking"
                | "redacted_thinking",
                _,
            )
            | ("image", Some("base64")) => None,
            ("image", Some(source)) => Some(format!("block image from {source}")),
            (kind, _) => Some(format!("block {kind}")),
        }
    }
}

/// A part of a message.
#[derive(Deserialize)]
struct Block<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    text: Option<String>,
    id: Option<String>,
    name: Option<String>,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    tool_use_id: Option<String>,
    #[serde(default)]
    is_error: Option<bool>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    source: Option<Picture<'a>>,
    tool_name: Option<String>,
}

#[derive(Deserialize)]
struct Picture<'a> {
    media_type: Option<String>,
    #[serde(borrow)]
    data: Option<Cow<'a, str>>,
}

/// What Claude Code noted for itself about the result of a tool.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Noted {
    persisted_output_path: Option<String>,
    persisted_output_size: Option<u64>,
    file_path: Option<String>,
    notebook_path: Option<String>,
    structured_patch: Option<serde::de::IgnoredAny>,
    bash_edit_diff: Option<ShellChanged>,
    answers: Option<BTreeMap<String, Value>>,
    annotations: Option<BTreeMap<String, Beside>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ShellChanged {
    changed_files: Vec<String>,
}

#[derive(Deserialize)]
struct Beside {
    notes: Option<String>,
}

#[derive(Deserialize)]
struct Questions {
    questions: Vec<AsksOne>,
}

#[derive(Deserialize)]
struct AsksOne {
    question: String,
    #[serde(default)]
    options: Vec<Offers>,
}

#[derive(Deserialize)]
struct Offers {
    label: String,
    description: Option<String>,
}

/// Its own bookkeeping, and what each agent has for itself: the form has no place for them, and nobody misses them. What
/// is not here is counted, so a new version shows itself.
fn is_bookkeeping(kind: &str, more: Option<&str>) -> bool {
    match kind {
        "system" => matches!(
            more,
            Some("compact_boundary" | "stop_hook_summary" | "turn_duration")
        ),
        "attachment" => matches!(
            more,
            Some(
                "agent_listing_delta"
                    | "auto_mode"
                    | "auto_mode_rules"
                    | "command_permissions"
                    | "credential_org"
                    | "critical_system_reminder"
                    | "date"
                    | "deferred_tools_delta"
                    | "deferred_tools_record"
                    | "environment"
                    | "hook_permission_decision"
                    | "hook_success"
                    | "instructions"
                    | "mcp_instructions_delta"
                    | "model"
                    | "nested_memory"
                    | "prompt_snapshot"
                    | "remote_session_change"
                    | "session_context"
                    | "silent_turn_reminder"
                    | "skill_listing"
                    | "thinking_drop"
                    | "thinking_stripped"
                    | "total_tokens_reminder"
            )
        ),
        _ => matches!(
            kind,
            "ai-title"
                | "api-request"
                | "api-request-blob"
                | "api-request-route"
                | "api-request-shape"
                | "agent-name"
                | "atis-latch"
                | "bridge-session"
                | "call-started"
                | "cost-state"
                | "custom-title"
                | "data-flow-incomplete"
                | "data-flow-records"
                | "declined-call"
                | "derived-from"
                | "file-history-delta"
                | "file-history-snapshot"
                | "last-prompt"
                | "mode"
                | "permission-mode"
                | "pr-link"
                | "queue-operation"
                | "session-owner"
                | "tools-used"
        ),
    }
}

/// Only a file. It can be a pipe, and nobody writes to it.
pub fn open(path: &Path, more: i32) -> io::Result<File> {
    let file = (OpenOptions::new().read(true))
        .custom_flags(libc::O_NONBLOCK | more)
        .open(path)?;
    match file.metadata()?.is_file() {
        true => Ok(file),
        false => Err(io::Error::other("it is not a file")),
    }
}

/// JavaScript can cut a text in the middle of an emoji, and writes the half as `\ud83d`. That is no text for anybody else.
/// The sign for what cannot be read takes its place, and is as long, so each line stays where it is.
fn mend(line: &mut [u8]) {
    let half = |line: &[u8], at: usize| {
        let unit = line.get(at..at + 6)?.strip_prefix(b"\\u")?;
        u16::from_str_radix(std::str::from_utf8(unit).ok()?, 16).ok()
    };
    let mut at = 0;
    while let Some(next) = (line.get(at..)).and_then(|rest| rest.iter().position(|c| *c == b'\\')) {
        at += next;
        at += match half(line, at) {
            Some(0xd800..=0xdbff) if matches!(half(line, at + 6), Some(0xdc00..=0xdfff)) => 12,
            Some(0xd800..=0xdfff) => {
                line[at + 2..at + 6].copy_from_slice(b"fffd");
                6
            }
            _ => 2,
        };
    }
}

/// What the second pass reads of a line. The first one took it, so when it is no JSON now, it is another line.
fn parse<'a, T: Deserialize<'a>>(line: &'a [u8]) -> Result<T, Fault> {
    serde_json::from_slice(line).map_err(|why| match why.classify() {
        Category::Data => Fault::Odd,
        _ => Fault::Stop(Unreadable::Changed),
    })
}

/// What a tool got. A reader of JSON goes only so deep, and in the form it is one deeper. What nobody could read there is
/// a text, as it was written.
fn input_of(input: &RawValue) -> Value {
    match serde_json::from_str::<[Value; 1]>(&format!("[{input}]")) {
        Ok([input]) => input,
        Err(_) => Value::String(input.get().to_owned()),
    }
}

/// The parts of a message, which can also be one text.
fn blocks(content: &RawValue) -> Option<Vec<Block<'_>>> {
    if !content.get().starts_with('"') {
        return serde_json::from_str(content.get()).ok();
    }
    Some(vec![Block {
        kind: "text".into(),
        text: Some(serde_json::from_str(content.get()).ok()?),
        id: None,
        name: None,
        input: None,
        tool_use_id: None,
        is_error: None,
        content: None,
        source: None,
        tool_name: None,
    }])
}

/// What the first pass collects.
#[derive(Default)]
struct Pass {
    lines: Vec<Line>,
    by_id: HashMap<Box<str>, u32>,
    results: HashMap<Box<str>, u32>,
    /// The lines of each answer.
    answers: HashMap<Box<str>, Vec<u32>>,
    answer_of: HashMap<u32, Box<str>>,
    /// Those that have a place in the form.
    says: BTreeSet<u32>,
    /// What a line has that this does not know.
    strange: HashMap<u32, Vec<String>>,
    /// The same for what hangs on nothing.
    skipped: BTreeMap<String, u64>,
    last_said: Option<u32>,
    /// The last line of the tree.
    last: Option<u32>,
    session: Option<String>,
    /// Each line where the folder is another one than before.
    folders: BTreeMap<u32, String>,
    folder: Option<String>,
    from: Vec<(String, String)>,
    /// The one that the person gave, and the one that Claude Code made.
    titles: [Option<String>; 2],
}

impl Pass {
    fn skip(&mut self, kind: impl Into<String>) {
        *self.skipped.entry(kind.into()).or_default() += 1;
    }

    /// `None`: it has a form that this does not know.
    fn take(&mut self, sketch: Sketch, at: u64, len: u32) -> Option<()> {
        if sketch.is_sidechain {
            self.skip("line of a helper");
            return Some(());
        }
        if sketch.kind == "derived-from"
            && let Some(sessions) = sketch.sessions
        {
            #[derive(Deserialize)]
            struct From {
                id: String,
                via: String,
            }
            let all: Vec<From> = serde_json::from_str(sessions.get()).unwrap_or_default();
            self.from
                .extend(all.into_iter().map(|from| (from.id, from.via)));
        }
        for (own, title) in (self.titles.iter_mut()).zip([sketch.custom_title, sketch.ai_title]) {
            let title = title.and_then(|title| serde_json::from_str(title.get()).ok());
            *own = title.or(own.take());
        }
        let is_said = matches!(&*sketch.kind, "user" | "assistant");
        let Some(uuid) = sketch.uuid else {
            if is_said {
                return None;
            }
            if !is_bookkeeping(&sketch.kind, sketch.subtype.as_deref()) {
                self.skip(format!("line {}", sketch.kind));
            }
            return Some(());
        };
        let own = self.lines.len() as u32;
        let is_compaction = sketch.subtype.as_deref() == Some("compact_boundary");
        let known = |id: &Option<Box<str>>| {
            let id = id.as_ref()?;
            self.by_id.get(id).copied()
        };
        let before = match &sketch.parent_uuid {
            Some(_) => match known(&sketch.parent_uuid) {
                Some(before) => Before::Line(before),
                None => Before::Lost(self.last),
            },
            None if is_compaction => match known(&sketch.logical_parent_uuid).or(self.last) {
                Some(before) => Before::Line(before),
                None => Before::Lost(None),
            },
            None => Before::Nothing,
        };
        self.lines.push(Line { at, len, before });
        self.by_id.insert(uuid, own);
        self.last = Some(own);
        if self.folder != sketch.cwd
            && let Some(folder) = sketch.cwd
        {
            self.folders.insert(own, folder.clone());
            self.folder = Some(folder);
        }
        if sketch.session_id.is_some() {
            self.session = sketch.session_id;
        }
        let mut strange = Vec::new();
        match &*sketch.kind {
            "user" | "assistant" => {
                let message: Message = serde_json::from_str(sketch.message?.get()).ok()?;
                self.last_said = Some(own);
                if let Some(id) = message.id {
                    self.answers.entry(id.clone()).or_default().push(own);
                    self.answer_of.insert(own, id);
                }
                let content = message.content.get();
                let pieces: Vec<Piece> = match content.starts_with('"') {
                    true => Vec::new(),
                    false => serde_json::from_str(content).ok()?,
                };
                for piece in pieces {
                    strange.extend(piece.strange());
                    if piece.kind != "tool_result" {
                        continue;
                    }
                    self.results.insert(piece.tool_use_id?, own);
                    let inner = piece.content.map(|content| content.get());
                    let inner = inner.and_then(|inner| serde_json::from_str(inner).ok());
                    let inner: Vec<Piece> = inner.unwrap_or_default();
                    // The way back can miss this line, and never the tool that it hangs on.
                    let tool = match before {
                        Before::Line(tool) => tool,
                        Before::Nothing | Before::Lost(_) => own,
                    };
                    for kind in inner.iter().filter_map(Piece::strange) {
                        self.strange.entry(tool).or_default().push(kind);
                    }
                }
                match sketch.is_meta {
                    true => strange.push("note of the agent to itself".to_owned()),
                    false => drop(self.says.insert(own)),
                }
            }
            "attachment" => {
                let kind = serde_json::from_str::<Kind>(sketch.attachment?.get()).ok()?;
                if kind.kind == "queued_command" {
                    self.says.insert(own);
                } else if !is_bookkeeping("attachment", Some(&kind.kind)) {
                    strange.push(format!("attachment {}", kind.kind));
                }
            }
            "system" if sketch.subtype.as_deref() == Some("local_command") => {
                self.says.insert(own);
            }
            kind => {
                let more = sketch.subtype.as_deref();
                if !is_bookkeeping(kind, more) {
                    let more = more.map_or(String::new(), |more| format!(" {more}"));
                    strange.push(format!("line {kind}{more}"));
                }
            }
        }
        if !strange.is_empty() {
            self.strange.entry(own).or_default().extend(strange);
        }
        Some(())
    }

    /// The branch that counts, from its first line.
    fn branch(&self) -> Vec<Result<u32, Lost>> {
        let mut branch = Vec::new();
        let mut now = self.last_said;
        while let Some(line) = now {
            branch.push(Ok(line));
            now = match self.lines[line as usize].before {
                Before::Nothing => None,
                Before::Line(before) => Some(before),
                Before::Lost(last) => {
                    branch.push(Err(Lost));
                    last
                }
            };
        }
        branch.reverse();
        branch
    }
}

struct Lost;

impl Index {
    /// `len`: only so much of the file counts, as when somebody began to read it. Otherwise all whole lines.
    pub fn of(path: &Path, len: Option<u64>) -> Result<Index, Unreadable> {
        let file = open(path, 0)?;
        let has = file.metadata()?.len();
        let most = len.unwrap_or(has);
        if most > has {
            return Err(Unreadable::Changed);
        }
        let mut reader = BufReader::with_capacity(1 << 20, &file).take(most);
        let mut pass = Pass::default();
        let (mut bytes, mut at, mut number) = (Vec::new(), 0, 0_u64);
        loop {
            bytes.clear();
            let read = (&mut reader)
                .take(MOST_LINE)
                .read_until(b'\n', &mut bytes)? as u64;
            if read == 0 {
                break;
            }
            number += 1;
            if bytes.last() != Some(&b'\n') {
                if read == MOST_LINE {
                    let why = format!("line {number} is longer than {} MiB", MOST_LINE >> 20);
                    return Err(Unreadable::NotKnown(why));
                }
                // Somebody writes it now, or was stopped in the middle.
                pass.skip("line that is not whole");
                break;
            }
            let start = at;
            at += read;
            mend(&mut bytes);
            let sketch = match serde_json::from_slice::<Sketch>(&bytes) {
                Ok(sketch) => sketch,
                // What hangs on it finds nothing, and the form says so there.
                Err(why) if why.classify() != Category::Data => {
                    if !bytes.trim_ascii().is_empty() {
                        pass.skip("damaged line");
                    }
                    continue;
                }
                Err(_) => return Err(not_understood(number)),
            };
            pass.take(sketch, start, read as u32)
                .ok_or_else(|| not_understood(number))?;
        }
        if pass.last_said.is_none() {
            let why = "it has no conversation of Claude Code";
            return Err(Unreadable::NotKnown(why.to_owned()));
        }
        Ok(Index::from(path, file, most, pass))
    }

    pub fn or_saved(self, outputs: SavedOutput) -> Index {
        Index {
            outputs: Some(outputs),
            ..self
        }
    }

    fn from(path: &Path, file: File, len: u64, mut pass: Pass) -> Index {
        let mut steps = vec![Step::Head];
        let mut folder = None;
        let mut done = BTreeSet::new();
        for line in pass.branch() {
            let Ok(line) = line else {
                steps.push(Step::Gap);
                continue;
            };
            // An answer has several lines, and the way back does not meet all of them.
            let all = (pass.answer_of.get(&line)).and_then(|id| pass.answers.get(id));
            let own = [line];
            for line in all.map_or(&own[..], |all| all) {
                if !done.insert(*line) {
                    continue;
                }
                if folder.is_none() {
                    let until = pass.folders.range(..=*line);
                    folder = until.last().map(|(_, folder)| folder.clone());
                }
                for kind in pass.strange.remove(line).unwrap_or_default() {
                    *pass.skipped.entry(kind).or_default() += 1;
                }
                if pass.says.contains(line) {
                    steps.push(Step::Line(*line));
                }
            }
        }
        let skipped = pass.skipped.into_iter();
        steps.extend(skipped.map(|(kind, count)| Step::Skipped(kind, count)));
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let id = pass.session.unwrap_or_else(|| name.into_owned());
        let mut from = pass.from.into_iter();
        let parent = from.find(|(from, via)| via == "resume" && *from != id);
        Index {
            outputs: None,
            path: path.to_owned(),
            file,
            len,
            head: Head {
                form: FORM,
                agent: "claude".to_owned(),
                id,
                parent: parent.map(|(from, _)| from),
                folder: folder.map(Text::Utf8),
            },
            title: pass.titles.into_iter().flatten().next(),
            lines: pass.lines,
            steps,
            results: pass.results,
        }
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn head(&self) -> &Head {
        &self.head
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// How many steps come before the words about what is left out. Those change with each new line, and what is before
    /// them mostly stays.
    pub fn body(&self) -> usize {
        let is_end = |step: &Step| matches!(step, Step::Skipped(..));
        self.steps
            .iter()
            .position(is_end)
            .unwrap_or(self.steps.len())
    }

    /// The pictures of a step, in their order, by the names that the form has for them.
    pub fn pictures(&self, step: usize) -> Result<Vec<(String, Vec<u8>)>, Unreadable> {
        let Some(Step::Line(line)) = self.steps.get(step) else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        let mut lines = VecDeque::from([*line]);
        while let Some(line) = lines.pop_front() {
            let bytes = self.read(line)?;
            let whole: Whole = match parse(&bytes) {
                Ok(whole) => whole,
                Err(Fault::Odd) => continue,
                Err(Fault::Stop(why)) => return Err(why),
            };
            let queued = whole.attachment.and_then(|queued| queued.prompt);
            let content = whole.message.map(|message| message.content).or(queued);
            let mut inner = VecDeque::from(content.and_then(blocks).unwrap_or_default());
            while let Some(block) = inner.pop_front() {
                match (&*block.kind, &block.source) {
                    ("image", Some(picture)) => found.extend(picture.read()),
                    ("tool_result", _) => {
                        let within = block.content.and_then(blocks).unwrap_or_default();
                        within
                            .into_iter()
                            .rev()
                            .for_each(|block| inner.push_front(block));
                    }
                    ("tool_use", _) => {
                        let id = block.id.as_deref();
                        lines.extend(id.and_then(|id| self.results.get(id)));
                    }
                    _ => {}
                }
            }
        }
        Ok(found)
    }

    pub fn is_of(&self, path: &Path, len: u64) -> bool {
        self.path == path && self.len == len
    }

    /// The lines of the common form for one step. `None`: that was the last one.
    pub fn step(&self, step: usize) -> Result<Option<String>, Unreadable> {
        let Some(step) = self.steps.get(step) else {
            return Ok(None);
        };
        let says = |what| Entry {
            id: None,
            at: None,
            what,
        };
        let entries = match step {
            Step::Head => return Ok(Some(line_of(&self.head))),
            Step::Gap => vec![says(What::Gap)],
            Step::Skipped(kind, count) => vec![says(What::Skipped {
                kind: kind.clone(),
                count: *count,
            })],
            Step::Line(line) => match self.entries(*line) {
                Ok(entries) => entries,
                Err(Fault::Odd) => vec![says(What::Gap)],
                Err(Fault::Stop(why)) => return Err(why),
            },
        };
        Ok(Some(entries.iter().map(line_of).collect()))
    }

    fn read(&self, line: u32) -> Result<Vec<u8>, Unreadable> {
        let Line { at, len, .. } = self.lines[line as usize];
        let mut bytes = vec![0; len as usize];
        (self.file.read_exact_at(&mut bytes, at)).map_err(|why| match why.kind() {
            io::ErrorKind::UnexpectedEof => Unreadable::Changed,
            _ => Unreadable::System(why),
        })?;
        mend(&mut bytes);
        Ok(bytes)
    }

    fn entries(&self, line: u32) -> Result<Vec<Entry>, Fault> {
        let bytes = self.read(line)?;
        let whole: Whole = parse(&bytes)?;
        let mut all = Vec::new();
        match &*whole.kind {
            "assistant" => {
                let message = whole.message.as_ref().ok_or(Fault::Odd)?;
                let model = (message.model.clone()).filter(|model| model != "<synthetic>");
                let is_own = whole.is_api_error_message || model.is_none();
                for block in blocks(message.content).ok_or(Fault::Odd)? {
                    match &*block.kind {
                        "text" => {
                            let text = block.text.unwrap_or_default();
                            if text.is_empty() {
                                continue;
                            }
                            all.push(match is_own {
                                // Such as an error of the network, which no model wrote.
                                true => note("claude", text),
                                false => What::Answer {
                                    model: model.clone(),
                                    text,
                                },
                            });
                        }
                        "tool_use" => all.push(self.tool(block)?),
                        _ => {}
                    }
                }
            }
            "system" => all.extend(
                whole
                    .content
                    .map(|text| command(&text).unwrap_or(note("command", text))),
            ),
            _ => {
                let (content, origin) = match (&whole.message, &whole.attachment) {
                    (Some(message), _) => (Some(message.content), &whole.origin),
                    (None, Some(queued)) => (queued.prompt, &queued.origin),
                    (None, None) => (None, &None),
                };
                let content = content.and_then(blocks).ok_or(Fault::Odd)?;
                // It is with its tool.
                if content.iter().all(|block| block.kind == "tool_result") {
                    return Ok(Vec::new());
                }
                let (text, pictures) = text_of(content);
                let is_stop = whole.interrupted_message_id.is_some()
                    || text.starts_with("[Request interrupted by user");
                all.push(match origin {
                    _ if whole.is_compact_summary => What::Summary { text },
                    Some(origin) if origin.kind != "human" => What::Note {
                        from: match (&*origin.kind, &origin.name) {
                            (_, Some(name)) => name.clone(),
                            ("task-notification", None) => "background".to_owned(),
                            ("peer", None) => "agent".to_owned(),
                            (kind, None) => kind.to_owned(),
                        },
                        text,
                        pictures,
                    },
                    _ if is_stop => note("claude", text),
                    _ => command(&text).unwrap_or(What::Person { text, pictures }),
                });
            }
        }
        let entry = |(at, what)| Entry {
            id: whole.uuid.as_ref().map(|id| match at {
                0 => id.clone(),
                at => format!("{id}.{at}"),
            }),
            at: whole.timestamp.clone(),
            what,
        };
        Ok(all.into_iter().enumerate().map(entry).collect())
    }

    fn tool(&self, block: Block) -> Result<What, Fault> {
        let name = block.name.unwrap_or_default();
        let input = block.input.map(input_of).unwrap_or_default();
        let result = (block.id.as_deref()).and_then(|id| self.results.get(id));
        let mut noted = Noted::default();
        let end = match result {
            None => End::Open,
            Some(line) => {
                let bytes = self.read(*line)?;
                let whole: Whole = parse(&bytes)?;
                // It has any form, one for each tool.
                noted = (whole.tool_use_result)
                    .and_then(|noted| serde_json::from_str(noted.get()).ok())
                    .unwrap_or_default();
                let content = whole.message.as_ref().map(|message| message.content);
                let blocks = content.and_then(blocks).ok_or(Fault::Odd)?;
                let is_it = |found: &Block| found.tool_use_id == block.id;
                let found = blocks.into_iter().find(is_it).ok_or(Fault::Odd)?;
                let output = self.output(found.content, &noted);
                match found.is_error {
                    Some(true) => End::Failed(output),
                    Some(false) | None => End::Done(output),
                }
            }
        };
        if name == "AskUserQuestion"
            && (matches!(end, End::Open) || noted.answers.is_some())
            && let Ok(all) = serde_json::from_value::<Questions>(input.clone())
        {
            return Ok(question(all, noted));
        }
        // `Read` names its file too, and changes nothing.
        let written = noted.structured_patch.and(noted.file_path);
        let shell = noted.bash_edit_diff.unwrap_or_default().changed_files;
        let changed = written.into_iter().chain(noted.notebook_path).chain(shell);
        Ok(What::Tool {
            name,
            input,
            end,
            changed: changed.map(Text::Utf8).collect(),
        })
    }

    fn output(&self, content: Option<&RawValue>, noted: &Noted) -> Output {
        let (text, pictures) = match content.map(|content| (content, blocks(content))) {
            Some((_, Some(blocks))) => text_of(blocks),
            // Of a form that this does not know. As it was written is better than an empty one.
            Some((content, None)) => (content.get().to_owned(), Vec::new()),
            None => Default::default(),
        };
        let whole = noted.persisted_output_path.as_deref();
        let whole = whole.and_then(|path| self.kept(path, noted.persisted_output_size));
        match whole {
            Some((output, cut)) => Output {
                output,
                cut,
                pictures,
            },
            None => Output {
                cut: noted.persisted_output_path.is_some()
                    || text.starts_with("<persisted-output>"),
                output: text,
                pictures,
            },
        }
    }

    /// A long output, and whether something of it is missing. The line has a whole path, which can be one of another
    /// machine or of anything else: only its name counts, in the folder of this conversation.
    fn kept(&self, path: &str, size: Option<u64>) -> Option<(String, bool)> {
        let name = Path::new(path).file_name()?;
        let folder = self.path.with_extension("").join("tool-results");
        let bytes = match open(&folder.join(name), libc::O_NOFOLLOW) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(MOST_OUTPUT).read_to_end(&mut bytes).ok()?;
                bytes
            }
            Err(_) => self.outputs.as_ref()?(name.to_str()?)?,
        };
        let cut = size.is_some_and(|size| (bytes.len() as u64) < size)
            || bytes.len() as u64 == MOST_OUTPUT;
        Some((String::from_utf8_lossy(&bytes).into_owned(), cut))
    }
}

fn not_understood(number: u64) -> Unreadable {
    let why = format!(
        "line {number} has a form that this Kea does not know. A newer Claude Code can have written it: update Kea"
    );
    Unreadable::NotKnown(why)
}

fn line_of(what: &impl serde::Serialize) -> String {
    serde_json::to_string(what).expect("it has only string keys") + "\n"
}

fn note(from: &str, text: String) -> What {
    What::Note {
        from: from.to_owned(),
        text,
        pictures: Vec::new(),
    }
}

/// All text of a message, and the names of its pictures.
fn text_of(blocks: Vec<Block>) -> (String, Vec<String>) {
    let (mut texts, mut pictures) = (Vec::new(), Vec::new());
    for block in blocks {
        match (&*block.kind, block.source) {
            ("image", Some(picture)) => pictures.extend(picture.read().map(|(name, _)| name)),
            ("tool_result", _) => {}
            // A tool that the agent found with its search for tools.
            ("tool_reference", _) => texts.extend(block.tool_name),
            (_, _) => texts.extend(block.text),
        }
    }
    (texts.join("\n"), pictures)
}

impl Picture<'_> {
    /// With its name.
    fn read(&self) -> Option<(String, Vec<u8>)> {
        let data = self.data.as_deref()?;
        let bytes = STANDARD.decode(data).unwrap_or_else(|_| data.into());
        let hash: String = (Sha256::digest(&bytes).iter().take(8))
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let kind = self.media_type.as_deref().unwrap_or_default();
        let ending = match kind {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "bin",
        };
        Some((format!("{hash}.{ending}"), bytes))
    }
}

/// A command that the person typed for Claude Code itself or for a shell, or what it printed.
fn command(text: &str) -> Option<What> {
    let inner = |tag: &str| {
        let (_, rest) = text.split_once(&format!("<{tag}>"))?;
        Some(rest.split_once(&format!("</{tag}>"))?.0)
    };
    let typed = |text: String| What::Person {
        text,
        pictures: Vec::new(),
    };
    if text.starts_with("<command-") {
        let args = inner("command-args").unwrap_or_default();
        return Some(typed(
            format!("{} {args}", inner("command-name")?)
                .trim()
                .to_owned(),
        ));
    }
    if text.starts_with("<bash-input>") {
        return Some(typed(format!("! {}", inner("bash-input")?)));
    }
    let printed = [
        "local-command-stdout",
        "local-command-stderr",
        "bash-stdout",
        "bash-stderr",
    ];
    if !printed
        .iter()
        .any(|tag| text.starts_with(&format!("<{tag}>")))
    {
        return None;
    }
    let printed: Vec<_> = printed.iter().filter_map(|tag| inner(tag)).collect();
    Some(note("command", printed.concat()))
}

fn question(all: Questions, noted: Noted) -> What {
    let mut answers = noted.answers.unwrap_or_default();
    let mut beside = noted.annotations.unwrap_or_default();
    let asked = all.questions.into_iter().map(|one| Asked {
        answer: answers.remove(&one.question).map(|answer| match answer {
            Value::String(answer) => answer,
            other => other.to_string(),
        }),
        note: beside
            .remove(&one.question)
            .and_then(|beside| beside.notes)
            .filter(|note| !note.is_empty()),
        choices: (one.options.into_iter())
            .map(|offer| Choice {
                label: offer.label,
                about: offer.description.filter(|about| !about.is_empty()),
            })
            .collect(),
        text: one.question,
    });
    What::Question {
        asked: asked.collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    /// A file of an invented conversation. Each line hangs on the one before it, unless it says otherwise.
    struct Invented {
        lines: Vec<Value>,
    }

    impl Invented {
        fn new() -> Invented {
            Invented { lines: Vec::new() }
        }

        fn add(&mut self, id: &str, mut line: Value) -> &mut Invented {
            let before = self.lines.iter().rev().find_map(|line| line.get("uuid"));
            let before = before.cloned().unwrap_or_default();
            let own = line.as_object_mut().unwrap();
            own.entry("parentUuid").or_insert(before);
            own.insert("uuid".to_owned(), json!(id));
            own.insert("cwd".to_owned(), json!("/srv/shop"));
            own.insert("sessionId".to_owned(), json!("own"));
            self.lines.push(line);
            self
        }

        fn person(&mut self, id: &str, text: &str) -> &mut Invented {
            self.add(
                id,
                json!({ "type": "user", "message": { "content": text } }),
            )
        }

        /// A part of the answer `m`.
        fn answer(&mut self, id: &str, answer: &str, block: Value) -> &mut Invented {
            let message = json!({ "id": answer, "model": "claude-opus-5-6", "content": [block] });
            self.add(id, json!({ "type": "assistant", "message": message }))
        }

        fn result(&mut self, id: &str, call: (&str, &str), text: &str) -> &mut Invented {
            let block = json!({ "type": "tool_result", "tool_use_id": call.1, "content": text });
            let line =
                json!({ "type": "user", "parentUuid": call.0, "message": { "content": [block] } });
            self.add(id, line)
        }

        fn with(&mut self, more: Value) -> &mut Invented {
            let line = self.lines.last_mut().unwrap().as_object_mut().unwrap();
            line.extend(more.as_object().unwrap().clone());
            self
        }

        fn text(&self) -> String {
            self.lines.iter().map(|line| format!("{line}\n")).collect()
        }

        fn read(&self, name: &str) -> Vec<Value> {
            read(name, &self.text()).unwrap()
        }
    }

    fn file(name: &str, text: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("kea-talk-{}-{name}", std::process::id()));
        fs::create_dir_all(folder.join("own/tool-results")).unwrap();
        fs::write(folder.join("own.jsonl"), text).unwrap();
        folder.join("own.jsonl")
    }

    fn all(index: &Index) -> Vec<Value> {
        let steps = (0..).map_while(|step| index.step(step).unwrap());
        let text: String = steps.collect();
        (text.lines())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn read(name: &str, text: &str) -> Result<Vec<Value>, Unreadable> {
        Index::of(&file(name, text), None).map(|index| all(&index))
    }

    fn ids(lines: &[Value]) -> Vec<&str> {
        lines
            .iter()
            .filter_map(|line| line["id"].as_str())
            .collect()
    }

    fn uses(id: &str, name: &str, input: Value) -> Value {
        json!({ "type": "tool_use", "id": id, "name": name, "input": input })
    }

    /// The way back from the end meets only the last tool. Without the others, a third of all outputs would be missing.
    #[test]
    fn tools_that_ran_beside_each_other_all_have_their_output() {
        let mut talk = Invented::new();
        talk.person("p1", "Look")
            .answer("a1", "m", uses("t1", "Read", json!({})))
            .answer("a2", "m", uses("t2", "Read", json!({})))
            .answer("a3", "m", uses("t3", "Read", json!({})))
            .result("r2", ("a2", "t2"), "two")
            .result("r1", ("a1", "t1"), "one")
            .answer("b1", "n", json!({ "type": "text", "text": "Done" }));
        let lines = talk.read("beside");
        assert_eq!(ids(&lines), ["own", "p1", "a1", "a2", "a3", "b1"]);
        let outputs: Vec<_> = lines[2..5].iter().map(|line| &line["output"]).collect();
        assert_eq!(outputs, [&json!("one"), &json!("two"), &Value::Null]);
        assert_eq!(lines[4]["end"], "open");
    }

    #[test]
    fn a_branch_that_was_left_does_not_count() {
        let mut talk = Invented::new();
        talk.person("p1", "First")
            .person("p2", "Wrong")
            .answer("a2", "m", json!({ "type": "text", "text": "So be it" }))
            .person("p3", "Right")
            .with(json!({ "parentUuid": "p1" }));
        assert_eq!(ids(&talk.read("branch")), ["own", "p1", "p3"]);
    }

    /// What was before it is there too, also when it names a line that nobody wrote.
    #[test]
    fn a_compaction_ends_nothing() {
        let mut talk = Invented::new();
        let compacts = |before: &str| json!({ "type": "system", "subtype": "compact_boundary", "parentUuid": null, "logicalParentUuid": before });
        talk.person("p1", "First")
            .add("c1", compacts("p1"))
            .person("s1", "All before")
            .with(json!({ "isCompactSummary": true }))
            .person("p2", "Second")
            .add("c2", compacts("nobody"))
            .person("p3", "Third");
        let lines = talk.read("compaction");
        assert_eq!(ids(&lines), ["own", "p1", "s1", "p2", "p3"]);
        assert_eq!(lines[2]["is"], "summary");
    }

    /// The next agent, or a person, would take it as an order of the person.
    #[test]
    fn only_the_person_speaks_as_the_person() {
        let mut talk = Invented::new();
        let queued = |kind: &str| {
            json!({ "type": "attachment", "attachment": {
                "type": "queued_command", "prompt": "Now this", "origin": { "kind": kind }
            } })
        };
        talk.person("p1", "Begin")
            .person("n1", "The build is done")
            .with(json!({ "origin": { "kind": "plugin", "name": "kea" } }))
            .add("p2", queued("human"))
            .add("n2", queued("peer"))
            .person(
                "p3",
                "<command-name>/model</command-name><command-args>opus</command-args>",
            )
            .person("n3", "<local-command-stdout>Set</local-command-stdout>")
            .person("x", "Read the skill")
            .with(json!({ "isMeta": true }));
        let lines = talk.read("speaks");
        let is = |is: &str| -> Vec<_> {
            let lines = lines.iter().filter(|line| line["is"] == is);
            lines.map(|line| line["text"].as_str().unwrap()).collect()
        };
        assert_eq!(is("person"), ["Begin", "Now this", "/model opus"]);
        assert_eq!(is("note"), ["The build is done", "Now this", "Set"]);
        assert_eq!(lines.last().unwrap()["is"], "skipped");
    }

    #[test]
    fn a_long_output_comes_from_its_own_file_and_from_no_other_place() {
        let mut talk = Invented::new();
        let kept = |path: &str| json!({ "toolUseResult": { "persistedOutputPath": path, "persistedOutputSize": 5 } });
        talk.person("p1", "Look")
            .answer("a1", "m", uses("t1", "Bash", json!({})))
            .answer("a2", "m", uses("t2", "Bash", json!({})))
            .answer("a3", "m", uses("t3", "Bash", json!({})))
            .result("r1", ("a1", "t1"), "<persisted-output>wh")
            // The folder has another name on the computer where it ran.
            .with(kept("/elsewhere/own/tool-results/b1.txt"))
            .result("r2", ("a2", "t2"), "<persisted-output>go")
            .with(kept("/elsewhere/own/tool-results/b2.txt"))
            .result("r3", ("a3", "t3"), "<persisted-output>se")
            .with(kept("/elsewhere/own/tool-results/b3.txt"));
        let path = file("long", &talk.text());
        let results = path.with_extension("").join("tool-results");
        fs::write(results.join("b1.txt"), "whole").unwrap();
        fs::write(path.with_file_name("secret"), "a secret").unwrap();
        let link = results.join("b3.txt");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(path.with_file_name("secret"), link).unwrap();
        let lines = all(&Index::of(&path, None).unwrap());
        assert_eq!(
            (&lines[2]["output"], &lines[2]["cut"]),
            (&json!("whole"), &Value::Null)
        );
        for (line, start) in [
            (&lines[3], "<persisted-output>go"),
            (&lines[4], "<persisted-output>se"),
        ] {
            assert_eq!(
                (&line["output"], &line["cut"]),
                (&json!(start), &json!(true))
            );
        }
    }

    #[test]
    fn a_tool_says_what_it_changed_and_a_question_what_the_person_said() {
        let mut talk = Invented::new();
        let picture = json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } });
        let asks = json!({ "questions": [{ "question": "Which?", "options": [{ "label": "A", "description": "The first" }] }] });
        talk.person("p1", "")
            .with(json!({ "message": { "content": [{ "type": "text", "text": "See" }, picture] } }))
            .answer("a1", "m", uses("t1", "Edit", json!({})))
            .result("r1", ("a1", "t1"), "ok")
            .with(json!({ "toolUseResult": { "filePath": "/srv/shop/a", "structuredPatch": [] } }))
            .answer("a2", "n", uses("t2", "Bash", json!({})))
            .result("r2", ("a2", "t2"), "ok")
            .with(
                json!({ "toolUseResult": { "bashEditDiff": { "changedFiles": ["/srv/shop/b"] } } }),
            )
            .answer("a3", "o", uses("t3", "AskUserQuestion", asks))
            .result("r3", ("a3", "t3"), "The person answered")
            .with(json!({ "toolUseResult": {
                "answers": { "Which?": "A" }, "annotations": { "Which?": { "notes": "but small" } }
            } }));
        let lines = talk.read("changed");
        assert_eq!(lines[1]["text"], "See");
        assert_eq!(lines[1]["pictures"], json!(["8f434346648f6b96.png"]));
        assert_eq!(lines[2]["changed"], json!(["/srv/shop/a"]));
        assert_eq!(lines[3]["changed"], json!(["/srv/shop/b"]));
        let asked = json!([{
            "text": "Which?", "choices": [{ "label": "A", "about": "The first" }], "answer": "A", "note": "but small"
        }]);
        assert_eq!(lines[4]["asked"], asked);
    }

    /// JavaScript writes half an emoji when it cuts a text, and a tool can get JSON that is deeper than its readers go.
    #[test]
    fn what_other_readers_refuse_is_never_empty() {
        let deep = |levels: usize| format!("{}7{}", "[".repeat(levels), "]".repeat(levels));
        let mut talk = Invented::new();
        talk.person("p1", "Cut HALF, whole PAIR, no \\ud83d")
            .answer("a1", "m", uses("t1", "Bash", json!({ "command": "HALF" })))
            .result("r1", ("a1", "t1"), "out HALF")
            .answer("a2", "n", uses("t2", "Deep", json!("DEEP")))
            .result("r2", ("a2", "t2"), "ODD")
            .answer("a3", "o", uses("t3", "Deep", json!("LESS")))
            .answer("a4", "q", json!({ "type": "text", "text": "ODD" }))
            .person("p2", "Last");
        let text = (talk.text())
            .replace("HALF", r"\ud83d")
            .replace("PAIR", r"\ud83d\ude00")
            .replace("\"DEEP\"", &deep(140))
            .replace("\"LESS\"", &deep(126))
            .replace("\"ODD\"", "{\"a\":1}");
        let lines = read("refused", &text).unwrap();
        assert_eq!(
            lines[1]["text"],
            "Cut \u{fffd}, whole \u{1f600}, no \\ud83d"
        );
        assert_eq!(lines[2]["input"]["command"], "\u{fffd}");
        assert_eq!(lines[2]["output"], "out \u{fffd}");
        assert_eq!(lines[3]["input"], *deep(140));
        assert_eq!(lines[3]["output"], "{\"a\":1}");
        assert!(lines[4]["input"].is_array());
        assert_eq!(lines[5]["is"], "gap");
        assert_eq!(lines[6]["text"], "Last");
    }

    /// Also in a result that the way back from the end does not meet.
    #[test]
    fn what_an_output_has_beside_text_is_counted() {
        let mut talk = Invented::new();
        let results = |tool: &str, inner: Value| {
            let block = json!({ "type": "tool_result", "tool_use_id": tool, "content": [inner] });
            json!({ "message": { "content": [block] } })
        };
        let by_address = json!({ "type": "image", "source": { "type": "url", "url": "https://shop.example/a.png" } });
        let pdf = json!({ "type": "document", "source": { "type": "base64", "data": "aGk=" } });
        talk.person("p1", "Look")
            .answer("a1", "m", uses("t1", "Read", json!({})))
            .answer("a2", "m", uses("t2", "Read", json!({})))
            .answer("a3", "m", uses("t3", "Read", json!({})))
            .result("r1", ("a1", "t1"), "")
            .with(results("t1", pdf))
            .result("r2", ("a2", "t2"), "")
            .with(results("t2", by_address))
            .result("r3", ("a3", "t3"), "")
            .with(results("t3", json!({ "type": "hologram" })));
        let lines = talk.read("inner");
        let kinds: Vec<_> = lines
            .iter()
            .filter_map(|line| line["kind"].as_str())
            .collect();
        assert_eq!(
            kinds,
            ["block document", "block hologram", "block image from url"]
        );
    }

    #[test]
    fn what_is_new_is_counted_and_what_is_damaged_is_said() {
        let mut talk = Invented::new();
        talk.person("p1", "First")
            .person("p2", "Lost")
            .answer("a1", "m", json!({ "type": "hologram" }))
            .add("d1", json!({ "type": "dance" }))
            .person("p3", "Last");
        talk.lines.push(json!({ "type": "weather" }));
        let text = talk.text().replacen("Lost\"", "Lo", 1) + r#"{"type":"user","uu"#;
        let lines = read("strange", &text).unwrap();
        let is: Vec<_> = lines[1..]
            .iter()
            .map(|line| line["is"].as_str().unwrap())
            .collect();
        assert_eq!(is[..3], ["person", "gap", "person"]);
        let skipped: Vec<_> = lines[4..]
            .iter()
            .map(|line| line["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            skipped,
            [
                "block hologram",
                "damaged line",
                "line dance",
                "line that is not whole",
                "line weather"
            ]
        );
    }

    /// Half of it would look like all of it. And why it is refused has no text of the file.
    #[test]
    fn a_file_with_another_form_is_refused() {
        let mut talk = Invented::new();
        talk.person("p1", "First")
            .add("a1", json!({ "type": "assistant", "message": "a secret" }));
        let other = "{\"type\":\"session\",\"id\":\"a secret\"}\n";
        for text in [&talk.text(), other, "a secret\n", ""] {
            let Err(Unreadable::NotKnown(why)) = read("other", text) else {
                panic!("{text}");
            };
            assert!(!why.contains("secret"), "{why}");
        }
    }
}
