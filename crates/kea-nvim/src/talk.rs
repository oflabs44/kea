//! What Neovim says and asks, as data (`ext_messages`, `:help ui-messages`). The server keeps a [`Talk`] from Neovim's
//! events, and a client gets the [`Notes`], the [`Question`], and the [`Foot`] when they changed.
//!
//! [`shows`] is the one table that decides what a person sees of a message, and where.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rmpv::Value;

use crate::command::{CommandLine, Kind};
use crate::screen::event;

/// The events that a client gets.
pub(crate) const NOTES: &str = "kea_notes";
pub(crate) const QUESTION: &str = "kea_question";
pub(crate) const FOOT: &str = "kea_foot";
/// What a language server does now, or nothing when it is done. `editor.lua` sends it.
pub const PROGRESS: &str = "kea_progress";
/// The answer to a question is a secret. `editor.lua` sends it.
pub const SECRET: &str = "kea_secret";

/// Whether Neovim refuses to quit now because of Kea, which asks instead. `editor.lua` sends it.
pub const REFUSES: &str = "kea_refuses";

/// What a note with this ID offers has no sense any more. `editor.lua` sends it.
pub const OVER: &str = "kea_over";

/// What Kea itself says in an editor: its ID, its level, and its parts. `editor.lua` sends it.
pub const NOTE: &str = "kea_note";
/// The ID of each message that has a [`NOTE`]. The message is only for `:messages`.
const OWN: &str = "kea_";

/// Why a write asks. In another language than English, it is a note, and the question has the words of Neovim.
const CHANGED: &str = "The file has been changed since reading it";

/// So many notes go to a client, and those with an offer. It counts the others.
const MOST_NOTES: usize = 10;
/// The most characters of a title, and those of a text that stands in the card without a click.
const MOST_TITLE: usize = 100;
const MOST_TEXT: usize = 200;
/// The most details of one note, in bytes. `:messages` has all of them.
const LONGEST: usize = 4 << 10;
/// After this time, a client that comes new does not get it any more.
const OLD: Duration = Duration::from_secs(10);
/// The begin of the ID that `editor.lua` gives a note about text that no pane shows. The number of its buffer follows.
const HIDDEN: &str = "kea_hidden_";
/// The same for the finer colours that Kea can get for the language of a buffer.
const COLOURS: &str = "kea_colours_";
/// The ID of the note that the setup changed.
const SETUP: &str = "kea_setup";
/// The name of [`Offer::Restart`] for a client.
const RESTART: &str = "restart";
/// The most that is kept of what one command wrote, in bytes, and the most rows of messages for an older client.
const MOST_OUTPUT: usize = 1 << 20;
const MOST_ROWS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    /// It stays until it is done.
    Progress,
    Info,
    Warning,
    Error,
}

impl Level {
    const ALL: [(Level, &str); 4] = [
        (Level::Progress, "progress"),
        (Level::Info, "info"),
        (Level::Warning, "warning"),
        (Level::Error, "error"),
    ];

    pub fn name(self) -> &'static str {
        let is_it = |(level, _): &&(Level, &str)| *level == self;
        Self::ALL
            .iter()
            .find(is_it)
            .map_or("info", |(_, name)| name)
    }

    fn of(name: &str) -> Level {
        let found = Self::ALL.iter().find(|(_, own)| *own == name);
        found.map_or(Level::Info, |(level, _)| *level)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// It grows with each new one, so a client knows how many it did not get. 0 for [`Level::Progress`].
    pub number: u64,
    pub level: Level,
    pub says: Says,
    /// So many times in a row.
    pub times: u64,
    /// What the person can do about it.
    pub offer: Option<Offer>,
}

impl Note {
    /// The name of this note in the list of the server: `program` is its Neovim. The same offer again has the same one.
    pub fn key(&self, program: u64) -> String {
        match self.offer {
            Some(Offer::Show(buffer)) => format!("{program}/show/{buffer}"),
            Some(Offer::Colours(buffer)) => format!("{program}/colours/{buffer}"),
            Some(Offer::Restart) => format!("{program}/restart"),
            None => format!("{program}/{}", self.number),
        }
    }
}

/// The parts of a note. Only the title is always there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Says {
    pub title: String,
    /// At most two short sentences.
    pub text: String,
    /// What a program wrote, or whatever else is long.
    pub details: String,
}

impl Says {
    /// What somebody wrote as one text: the first line is the title, and the rest are details. When that line is too long
    /// for a title, the details have all of it.
    pub fn of(text: &str) -> Says {
        let text = text.trim();
        let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
        let (title, details) = match first.char_indices().nth(MOST_TITLE) {
            None => (first.trim_end().to_owned(), rest),
            Some((most, _)) => {
                let end = first[..most].rfind(' ').unwrap_or(most);
                (format!("{}\u{2026}", first[..end].trim_end()), text)
            }
        };
        Says {
            title,
            text: String::new(),
            details: cut(details.trim_matches('\n').trim_end()),
        }
    }

    /// The same with a title of its own. A long text goes to the details.
    fn titled(title: &str, text: &str, details: &str) -> Says {
        let own = Says::of(title);
        let text = text.trim();
        let is_short = text.lines().count() <= 2 && text.chars().count() <= MOST_TEXT;
        let (text, long) = if is_short { (text, "") } else { ("", text) };
        let details = [&own.details, long, details.trim_end()];
        Says {
            title: own.title,
            text: text.to_owned(),
            details: cut(&joined_lines(details)),
        }
    }

    /// All of it, for who reads it as text.
    pub fn whole(&self) -> String {
        joined_lines([&self.title, &self.text, &self.details])
    }

    pub fn is_only_title(&self) -> bool {
        self.text.is_empty() && self.details.is_empty()
    }
}

fn joined_lines(parts: [&str; 3]) -> String {
    let parts = parts.into_iter().filter(|part| !part.is_empty());
    parts.collect::<Vec<_>>().join("\n")
}

fn cut(details: &str) -> String {
    match details.len() > LONGEST {
        true => format!(
            "{}\u{2026}",
            &details[..details.floor_char_boundary(LONGEST)]
        ),
        false => details.to_owned(),
    }
}

/// The one choice that a note has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// It is about the text in this buffer, which no pane shows. `editor bring` brings it back.
    Show(u64),
    /// Finer colours for the language of this buffer. `editor colours --get` gets them.
    Colours(u64),
    /// The setup changed, and `editor restart --ask` makes it count.
    Restart,
}

impl Offer {
    /// On its button.
    pub fn says(self) -> &'static str {
        match self {
            Offer::Show(_) => "Show it",
            Offer::Colours(_) => "Get them",
            Offer::Restart => "Restart the editor",
        }
    }

    /// By the ID that `editor.lua` gives the note.
    fn of(id: &str) -> Option<Offer> {
        let buffer = |of: &str| id.strip_prefix(of)?.parse().ok();
        let shows = buffer(HIDDEN).map(Offer::Show);
        let colours = buffer(COLOURS).map(Offer::Colours);
        (shows.or(colours)).or((id == SETUP).then_some(Offer::Restart))
    }
}

/// The last ones, the newest at the end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notes(pub Vec<Note>);

/// What the footer has of Neovim.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Foot {
    /// The keys of a command that is not whole, such as `2d`.
    pub keys: String,
    /// Which match this is, and of how many: `2/3`.
    pub found: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// Each question has another one, and so has each match of `:s///c`.
    pub number: u64,
    pub says: String,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// One of these, or none of them (Esc).
    Choice {
        choices: Vec<Choice>,
        /// The one that Enter takes when nobody goes to another.
        first: usize,
        /// It is about the match at the cursor, which one must see.
        is_replace: bool,
        /// The key for none of them. Only the server needs it.
        none: &'static str,
    },
    /// What one writes, as the command line of Neovim has it.
    Text {
        text: String,
        /// The place of the cursor, in bytes.
        at: usize,
        is_secret: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    /// A letter or a number that chooses it.
    pub key: String,
}

/// What becomes of a message.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shows {
    /// A person sees it anyway, or asked for something else.
    Nothing,
    Note(Level),
    /// A command wrote it: one line is a note, and more are a list ([`Talk::take_output`]).
    Output,
    /// The question that comes next.
    Asks,
    /// The number of a match, for the footer.
    Found,
}

/// `typed`: a person typed the command that said it. `level`: by the colour that Neovim gives it.
fn shows(kind: &str, id: &str, typed: bool, level: Level, text: &str) -> Shows {
    match kind {
        _ if id.starts_with(OWN) => Shows::Nothing,
        "confirm" => Shows::Asks,
        _ if text.contains(CHANGED) => Shows::Asks,
        "search_count" => Shows::Found,
        "emsg" | "echoerr" | "lua_error" | "rpc_error" => Shows::Note(Level::Error),
        // The text, the cursor, the footer, or the title of the pane has it.
        "empty" | "bufwrite" | "undo" | "search_cmd" | "completion" | "quickfix" | "shell_cmd" => {
            Shows::Nothing
        }
        // Neovim 0.12 has no kind for a write.
        "progress" if id == "bufwrite" || id.starts_with("nvim.buf") => Shows::Nothing,
        "progress" => Shows::Note(Level::Info),
        "wmsg" => Shows::Note(Level::Warning),
        "list_cmd" | "shell_out" | "shell_err" | "shell_ret" | "verbose" | "wildlist" => {
            Shows::Output
        }
        _ if typed && level <= Level::Info => Shows::Output,
        // "3 lines yanked", "2 fewer lines", "--No lines in buffer--".
        "" if text.starts_with(|c: char| c.is_ascii_digit() || c == '-') => Shows::Nothing,
        _ => Shows::Note(level),
    }
}

/// A piece of what Neovim wrote, with the number of its highlight group, or 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    pub group: u64,
}

#[derive(Debug)]
struct Kept {
    note: Note,
    /// Neovim's name for it. The same one again takes its place.
    id: Value,
    since: Instant,
    /// The pane that had the keys when it came. `None`: none was there yet.
    pane: Option<u64>,
}

/// What Neovim said and asks.
#[derive(Debug, Default)]
pub(crate) struct Talk {
    /// The number of the last note.
    last: u64,
    notes: VecDeque<Kept>,
    /// What a language server does now.
    progress: Option<String>,
    /// What the command that runs wrote so far.
    output: VecDeque<Piece>,
    output_size: usize,
    /// The text of the question that comes or is open.
    asked: Vec<Piece>,
    /// How many command lines and questions have closed.
    closed: u64,
    /// Somebody types a command. Until it runs, only plugins say something, although Neovim calls that the output of a
    /// typed command.
    is_typing: bool,
    is_secret: bool,
    /// What it says about that is not for a person.
    refuses: bool,
    foot: Foot,
    /// All that was said since the last key, for a client that has it as rows.
    rows: Vec<String>,
    /// In the picture of a client: what the server said last.
    told: Told,
}

#[derive(Debug, Default)]
struct Told {
    notes: Notes,
    question: Option<Question>,
}

fn pieces(content: Option<&Value>) -> Vec<Piece> {
    let content = content.and_then(Value::as_array).into_iter().flatten();
    let pieces = content.filter_map(|piece| {
        let [_, text, group @ ..] = piece.as_array()?.as_slice() else {
            return None;
        };
        let text = match text {
            Value::String(text) => String::from_utf8_lossy(text.as_bytes()).replace('\r', ""),
            _ => return None,
        };
        let group = group.first().and_then(Value::as_u64).unwrap_or(0);
        Some(Piece { text, group })
    });
    pieces.collect()
}

fn joined<'a>(pieces: impl IntoIterator<Item = &'a Piece>) -> String {
    pieces.into_iter().map(|piece| &piece.text[..]).collect()
}

/// Without what only a programmer of Neovim needs: the code (`E492: `), and where in a script it was.
fn plain(text: &str) -> &str {
    let mut text = text.trim();
    loop {
        let before = text;
        for begin in [
            "Lua: ",
            "Lua chunk: ",
            "Lua :",
            "Error in ",
            "Vim:",
            "Error executing Lua callback: ",
            "Error executing vim.schedule lua callback: ",
        ] {
            text = text.strip_prefix(begin).unwrap_or(text);
        }
        if let Some((code, rest)) = text.split_once(": ") {
            let digits = code.strip_prefix(['E', 'W']).unwrap_or_default();
            let is_code = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
            // `[string ":lua"]:1`, and `Vim(edit):E37`.
            let is_place = code.starts_with("[string ") || code.starts_with("Vim(");
            if is_code || is_place {
                text = rest;
            }
        }
        if text == before {
            return text;
        }
    }
}

/// `/home/me/init.lua:2: boom`: the file, the line, and the rest.
fn at_line(text: &str) -> Option<(&str, u32, &str)> {
    let (before, rest) = text.split_once(": ")?;
    let (file, n) = before.rsplit_once(':')?;
    Some((file, n.parse().ok()?, rest))
}

/// What went wrong, and as its text the file and the line where it was. Neovim says those first, with the whole path,
/// and a list of calls at the end. The details have all of that.
fn fault(raw: &str) -> Says {
    let (text, calls) = raw.split_once("\nstack traceback:").unwrap_or((raw, ""));
    let mut lines = text.trim().lines();
    let mut place = None;
    let mut says = Vec::new();
    if let Some(first) = lines.clone().next()
        && let Some(whole) = first.strip_prefix("Error in ")
        && let Some(whole) = whole.strip_suffix(':')
    {
        lines.next();
        place = Some((whole, None));
    }
    for line in lines {
        let number = line.strip_prefix("line ").and_then(|n| n.strip_suffix(':'));
        if let (Some(n), Some((_, at @ None))) = (number, &mut place) {
            *at = n.trim().parse::<u32>().ok();
            continue;
        }
        let mut line = plain(line);
        // `/home/me/init.lua:2: `, or `...me/init.lua:2: `.
        if says.is_empty()
            && line.starts_with(['/', '.', '~'])
            && let Some((file, n, rest)) = at_line(line)
        {
            (place, line) = (Some((file, Some(n))), rest);
        }
        says.push(line.to_owned());
    }
    // Lua of Neovim itself found it, such as `vim.keymap.set`: the line that called it is the one to mend.
    if let Some((_, None)) = place {
        let mut calls = calls.lines().map(str::trim);
        let own = calls.find_map(|call| {
            let (file, n, _) = at_line(call.strip_prefix(['/', '.', '~']).and(Some(call))?)?;
            (!file.contains("/nvim/runtime/")).then_some((file, Some(n)))
        });
        place = own.or(place);
    }
    let mut says = Says::of(&says.join("\n"));
    if let Some((file, at)) = place {
        let file = file.rsplit('/').next().unwrap_or(file);
        let place = match at {
            Some(at) => format!("{file}, line {at}"),
            None => file.to_owned(),
        };
        match says.title.is_empty() {
            true => says.title = place,
            false => says.text = place,
        }
    }
    if raw.trim().contains('\n') {
        says.details = cut(raw.trim());
    }
    says
}

impl Talk {
    /// `level`: that of a highlight. `true`: the event is one of the messages.
    pub(crate) fn event(
        &mut self,
        name: &str,
        args: &[Value],
        level: impl Fn(u64) -> Level,
    ) -> bool {
        let flag = |i: usize| args.get(i).and_then(Value::as_bool) == Some(true);
        let text = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or_default();
        match name {
            // `[kind, content, replace_last, history, append, id, trigger]`
            "msg_show" => {
                let looks = args.get(1).and_then(Value::as_array).into_iter().flatten();
                let looks =
                    looks.filter_map(|piece| level(piece.as_array()?.first()?.as_u64()?).into());
                let level = looks.max().unwrap_or(Level::Info);
                let id = args.get(5).cloned().unwrap_or(Value::Nil);
                self.said(
                    text(0),
                    pieces(args.get(1)),
                    flag(4),
                    &id,
                    text(6) == "typed_cmd" && !self.is_typing,
                    level,
                );
            }
            "msg_showcmd" => self.foot.keys = joined(&pieces(args.first())),
            // One of an unfinished key of the last question is not for the next one.
            "cmdline_hide" => {
                self.closed += 1;
                // The one below it is still open, such as after `Ctrl+R =`.
                self.is_typing = args.first().and_then(Value::as_u64) > Some(1);
                self.is_secret = false;
                self.asked.clear();
                return false;
            }
            "cmdline_show" => {
                self.is_typing = true;
                let is_question = args.get(2).and_then(Value::as_str) == Some("");
                // What it said before belongs to what it asks now, such as why it asks.
                if is_question && !self.output.is_empty() && self.asked.is_empty() {
                    self.asked = self.take_output();
                }
                return false;
            }
            SECRET => self.is_secret = true,
            REFUSES => self.refuses = flag(0),
            NOTE => {
                let says = Says::titled(text(2), text(3), text(4));
                let id = args.first().cloned().unwrap_or(Value::Nil);
                self.note(Level::of(text(1)), says, id);
            }
            PROGRESS => self.progress = args.first().and_then(Value::as_str).map(str::to_owned),
            // The list that comes now has them all.
            "msg_history_show" => self.notes.retain(|kept| kept.note.offer.is_some()),
            OVER => self.notes.retain(|kept| Some(&kept.id) != args.first()),
            NOTES => self.told.notes = Notes::read(args),
            QUESTION => self.told.question = Question::read(args),
            FOOT => self.foot = Foot::read(args),
            // The footer has the mode and what is recorded.
            "msg_showmode" | "msg_ruler" | "msg_clear" => {}
            _ => return false,
        }
        true
    }

    fn said(
        &mut self,
        kind: &str,
        pieces: Vec<Piece>,
        goes_on: bool,
        id: &Value,
        typed: bool,
        level: Level,
    ) {
        let text = joined(&pieces);
        if self.refuses && ["E37:", "E162:"].iter().any(|code| text.contains(code)) {
            return;
        }
        if !matches!(kind, "empty" | "search_cmd" | "confirm") {
            self.rows.extend(text.lines().map(str::to_owned));
            let over = self.rows.len().saturating_sub(MOST_ROWS);
            self.rows.drain(..over);
        }
        match shows(kind, id.as_str().unwrap_or_default(), typed, level, &text) {
            Shows::Nothing => {}
            Shows::Asks => self.asked = pieces,
            Shows::Found => self.foot.found = found(&text),
            // `K` in a Vim script. Somebody who types `:help` reads what they typed.
            Shows::Note(_) if !typed && text.contains("E149:") => {
                let says = Says::of("Nothing is known about this word");
                self.note(Level::Info, says, id.clone());
            }
            Shows::Note(Level::Error) => {
                self.note(Level::Error, fault(&text), id.clone());
            }
            Shows::Note(level) => self.note(level, Says::of(plain(&text)), id.clone()),
            Shows::Output => {
                if !goes_on && !self.output.is_empty() {
                    self.write(Piece {
                        text: "\n".to_owned(),
                        group: 0,
                    });
                }
                pieces.into_iter().for_each(|piece| self.write(piece));
            }
        }
    }

    fn write(&mut self, piece: Piece) {
        self.output_size += piece.text.len();
        self.output.push_back(piece);
        while self.output_size > MOST_OUTPUT && self.output.len() > 1 {
            let first = self.output.pop_front();
            self.output_size -= first.map_or(0, |first| first.text.len());
        }
    }

    fn note(&mut self, level: Level, says: Says, id: Value) {
        if says.title.is_empty() {
            return;
        }
        if let Some(last) = self.notes.back_mut()
            && last.note.says == says
            && last.note.level == level
            && last.since.elapsed() < OLD
        {
            // Several saves are one change of the setup.
            if last.note.offer != Some(Offer::Restart) {
                last.note.times += 1;
            }
            last.since = Instant::now();
            return;
        }
        let is_named = id.as_str().is_some();
        self.notes.retain(|kept| !is_named || kept.id != id);
        let offer = id.as_str().and_then(Offer::of);
        self.last += 1;
        self.notes.push_back(Kept {
            note: Note {
                number: self.last,
                level,
                says,
                times: 1,
                offer,
            },
            id,
            since: Instant::now(),
            pane: None,
        });
        let mut plain = (self.notes.iter()).filter(|kept| kept.note.offer.is_none());
        if let Some(oldest) = plain.next().map(|kept| kept.note.number)
            && plain.count() >= MOST_NOTES
        {
            self.notes.retain(|kept| kept.note.number != oldest);
        }
    }

    pub(crate) fn has_output(&self) -> bool {
        !self.output.is_empty()
    }

    /// What the command wrote that ran, when it is a list of several lines. One line is a note.
    pub(crate) fn take_list(&mut self) -> Option<Vec<Piece>> {
        let pieces = self.take_output();
        let text = joined(&pieces);
        if text.trim().lines().nth(1).is_some() {
            return Some(pieces);
        }
        self.note(Level::Info, Says::of(plain(&text)), Value::Nil);
        None
    }

    fn take_output(&mut self) -> Vec<Piece> {
        self.output_size = 0;
        std::mem::take(&mut self.output).into()
    }

    /// Notes that no pane has belong to this one, and so do those of a pane that is gone.
    pub(crate) fn adopt(&mut self, pane: u64, panes: &[u64]) {
        for kept in &mut self.notes {
            if kept.pane.is_none_or(|own| !panes.contains(&own)) {
                kept.pane = Some(pane);
            }
        }
    }

    /// Somebody typed, so an older client does not show the messages any more, and the number of a match is old.
    pub(crate) fn typed(&mut self) {
        self.rows.clear();
        self.foot.found = None;
    }

    // ---- What a client gets ----

    /// `has_keys`: the pane has them, and its footer says what a language server does. `first`: the number of the first
    /// one that this client gets ([`Talk::first_new`]).
    pub(crate) fn notes_of(&self, pane: u64, has_keys: bool, first: u64) -> Notes {
        let progress = self.progress.iter().filter(|_| has_keys);
        let progress = progress.map(|says| Note {
            number: 0,
            level: Level::Progress,
            says: Says {
                title: says.clone(),
                ..Says::default()
            },
            times: 1,
            offer: None,
        });
        let is_new = |note: &Note| note.number >= first || note.offer.is_some();
        let is_own = |kept: &&Kept| kept.pane == Some(pane) && is_new(&kept.note);
        let own = self.notes.iter().filter(is_own);
        Notes(progress.chain(own.map(|kept| kept.note.clone())).collect())
    }

    /// Those of all panes, each with its pane, the oldest first.
    pub(crate) fn notes(&self) -> impl Iterator<Item = (Option<u64>, &Note)> {
        self.notes.iter().map(|kept| (kept.pane, &kept.note))
    }

    pub(crate) fn count_from(&mut self, number: u64) {
        self.last = number;
    }

    /// The errors among the notes, the oldest first.
    pub(crate) fn errors(&self) -> impl Iterator<Item = String> {
        let notes = self.notes.iter().map(|kept| &kept.note);
        let errors = notes.filter(|note| note.level == Level::Error);
        errors.map(|note| note.says.whole())
    }

    /// The number of the first note that a client gets that comes new now.
    pub(crate) fn first_new(&self) -> u64 {
        let new = self.notes.iter().find(|kept| kept.since.elapsed() < OLD);
        new.map_or(self.last + 1, |kept| kept.note.number)
    }

    /// In the picture of a client.
    pub(crate) fn told_notes(&self) -> &Notes {
        &self.told.notes
    }

    pub(crate) fn foot(&self) -> &Foot {
        &self.foot
    }

    pub(crate) fn rows(&self) -> &[String] {
        &self.rows
    }

    /// The text of the question, before its last row with the prompt.
    pub(crate) fn asked_rows(&self) -> Vec<String> {
        joined(&self.asked)
            .trim()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The question that this command line is. In the picture of a client, the one that the server told.
    pub(crate) fn question(&self, line: Option<&CommandLine>) -> Option<Question> {
        let Some(line) = line else {
            return self.told.question.clone();
        };
        let Kind::Question { prompt } = &line.kind else {
            return None;
        };
        let asked = joined(&self.asked);
        let (says, answer) = read_question(asked.trim(), prompt).unwrap_or_else(|| {
            let says = [asked.trim(), prompt.trim()].join("\n");
            let answer = Answer::Text {
                text: line.text.clone(),
                at: line.at,
                is_secret: self.is_secret,
            };
            (says.trim().trim_end_matches(':').to_owned(), answer)
        });
        Some(Question {
            number: self.closed + 1,
            says,
            answer,
        })
    }
}

/// `/word      [2/45]`, where `W` is before the number when the search began again at the other end.
fn found(says: &str) -> Option<(String, String)> {
    let (_, count) = says.trim_end().strip_suffix(']')?.rsplit_once('[')?;
    let (this, all) = count.split_once('/')?;
    Some((this.to_owned(), all.to_owned()))
}

/// The questions that one answers by choosing. `asked`: what Neovim said before the prompt.
fn read_question(asked: &str, prompt: &str) -> Option<(String, Answer)> {
    let choice = |label: &str, key: &str| Choice {
        label: label.to_owned(),
        key: key.to_owned(),
    };
    let one_of = |choices, first, none| Answer::Choice {
        choices,
        first,
        is_replace: false,
        none,
    };
    // `:s///c`. These two keys are in it in each language.
    if prompt.contains("^E") && prompt.contains("^Y") {
        let with = prompt.strip_prefix("replace with ");
        let with = with.and_then(|rest| rest.rsplit_once("? (y)"));
        let says = match with {
            Some(("", _)) => "Take this away?".to_owned(),
            Some((with, _)) => format!("Replace this with \u{201c}{with}\u{201d}?"),
            None => "Replace this?".to_owned(),
        };
        let choices = vec![
            choice("Replace", "y"),
            choice("Skip", "n"),
            choice("Replace all that follow", "a"),
            choice("Replace, then stop", "l"),
            choice("Stop", "q"),
        ];
        let answer = Answer::Choice {
            choices,
            first: 0,
            is_replace: true,
            none: "q",
        };
        return Some((says, answer));
    }
    if prompt.trim_end().ends_with("(y/n)?") {
        if asked.contains(CHANGED) {
            let says = "The file changed on the disk after you opened it.";
            let choices = vec![
                choice("Write over it", "y"),
                choice("Leave the file as it is", "n"),
            ];
            return Some((says.to_owned(), one_of(choices, 1, "n")));
        }
        let says = prompt.trim_end().trim_end_matches("(y/n)?").trim();
        let says = [plain(asked), says].join("\n").trim().to_owned();
        return Some((
            says,
            one_of(vec![choice("Yes", "y"), choice("No", "n")], 1, "n"),
        ));
    }
    if prompt.contains("any key") {
        let says = plain(asked).to_owned();
        return Some((says, one_of(vec![choice("Go on", "space")], 0, "space")));
    }
    if asked.is_empty() {
        return None;
    }
    if let Some((choices, first)) = buttons(prompt) {
        return Some((plain(asked).to_owned(), one_of(choices, first, "escape")));
    }
    // `inputlist()`, `z=`, `:tselect`: a number for each row.
    let numbered = |row: &str| {
        let row = row.trim_start().trim_start_matches(['>', '*']).trim_start();
        let digits = row.find(|c: char| !c.is_ascii_digit())?;
        let rest = row[digits..].trim_start_matches(['.', ':', ')']).trim();
        (digits > 0 && !rest.is_empty()).then(|| choice(rest, &row[..digits]))
    };
    let choices: Vec<_> = asked.lines().filter_map(numbered).collect();
    if choices.is_empty() {
        return None;
    }
    let says = asked.lines().take_while(|row| numbered(row).is_none());
    let says = says.collect::<Vec<_>>().join("\n");
    Some((
        says.trim().trim_end_matches(':').to_owned(),
        one_of(choices, 0, "escape"),
    ))
}

/// `[Y]es, (N)o, (C)ancel: `, as `confirm()` writes them: the key of the first one is in `[ ]`. Adapted from Kea v1
/// (`src/overlays.rs`, see `NOTICE.md`).
fn buttons(prompt: &str) -> Option<(Vec<Choice>, usize)> {
    let list = prompt.trim_end().strip_suffix(':')?;
    let button = |part: &str| {
        let (open, is_first) = match (part.find('['), part.find('(')) {
            (Some(at), other) if other.is_none_or(|other| at < other) => (at, true),
            (_, other) => (other?, false),
        };
        let mut rest = part[open + 1..].chars();
        let key = rest.next()?;
        if rest.next()? != if is_first { ']' } else { ')' } {
            return None;
        }
        let label = format!("{}{key}{}", &part[..open], rest.as_str());
        let key = key.to_lowercase().collect();
        Some((Choice { label, key }, is_first))
    };
    let (mut choices, mut first): (Vec<Choice>, usize) = (Vec::new(), 0);
    for part in list.split(", ") {
        match button(part) {
            Some((choice, is_first)) => {
                if is_first {
                    first = choices.len();
                }
                choices.push(choice);
            }
            // The words of a button can have a comma too.
            None => {
                let last = choices.last_mut()?;
                last.label = format!("{}, {part}", last.label);
            }
        }
    }
    // With the same key twice, Neovim takes the first one. Enter still is the usual one, and nothing gives another.
    let mut own: Vec<Choice> = Vec::new();
    let mut usual = 0;
    for (at, mut one) in choices.into_iter().enumerate() {
        let is_taken = own.iter().any(|before| before.key == one.key);
        if at == first {
            usual = own.len();
            if is_taken {
                one.key = "enter".to_owned();
            }
        } else if is_taken {
            continue;
        }
        own.push(one);
    }
    Some((own, usual))
}

impl Question {
    /// The keys that Neovim gets for one of the choices, or for none of them.
    pub fn keys(&self, chosen: Option<usize>) -> Option<String> {
        let Answer::Choice { choices, none, .. } = &self.answer else {
            return None;
        };
        match chosen {
            Some(chosen) => choices.get(chosen).map(|one| one.key.clone()),
            None => Some((*none).to_owned()),
        }
    }

    /// Whether a key can answer it. After another one Neovim asks again, but without what it asks.
    pub fn takes(&self, key: &str) -> bool {
        let Answer::Choice {
            choices,
            is_replace,
            none,
            ..
        } = &self.answer
        else {
            return true;
        };
        let key = key.to_lowercase();
        match &*key {
            "escape" | "esc" | "ctrl+[" | "ctrl+c" => true,
            // The usual one of `confirm()`.
            "enter" if *none == "escape" && !is_replace => true,
            "ctrl+e" | "ctrl+y" if *is_replace => true,
            // Any key goes on.
            _ if *none == "space" => true,
            _ => self.is_numbered() || choices.iter().any(|one| one.key == key),
        }
    }

    /// Whether Enter must follow the keys, because they are a number.
    pub fn is_numbered(&self) -> bool {
        let Answer::Choice { choices, .. } = &self.answer else {
            return false;
        };
        choices
            .iter()
            .all(|one| one.key.bytes().all(|b| b.is_ascii_digit()))
    }

    pub(crate) fn event(question: Option<&Question>) -> Value {
        let Some(Question {
            number,
            says,
            answer,
        }) = question
        else {
            return event(QUESTION, vec![]);
        };
        let mut args = vec![(*number).into(), says.as_str().into()];
        match answer {
            Answer::Choice {
                choices,
                first,
                is_replace,
                ..
            } => {
                let choices = choices.iter();
                let choices = choices.map(|one| {
                    Value::Array(vec![one.label.as_str().into(), one.key.as_str().into()])
                });
                args.extend([
                    if *is_replace { "replace" } else { "choice" }.into(),
                    Value::Array(choices.collect()),
                    (*first as u64).into(),
                ]);
            }
            Answer::Text {
                text,
                at,
                is_secret,
            } => args.extend([
                if *is_secret { "secret" } else { "text" }.into(),
                text.as_str().into(),
                (*at as u64).into(),
            ]),
        }
        event(QUESTION, args)
    }

    fn read(args: &[Value]) -> Option<Question> {
        let [number, says, kind, what, at, ..] = args else {
            return None;
        };
        let at = usize::try_from(at.as_u64()?).ok()?;
        let kind = kind.as_str()?;
        let answer = match kind {
            "choice" | "replace" => {
                let choices = what.as_array()?.iter().filter_map(|one| {
                    let [label, key, ..] = one.as_array()?.as_slice() else {
                        return None;
                    };
                    Some(Choice {
                        label: label.as_str()?.to_owned(),
                        key: key.as_str()?.to_owned(),
                    })
                });
                Answer::Choice {
                    choices: choices.collect(),
                    first: at,
                    is_replace: kind == "replace",
                    none: "escape",
                }
            }
            _ => {
                let text = what.as_str()?.to_owned();
                Answer::Text {
                    at: text.floor_char_boundary(at),
                    text,
                    is_secret: kind == "secret",
                }
            }
        };
        Some(Question {
            number: number.as_u64()?,
            says: says.as_str()?.to_owned(),
            answer,
        })
    }
}

impl Notes {
    pub(crate) fn event(&self) -> Value {
        let notes = self.0.iter().map(|note| {
            Value::Array(vec![
                note.number.into(),
                note.level.name().into(),
                note.says.title.as_str().into(),
                note.times.into(),
                match note.offer {
                    None => Value::Nil,
                    Some(Offer::Show(buffer)) => buffer.into(),
                    Some(Offer::Colours(buffer)) => format!("{COLOURS}{buffer}").into(),
                    Some(Offer::Restart) => RESTART.into(),
                },
                note.says.text.as_str().into(),
                note.says.details.as_str().into(),
            ])
        });
        event(NOTES, notes.collect())
    }

    fn read(args: &[Value]) -> Notes {
        let notes = args.iter().filter_map(|note| {
            let [number, level, title, times, more @ ..] = note.as_array()?.as_slice() else {
                return None;
            };
            let part = |at: usize| Some(more.get(at)?.as_str()?.to_owned());
            let title = title.as_str()?;
            let says = match (part(1), part(2)) {
                (Some(text), Some(details)) => Says {
                    title: title.to_owned(),
                    text,
                    details,
                },
                // An older server has one text.
                _ => Says::of(title),
            };
            Some(Note {
                number: number.as_u64()?,
                level: Level::of(level.as_str()?),
                says,
                times: times.as_u64()?,
                offer: more.first().and_then(|offer| match offer.as_u64() {
                    Some(buffer) => Some(Offer::Show(buffer)),
                    None => match offer.as_str()? {
                        RESTART => Some(Offer::Restart),
                        id => Offer::of(id),
                    },
                }),
            })
        });
        Notes(notes.collect())
    }
}

impl Foot {
    pub(crate) fn event(&self) -> Value {
        let found = self.found.as_ref();
        let found = found.map_or(Value::Nil, |(this, all)| {
            Value::Array(vec![this.as_str().into(), all.as_str().into()])
        });
        event(FOOT, vec![self.keys.as_str().into(), found])
    }

    fn read(args: &[Value]) -> Foot {
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let found = args.get(1).and_then(Value::as_array);
        Foot {
            keys: args.first().and_then(text).unwrap_or_default(),
            found: found.and_then(|found| Some((text(found.first()?)?, text(found.get(1)?)?))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Choices = Vec<(String, String)>;

    fn labels(asked: &str, prompt: &str) -> Option<(String, Choices, usize)> {
        let (says, answer) = read_question(asked, prompt)?;
        let Answer::Choice { choices, first, .. } = answer else {
            panic!("no choices");
        };
        let choices = choices.into_iter().map(|one| (one.key, one.label));
        Some((says, choices.collect(), first))
    }

    #[test]
    fn a_question_of_neovim_has_its_choices() {
        let own = |all: &[(&str, &str)]| -> Vec<(String, String)> {
            let all = all.iter();
            all.map(|(key, label)| ((*key).to_owned(), (*label).to_owned()))
                .collect()
        };
        assert_eq!(
            labels("Save, or not?", "(Y)es, please, (N)o, C[a]ncel (all): "),
            Some((
                "Save, or not?".to_owned(),
                own(&[("y", "Yes, please"), ("n", "No"), ("a", "Cancel (all)")]),
                2
            ))
        );
        let list = "Change \"foo\" to:\n 1 \"few\"\n12: \"for\" < \"x\"";
        assert_eq!(
            labels(list, "Type number and <Enter>: "),
            Some((
                "Change \"foo\" to".to_owned(),
                own(&[("1", "\"few\""), ("12", "\"for\" < \"x\"")]),
                0
            ))
        );
        // `input()` says nothing before, whatever its prompt looks like.
        assert_eq!(labels("", "[Y]es, (N)o: "), None);
        assert_eq!(labels("Some text", "Name: "), None);
    }

    #[test]
    fn an_error_says_what_is_wrong_and_not_where_in_neovim() {
        assert_eq!(
            plain("E492: Not an editor command: foo"),
            "Not an editor command: foo"
        );
        assert_eq!(plain("E5108: Lua: [string \":lua\"]:1: boom"), "boom");
        assert_eq!(plain("Error: no such host"), "Error: no such host");
        let fault = |raw: &str| {
            let says = super::fault(raw);
            // All that is not in the title is in the details.
            assert_eq!(says.details, if raw.contains('\n') { raw } else { "" });
            format!("{} | {}", says.title, says.text)
        };
        let lua = "Error in /a/init.lua:\nE5113: Lua chunk: /a/init.lua:2: boom\nstack traceback:\n\t/a/init.lua:2";
        assert_eq!(fault(lua), "boom | init.lua, line 2");
        let inside = "Error in /a/init.lua:\nE5113: Lua chunk: [string \"vim/keymap\"]:67: modes: expected string\nstack traceback:\n\t[C]: in function 'error'\n\t[string \"vim/keymap\"]:67: in function 'set'\n\t/a/init.lua:3: in main chunk";
        assert_eq!(fault(inside), "modes: expected string | init.lua, line 3");
        let called = "Error executing Lua callback: ...a/shop.lua:42: boom\nstack traceback:\n\t...a/shop.lua:42";
        assert_eq!(fault(called), "boom | shop.lua, line 42");
        let vim = "Error in /a/init.vim:\nline    1:\nE121: Undefined variable: nosuch";
        assert_eq!(fault(vim), "Undefined variable: nosuch | init.vim, line 1");
        assert_eq!(
            fault("E37: No write: a/b.c:1: x"),
            "No write: a/b.c:1: x | "
        );
    }

    #[test]
    fn a_note_of_others_has_a_short_title_and_loses_no_word() {
        let parts = |says: Says| (says.title, says.text, says.details);
        let own = |title: &str, text: &str, details: &str| {
            (title.to_owned(), text.to_owned(), details.to_owned())
        };
        assert_eq!(
            parts(Says::of("3 files saved\n")),
            own("3 files saved", "", "")
        );
        assert_eq!(
            parts(Says::of("It failed\r\n\n  at a\n  at b\n")),
            own("It failed", "", "  at a\n  at b")
        );
        let long = "\u{e4}bcd ".repeat(40);
        let says = Says::of(&long);
        assert_eq!(
            says.title,
            format!("{}\u{2026}", "\u{e4}bcd ".repeat(20).trim())
        );
        assert_eq!(says.details, long.trim());
        // With a title of its own, a short text is there at once.
        assert_eq!(
            parts(Says::titled("lazy", "Done.", "")),
            own("lazy", "Done.", "")
        );
        assert_eq!(
            parts(Says::titled("lazy", "a\nb\nc", "")),
            own("lazy", "", "a\nb\nc")
        );
        assert_eq!(parts(Says::titled("", "a", "")).0, "");
    }

    #[test]
    fn a_note_stays_for_the_client_that_has_it_and_an_old_one_is_not_for_a_new_client() {
        let mut talk = Talk::default();
        let says = |talk: &mut Talk| {
            talk.note(Level::Error, Says::of("No such file"), Value::Nil);
            talk.adopt(1, &[1, 2]);
        };
        says(&mut talk);
        let first = talk.first_new();
        says(&mut talk);
        assert_eq!(talk.notes_of(1, true, first).0[0].times, 2);
        let old = Instant::now().checked_sub(OLD).unwrap();
        talk.notes[0].since = old;
        assert_eq!(talk.notes_of(1, true, first).0.len(), 1);
        assert_eq!(talk.notes_of(1, true, talk.first_new()).0, []);
        // The same again after a while is news, also for who came between.
        let late = talk.first_new();
        says(&mut talk);
        let notes = talk.notes_of(1, true, late).0;
        assert_eq!((notes.len(), notes[0].times), (1, 1));
        // What a language server does takes no place of theirs, and is for the pane with the keys.
        talk.progress = Some("Indexing".to_owned());
        assert_eq!(talk.notes_of(1, true, first).0.len(), 3);
        assert_eq!(talk.notes_of(2, false, first).0, []);
    }
}
