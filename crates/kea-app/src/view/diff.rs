//! `<Diff>`: a patch in the view of a plugin. Rune has the parser, the rows, and the folds. Here is what the view says
//! about it, the look, and the keys. The patch is the answer of a command of the plugin, so a large one goes neither
//! through what the plugin keeps nor through the code of the view.

use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use kea_client::theme::Behind;
use kea_term::Key as Pressed;
use rune::{Color, Cursor, El, Key, KeyEvent, Mods, TextStyle, Tx, col, el, row, text};
use rune_kit_core::diff::{
    Annotation, DiffAction, DiffLabel, DiffLine, DiffLook, DiffMode, DiffRowKind, DiffRowMeta,
    DiffState, DiffView, FileDiff, FileStatus, FoldRow, Line, LineKind, LineRange, LineRef,
    PreparedDiff, Side, parse_folded,
};
use rune_kit_core::syntax::{Syntax, SyntaxTheme};
use rune_kit_core::{Kit, PaletteSeed};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::draw::{Drawing, key_of_typed};
use super::parts::{self, Does, Part, Spot, spots};
use super::process::Job;
use super::{Layer, Mark, View, Where, all_spots};
use crate::draw::rgb;
use crate::editor::card::item;
use crate::editor::look::Look;
use crate::editor::markdown::Sign;
use crate::ground;
use crate::layout::{EDGE, INNER, SMALL_BUTTON, STEP, round};
use crate::link::{Answer, Ended, Wake, clean};
use crate::machine::On;
use crate::order;
use crate::plugin_page::Switch;
use crate::shortcuts::{InDiff, InList};
use crate::theme::Theme;
use crate::window::{Hears, Window};

/// Narrower than this, two sides have too little room for code. As OpenCode has it.
const WIDE: f32 = 680.0;
/// Unchanged lines around each change, when the patch has more.
const AROUND: u32 = 3;
/// The size of a text that the sizes of Rune's own parts are made for.
const RUNES: f32 = 13.0;
/// From the numbers to the code, as Rune has it.
const CODE: f32 = 12.0;
/// The sign of a line stands in the middle of that, and of the room after the number.
const SIGN_BEFORE: f32 = 2.0;
/// The room of the box before a word.
const TICK: f32 = 24.0;
/// Half a page of lines.
const HALF: usize = 10;

pub const HAS: &str = "from, args, unified, split, at, viewed, onFile, onViewed, onLines, key";
pub const UNDER_HAS: &str = "file, side, line, key";

/// What a view says.
#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    pub asks: Asks,
    pub sides: Sides,
    pub at: Option<Place>,
    /// The files that somebody has read. They are folded.
    pub viewed: BTreeSet<String>,
    /// The numbers of the functions in the view.
    pub on_file: Option<u64>,
    pub on_viewed: Option<u64>,
    pub on_lines: Option<u64>,
    /// Each is a [`Part::Under`].
    pub under: Vec<Part>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sides {
    /// Two where they have room.
    ByWidth,
    One,
    Two,
}

/// The command of the plugin whose answer is the patch.
#[derive(Debug, Clone, PartialEq)]
pub struct Asks {
    pub command: String,
    pub args: Map<String, Value>,
}

/// Where to go. It goes there when this is another one than before.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    file: String,
    #[serde(default)]
    side: Of,
    line: Option<u32>,
    /// Only to go to the same place again.
    n: Option<Value>,
}

/// Rows of the view below a line.
#[derive(Debug, Clone, PartialEq)]
pub struct Under {
    pub id: Option<String>,
    pub file: String,
    pub side: Of,
    pub line: u32,
    pub children: Vec<Part>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Of {
    Old,
    #[default]
    New,
}

impl Of {
    fn side(self) -> Side {
        match self {
            Of::Old => Side::Old,
            Of::New => Side::New,
        }
    }
}

impl From<Side> for Of {
    fn from(side: Side) -> Of {
        match side {
            Side::Old => Of::Old,
            Side::New => Of::New,
        }
    }
}

/// The function in the view for one of the events.
fn function(props: &mut Map<String, Value>, name: &str) -> Result<Option<u64>, String> {
    let function = props.remove(name).map(|value| parts::handler(&value));
    match function {
        None => Ok(None),
        Some(Some(at)) => Ok(Some(at)),
        Some(None) => Err(format!("'{name}' of <Diff> is a function")),
    }
}

/// Reads a `<Diff>`. What is left in `props` is wrong.
pub fn read(props: &mut Map<String, Value>, under: Vec<Part>) -> Result<Part, String> {
    let command = match props.remove("from") {
        Some(Value::String(command)) if !command.is_empty() => command,
        _ => {
            return Err(
                "<Diff> needs 'from', the name of a command of this plugin that answers with a patch, such as that of 'git diff'"
                    .to_owned(),
            );
        }
    };
    let args = match props.remove("args") {
        None => Map::new(),
        Some(Value::Object(args)) => args,
        Some(_) => {
            return Err(
                "'args' of <Diff> has the arguments of its command: { number: 12 }".to_owned(),
            );
        }
    };
    let mut flag = |name: &str| match props.remove(name) {
        None => Ok(false),
        Some(Value::Bool(is)) => Ok(is),
        Some(_) => Err(format!("'{name}' of <Diff> is true or false")),
    };
    let sides = match (flag("unified")?, flag("split")?) {
        (false, false) => Sides::ByWidth,
        (true, false) => Sides::One,
        (false, true) => Sides::Two,
        (true, true) => return Err("<Diff> is 'unified' or 'split', not both".to_owned()),
    };
    let at = props.remove("at").map(serde_json::from_value).transpose();
    let at = at.map_err(|_| {
        "'at' of <Diff> is { file: \"src/a.ts\", side: \"new\", line: 12 }. Only 'file' must be there, 'side' is \"old\" or \"new\", and with another 'n' it goes there again"
            .to_owned()
    })?;
    let viewed = props
        .remove("viewed")
        .map(serde_json::from_value)
        .transpose();
    let viewed = viewed.map_err(|_| "'viewed' of <Diff> is a list of files".to_owned())?;
    if under.iter().any(|part| !matches!(part, Part::Under(_))) {
        return Err(
            "<Diff> takes only <Under file side line>, for what stands below a line".to_owned(),
        );
    }
    Ok(Part::Diff(Box::new(Diff {
        asks: Asks { command, args },
        sides,
        at,
        viewed: viewed.unwrap_or_default(),
        on_file: function(props, "onFile")?,
        on_viewed: function(props, "onViewed")?,
        on_lines: function(props, "onLines")?,
        under,
    })))
}

/// Reads an `<Under>`.
pub fn read_under(
    props: &mut Map<String, Value>,
    id: Option<String>,
    children: Vec<Part>,
) -> Result<Part, String> {
    let line = props.remove("line").and_then(|line| line.as_u64());
    let line = line.and_then(|line| u32::try_from(line).ok());
    let side = match props.remove("side") {
        None => Some(Of::New),
        Some(side) => serde_json::from_value(side).ok(),
    };
    match (props.remove("file"), side, line) {
        (Some(Value::String(file)), Some(side), Some(line)) => Ok(Part::Under(Under {
            id,
            file,
            side,
            line,
            children,
        })),
        _ => Err(
            "<Under> needs 'file' and 'line', a number, and can have 'side', which is \"old\" or \"new\""
                .to_owned(),
        ),
    }
}

impl Diff {
    pub fn unders(&self) -> impl Iterator<Item = &Under> {
        self.under.iter().filter_map(|part| match part {
            Part::Under(under) => Some(under),
            _ => None,
        })
    }

    /// For who reads the words of the view. The patch itself is the answer of the command.
    pub fn says(&self) -> String {
        let Asks { command, args } = &self.asks;
        let args = match args.is_empty() {
            true => String::new(),
            false => format!(" {}", Value::from(args.clone())),
        };
        format!("[diff: the answer of {command}{args}]")
    }
}

/// The diff of a view, as long as the view has one.
pub struct Shown {
    asks: Asks,
    /// The load of the plugin that answered.
    load: u64,
    patch: Patch,
    state: DiffState,
    keys: Keys,
    /// What the view said last, so that what the person did since then stays.
    at: Option<Place>,
    viewed: BTreeSet<String>,
    /// The file that the view heard of last.
    file: Option<String>,
    /// Somebody pressed a line, so a field that comes below it gets the keys. These were there before, such as that for
    /// a reply, and the view has not drawn the new one yet.
    opens: Option<Vec<String>>,
    /// The field that came last after such a press. One can press again to go on in it.
    wrote: Option<String>,
    /// So that Rune draws again. Each change of `state` goes through [`Shown::change`].
    changes: u64,
}

/// `Wanted` becomes `Asked`, that `Read`, and that `There`. Each can become `Not`, and `Wanted` when the connection ends.
enum Patch {
    Wanted,
    Asked(Answer),
    /// On a thread, because a large one takes some time.
    Read(Receiver<PreparedDiff>),
    There,
    /// And why.
    Not(String),
}

/// What the keys of the pane move in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keys {
    Lines,
    /// What stands below the line with the cursor.
    Under,
    /// What stands around the diff.
    Around,
}

/// What the person did, for the functions of the view.
pub enum Did {
    Nothing,
    Lines(LineRange),
    /// It is read now, or not any more.
    Viewed(usize),
}

impl Shown {
    pub fn new(diff: &Diff, load: u64) -> Shown {
        Shown {
            asks: diff.asks.clone(),
            load,
            patch: Patch::Wanted,
            state: DiffState::default(),
            keys: Keys::Lines,
            at: None,
            viewed: BTreeSet::new(),
            file: None,
            opens: None,
            wrote: None,
            changes: 0,
        }
    }

    pub fn is_of(&self, diff: &Diff, load: u64) -> bool {
        (&self.asks, self.load) == (&diff.asks, load)
    }

    pub fn state(&self) -> &DiffState {
        &self.state
    }

    pub fn change(&mut self) -> &mut DiffState {
        self.changes += 1;
        &mut self.state
    }

    pub fn changes(&self) -> u64 {
        self.changes
    }

    pub fn keys(&self) -> Keys {
        self.keys
    }

    pub fn set_keys(&mut self, keys: Keys) {
        self.keys = keys;
        self.changes += 1;
    }

    #[cfg(test)]
    pub fn reads(&self) -> bool {
        matches!(self.patch, Patch::Read(_))
    }

    /// Why there is no patch.
    pub fn wrong(&self) -> Option<&str> {
        match &self.patch {
            Patch::Not(why) => Some(why),
            _ => None,
        }
    }

    /// What to ask the server, when it is time for that. `view`: what names the view.
    pub fn wants(&self, view: Map<String, Value>) -> Option<Map<String, Value>> {
        matches!(self.patch, Patch::Wanted).then(|| {
            let mut asks = view;
            asks.insert("command".to_owned(), json!(self.asks.command));
            asks.insert(
                "args".to_owned(),
                json!(Value::from(self.asks.args.clone()).to_string()),
            );
            asks
        })
    }

    pub fn asked(&mut self, answer: Answer) {
        self.patch = Patch::Asked(answer);
    }

    /// Takes what came. Whether there is something to draw.
    pub fn take(&mut self, wake: &Wake) -> bool {
        let next = match &mut self.patch {
            Patch::Asked(answer) => match answer.take() {
                None => return false,
                Some(Ended::Lost) => Patch::Wanted,
                Some(Ended::Refused(why)) => Patch::Not(clean(&why.why)),
                Some(Ended::Did(mut result)) => match result.remove("text") {
                    Some(Value::String(patch)) => reads(patch, self.state.mode(), wake),
                    _ => Patch::Not("This needs a newer Kea.".to_owned()),
                },
            },
            Patch::Read(prepared) => match prepared.try_recv() {
                Ok(prepared) => {
                    self.has(prepared);
                    return true;
                }
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    Patch::Not("Kea cannot read this patch.".to_owned())
                }
            },
            Patch::Wanted | Patch::There | Patch::Not(_) => return false,
        };
        self.patch = next;
        self.changes += 1;
        true
    }

    /// For a picture: the patch is there already, or why it is not.
    pub fn of(diff: &Diff, width: f32, patch: Result<String, String>) -> Shown {
        let mut shown = Shown::new(diff, 0);
        shown.has_room(width, diff);
        match patch {
            Ok(patch) => shown.has(prepare(&patch, shown.state.mode())),
            Err(why) => shown.patch = Patch::Not(clean(&why)),
        }
        shown.keeps(diff);
        shown
    }

    /// The patch is there.
    fn has(&mut self, prepared: PreparedDiff) {
        self.patch = match prepared.files().is_empty() {
            true => Patch::Not("Nothing is changed.".to_owned()),
            false => Patch::There,
        };
        let mode = self.state.mode();
        self.state = DiffState::from_prepared(prepared);
        self.state.set_mode(mode);
        self.state.set_wrap(true);
        self.changes += 1;
    }

    /// Does what the view says now.
    pub fn follows(&mut self, diff: &Diff, tx: &mut Tx) {
        self.keeps(diff);
        if !matches!(self.patch, Patch::There) || diff.at == self.at {
            return;
        }
        self.at.clone_from(&diff.at);
        let to = diff.at.as_ref();
        let Some((file, to)) = to.and_then(|to| Some((self.file_of(&to.file)?, to))) else {
            return;
        };
        // One goes there to read it.
        self.keys = Keys::Lines;
        match to.line {
            Some(line) => {
                let at = LineRef::new(to.side.side(), line);
                self.change().scroll_to_line(file, at, tx);
                self.change().set_cursor(Some(DiffLine { file, at }));
            }
            None => {
                self.change().set_cursor(None);
                self.change().scroll_to_file(file, tx);
            }
        }
    }

    /// What stands below its lines, and the files that somebody has read, which are folded.
    fn keeps(&mut self, diff: &Diff) {
        if !matches!(self.patch, Patch::There) {
            return;
        }
        let below = diff.unders().enumerate().filter_map(|(nth, under)| {
            let at = LineRef::new(under.side.side(), under.line);
            Some(Annotation::new(
                self.file_of(&under.file)?,
                at,
                id_of(under, nth),
            ))
        });
        let below: Vec<_> = below.collect();
        if below != self.state.annotations() {
            self.change().set_annotations(below);
        }
        if diff.viewed != self.viewed {
            let other = diff.viewed.symmetric_difference(&self.viewed);
            let other =
                other.filter_map(|name| Some((self.file_of(name)?, diff.viewed.contains(name))));
            for (file, is_folded) in other.collect::<Vec<_>>() {
                self.change().set_collapsed(file, is_folded);
            }
            self.viewed.clone_from(&diff.viewed);
        }
    }

    /// By its name now, or by the one before.
    fn file_of(&self, name: &str) -> Option<usize> {
        let files = self.state.files();
        (self.state.file_index(name)).or_else(|| {
            files
                .iter()
                .position(|file| file.old_path.as_deref() == Some(name))
        })
    }

    /// Two sides only where they have room.
    pub fn has_room(&mut self, width: f32, diff: &Diff) {
        let mode = match diff.sides {
            Sides::ByWidth if width >= WIDE => DiffMode::Split,
            Sides::ByWidth | Sides::One => DiffMode::Unified,
            Sides::Two => DiffMode::Split,
        };
        if self.state.mode() != mode {
            self.change().set_mode(mode);
        }
    }

    /// The file in view, when the view does not know it yet.
    pub fn new_file(&mut self) -> Option<String> {
        if !matches!(self.patch, Patch::There) {
            return None;
        }
        let file = self.state.files().get(self.state.visible_file())?;
        let name = file.path();
        if self.file.as_deref() == Some(name) {
            return None;
        }
        self.file = Some(name.to_owned());
        self.file.clone()
    }

    /// Folds this file, or opens it. As Rune does it for the mouse.
    fn fold(&mut self, file: usize, tx: &mut Tx) {
        let is_folded = !self.state.collapsed(file);
        // Else what is below it would jump over what one sees.
        let is_above = self.state.sticky_file() == Some(file);
        self.change().set_collapsed(file, is_folded);
        if is_above {
            self.change().scroll_to_file(file, tx);
        }
    }

    fn is_viewed(&self, diff: &Diff, file: usize) -> bool {
        let file = self.state.files().get(file);
        file.is_some_and(|file| diff.viewed.contains(file.path()))
    }

    /// What the function for it gets.
    fn says_viewed(&self, diff: &Diff, file: usize) -> Value {
        let name = self.state.files().get(file).map(FileDiff::path);
        json!({ "file": name, "viewed": !self.is_viewed(diff, file) })
    }

    /// The same for lines, from the upper to the lower one.
    pub fn says_lines(&mut self, lines: LineRange, diff: &Diff, spots: &[Spot]) -> Value {
        let row = |at: LineRef| self.state.row_of_line(lines.file, at.side, at.line);
        let (from, to) = match row(lines.start) > row(lines.end) {
            true => (lines.end, lines.start),
            false => (lines.start, lines.end),
        };
        let name = self.state.files().get(lines.file).map(FileDiff::path);
        let mut says = json!({
            "file": name, "side": Of::from(to.side), "from": from.line, "to": to.line,
        });
        // In one column, a selection can go from a line that is gone to one that is new.
        if from.side != to.side {
            says["fromSide"] = json!(Of::from(from.side));
        }
        let to = DiffLine {
            file: lines.file,
            at: to,
        };
        self.change().set_cursor(Some(to));
        let there = self.below(diff, spots).into_iter();
        let there = there.filter_map(|nth| field_of(&spots[nth]));
        self.opens = Some(there.map(str::to_owned).collect());
        says
    }

    /// The spots below the line with the cursor.
    fn below(&self, diff: &Diff, spots: &[Spot]) -> Vec<usize> {
        let row = |line: DiffLine| {
            self.state
                .row_of_line(line.file, line.at.side, line.at.line)
        };
        let Some(own) = self.state.cursor().and_then(row) else {
            return Vec::new();
        };
        let is_there = |under: &Under| {
            let at = LineRef::new(under.side.side(), under.line);
            let file = self.file_of(&under.file);
            file.and_then(|file| row(DiffLine { file, at })) == Some(own)
        };
        let there: Vec<_> = diff.unders().map(is_there).collect();
        let is_there = |spot: &Spot| spot.under.is_some_and(|nth| there[nth]);
        (0..spots.len())
            .filter(|nth| is_there(&spots[*nth]))
            .collect()
    }

    /// The field that somebody can write in now, because it came below the lines that they pressed.
    fn field(&mut self, diff: &Diff, spots: &[Spot]) -> Option<usize> {
        let before = self.opens.as_ref()?;
        let is_it = |name: &str| {
            !before.iter().any(|own| own == name) || self.wrote.as_deref() == Some(name)
        };
        let below = self.below(diff, spots).into_iter();
        let mut fields = below.filter_map(|nth| Some((nth, field_of(&spots[nth])?)));
        let (field, name) = fields.find(|(_, name)| is_it(name))?;
        self.wrote = Some(name.to_owned());
        self.opens = None;
        Some(field)
    }

    /// The keys go to where this spot is.
    fn goes_to(&mut self, diff: &Diff, spot: &Spot) {
        let under = spot.under.and_then(|nth| diff.unders().nth(nth));
        let Some(under) = under else {
            return self.set_keys(Keys::Around);
        };
        if let Some(file) = self.file_of(&under.file) {
            let at = LineRef::new(under.side.side(), under.line);
            self.change().set_cursor(Some(DiffLine { file, at }));
        }
        self.set_keys(Keys::Under);
    }

    /// That of the cursor, or the one in view.
    fn file_at(&self) -> usize {
        let line = self.state.cursor();
        line.map_or(self.state.visible_file(), |line| line.file)
    }

    fn first_line(&self) -> Option<DiffLine> {
        let mut rows = (0..self.state.row_count()).filter_map(|row| self.state.row_meta(row));
        rows.find_map(|row| {
            let new = row.new_line.map(|line| LineRef::new(Side::New, line));
            let old = || row.old_line.map(|line| LineRef::new(Side::Old, line));
            let at = new.or_else(old)?;
            Some(DiffLine { file: row.file, at })
        })
    }

    /// A key for the lines.
    fn hears(&mut self, key: Heard, tx: &mut Tx) -> Did {
        let plain = |key| (key, 1, false);
        let letter = |letter: &str| plain(Key::Text(letter.to_owned()));
        let (key, times, shift) = match key {
            Heard::List(does) => match does {
                InList::Next => plain(Key::Down),
                InList::Previous => plain(Key::Up),
                InList::HalfDown => (Key::Down, HALF, false),
                InList::HalfUp => (Key::Up, HALF, false),
                InList::PageDown => plain(Key::PageDown),
                InList::PageUp => plain(Key::PageUp),
                InList::First => plain(Key::Home),
                InList::Last => plain(Key::End),
                InList::Take | InList::TakeBeside => plain(Key::Enter),
                InList::Close => plain(Key::Escape),
                InList::Into => return Did::Nothing,
            },
            // Those of Rune.
            Heard::Diff(does) => match does {
                InDiff::NextChange => letter("j"),
                InDiff::PreviousChange => letter("k"),
                InDiff::NextFile => letter("]"),
                InDiff::PreviousFile => letter("["),
                InDiff::MoreDown => (Key::Down, 1, true),
                InDiff::MoreUp => (Key::Up, 1, true),
                InDiff::Fold => {
                    self.fold(self.file_at(), tx);
                    return Did::Nothing;
                }
                InDiff::Viewed => return Did::Viewed(self.file_at()),
            },
            Heard::Left => plain(Key::Left),
            Heard::Right => plain(Key::Right),
        };
        // Else the lines that one chose stay chosen while the cursor goes away.
        if !shift && !matches!(key, Key::Enter | Key::Escape) && self.state.selection().is_some() {
            self.change().set_selection(None);
        }
        let mods = Mods {
            shift,
            ..Mods::NONE
        };
        // At a jump, Rune moves the cursor only when there is one.
        let is_jump = matches!(key, Key::Text(_)) && self.state.cursor().is_none();
        if is_jump {
            let first = self.first_line();
            self.change().set_cursor(first);
        }
        let event = KeyEvent { key, mods };
        let mut did = Did::Nothing;
        for _ in 0..times {
            match self.change().handle_key(&event, tx) {
                DiffAction::Comment(lines) => did = Did::Lines(lines),
                DiffAction::Ignored if is_jump => self.change().set_cursor(None),
                _ => {}
            }
        }
        did
    }
}

/// The name of the field that this spot is.
fn field_of<'a>(spot: &Spot<'a>) -> Option<&'a str> {
    match spot.does {
        Does::Types { name, .. } => Some(name),
        Does::Press(_) | Does::Opens(_) | Does::Nothing => None,
    }
}

/// A key that a diff knows.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Heard {
    List(InList),
    Diff(InDiff),
    /// To the other side.
    Left,
    Right,
}

/// Reads the patch beside the window.
fn reads(patch: String, mode: DiffMode, wake: &Wake) -> Patch {
    let (give, prepared) = mpsc::channel();
    let wake = wake.clone();
    let reads = move || {
        // When it fails, nobody waits any more.
        let _ = give.send(prepare(&patch, mode));
        drop(give);
        wake();
    };
    match thread::Builder::new().spawn(reads) {
        Ok(_) => Patch::Read(prepared),
        Err(e) => Patch::Not(format!("Kea cannot read the patch now: {e}")),
    }
}

/// Who reads a patch has to see also what turns or hides other text. What joins emoji and letters stays.
fn seen(patch: &str) -> String {
    let hides = |c: char| {
        let is_known = matches!(c, '\n' | '\r' | '\t');
        let turns = matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}');
        let is_empty = matches!(c, '\u{ad}' | '\u{180e}' | '\u{200b}' | '\u{2060}'..='\u{2065}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
        (c.is_control() && !is_known) || turns || is_empty
    };
    patch.replace(hides, "\u{fffd}")
}

fn prepare(patch: &str, mode: DiffMode) -> PreparedDiff {
    let mut files = parse_folded(&seen(patch), AROUND);
    // Kea marks whole lines.
    let hunks = files.iter_mut().flat_map(|file| &mut file.hunks);
    for line in hunks.flat_map(|hunk| &mut hunk.lines) {
        line.changes = Vec::new();
    }
    PreparedDiff::with_options(files, mode, true, None)
}

/// For Rune. One keeps what is in it while others come and go.
fn id_of(under: &Under, nth: usize) -> String {
    under.id.clone().unwrap_or_else(|| nth.to_string())
}

/// Who has the views: the window, or what makes a picture of one.
pub trait Holds: 'static {
    fn view(&self, pane: On<Where>) -> Option<&View>;
    /// The account of a page. `None`: it has none, and a pane never has one.
    fn switch(&self, pane: On<Where>) -> Option<Switch>;
    /// Without a diff in this pane, it is one with nothing in it.
    fn diff(&self, pane: On<Where>) -> &DiffState;
    fn change_diff(&mut self, pane: On<Where>) -> &mut DiffState;
    fn did_in_diff(&mut self, pane: On<Where>, did: Did, tx: &mut Tx);
    /// Another file is in view.
    fn sees_file(&mut self, pane: On<Where>);
    fn pressed_diff(&mut self, pane: On<Where>, tx: &mut Tx);
    fn sized_diff(&mut self, pane: On<Where>, width: f32);
}

impl View {
    /// The diff of what it shows, and that one's state.
    fn diff_with(&mut self) -> Option<(&Diff, &mut Shown)> {
        parts::diff(super::drawn(&self.shows)).zip(self.diff.as_mut())
    }

    /// Keeps the state of the diff in step with what the view says. Whether there is something to draw.
    pub fn follow_diff(&mut self, wake: &Wake, tx: &mut Tx) -> bool {
        let Some(diff) = parts::diff(super::drawn(&self.shows)) else {
            self.diff = None;
            return false;
        };
        let load = self.code.as_ref().map_or(0, |(load, _)| *load);
        if !self.diff.as_ref().is_some_and(|own| own.is_of(diff, load)) {
            self.diff = Some(Shown::new(diff, load));
        }
        let Some(shown) = &mut self.diff else {
            return false;
        };
        let before = shown.changes;
        shown.has_room(self.diff_width, diff);
        while shown.take(wake) {}
        shown.follows(diff, tx);
        let is_new = shown.changes != before;
        self.tell_file(wake);
        is_new
    }

    /// Tells the view which file is there, when it is another one.
    fn tell_file(&mut self, wake: &Wake) {
        let Some((diff, shown)) = self.diff_with() else {
            return;
        };
        let Some((at, file)) = diff.on_file.zip(shown.new_file()) else {
            return;
        };
        let arg = json!(file);
        self.queue(
            Job::Event {
                at,
                arg,
                may: false,
            },
            wake,
        );
    }

    pub fn sized_diff(&mut self, width: f32) {
        self.diff_width = width;
        if let Some((diff, shown)) = self.diff_with() {
            shown.has_room(width, diff);
        }
    }

    /// The field that gets the keys, because somebody pressed the lines above it.
    pub fn opened_field(&mut self) -> Option<usize> {
        if self.open.is_some() {
            return None;
        }
        let parts = super::drawn(&self.shows);
        self.diff
            .as_mut()?
            .field(parts::diff(parts)?, &spots(parts))
    }

    /// Whether Escape still has somewhere to go back to in its diff.
    pub fn is_in_diff(&self) -> bool {
        let is_in = |own: &Shown| own.keys != Keys::Lines || own.state.selection().is_some();
        self.diff.as_ref().is_some_and(is_in)
    }

    /// The keys go to where this spot is.
    pub fn goes_to_spot(&mut self, nth: usize) {
        // The keys are in a menu or a card.
        if self.open.is_some() {
            return;
        }
        let spots = all_spots(&self.shows, self.is_scrolled);
        if let Some(diff) = parts::diff(super::drawn(&self.shows))
            && let Some(shown) = &mut self.diff
            && let Some(spot) = spots.get(nth)
        {
            shown.goes_to(diff, spot);
        }
    }
}

/// What a key does in a view with a diff.
enum Goes {
    Lines(Heard),
    /// Only the keys go there.
    Back,
    Spot(usize),
    /// As in a view without a diff.
    Presses,
}

impl Window {
    /// A key in a view with a diff. False: there is none, or the key is for the rest of the view.
    pub fn diff_hears(&mut self, pane: On<Where>, did: &order::Did, tx: &mut Tx) -> bool {
        let order::Did::Key(key) = did else {
            return false;
        };
        let Some(key) = heard(key, &self.shortcuts.now) else {
            return false;
        };
        let is_held = tx.key_repeat();
        let Some(view) = self.views.iter_mut().find(|view| view.id == pane) else {
            return false;
        };
        let spots = all_spots(&view.shows, view.is_scrolled);
        let diff = parts::diff(super::drawn(&view.shows));
        let Some((diff, shown)) = diff.zip(view.diff.as_mut()) else {
            return false;
        };
        if !matches!(shown.patch, Patch::There) {
            return false;
        }
        shown.opens = None;
        let below = shown.below(diff, &spots);
        let around = || (0..spots.len()).filter(|nth| spots[*nth].under.is_none());
        let at = view.at.0;
        let own = below.iter().position(|nth| *nth == at);
        let goes = match (shown.keys, key) {
            (Keys::Lines, Heard::List(InList::Next)) => match below.first() {
                Some(first) => Goes::Spot(*first),
                None => Goes::Lines(key),
            },
            (Keys::Lines | Keys::Under, Heard::List(InList::Into)) => {
                let same = around().find(|nth| *nth == at);
                same.or_else(|| around().next())
                    .map_or(Goes::Back, Goes::Spot)
            }
            (Keys::Under, Heard::List(does)) if own.is_some() => {
                let own = own.unwrap_or_default();
                match does {
                    InList::Next => match below.get(own + 1) {
                        Some(next) => Goes::Spot(*next),
                        None => Goes::Lines(key),
                    },
                    InList::Previous => match own.checked_sub(1) {
                        Some(before) => Goes::Spot(below[before]),
                        None => Goes::Back,
                    },
                    InList::Take | InList::TakeBeside => Goes::Presses,
                    InList::Close => Goes::Back,
                    _ => Goes::Lines(key),
                }
            }
            (Keys::Around, Heard::List(does)) => match does {
                InList::Next => around()
                    .find(|nth| *nth > at)
                    .map_or(Goes::Spot(at), Goes::Spot),
                InList::Previous => {
                    let before = around().take_while(|nth| *nth < at).last();
                    before.map_or(Goes::Spot(at), Goes::Spot)
                }
                InList::Take | InList::TakeBeside => Goes::Presses,
                InList::Into | InList::Close => Goes::Back,
                _ => Goes::Lines(key),
            },
            _ => Goes::Lines(key),
        };
        let once = matches!(
            key,
            Heard::List(InList::Take | InList::TakeBeside)
                | Heard::Diff(InDiff::Fold | InDiff::Viewed)
        );
        if once && is_held {
            return true;
        }
        match goes {
            Goes::Presses => return false,
            Goes::Spot(nth) => {
                shown.goes_to(diff, &spots[nth]);
                view.choose(nth);
                view.mark = Mark::Shown;
                tx.scroll_into_view(view.key_at());
            }
            Goes::Back => {
                shown.set_keys(Keys::Lines);
                view.mark = Mark::Hidden;
            }
            Goes::Lines(key) => {
                shown.set_keys(Keys::Lines);
                let did = shown.hears(key, tx);
                view.mark = Mark::Hidden;
                self.did_in_diff(pane, did, tx);
            }
        }
        true
    }
}

fn heard(key: &Pressed, keys: &crate::shortcuts::Keys) -> Option<Heard> {
    match &key.to_string()[..] {
        "left" => return Some(Heard::Left),
        "right" => return Some(Heard::Right),
        _ => {}
    }
    let diff = keys.in_diff(key).map(Heard::Diff);
    diff.or_else(|| keys.in_card(key).map(Heard::List))
}

impl Holds for Window {
    fn view(&self, pane: On<Where>) -> Option<&View> {
        self.view_in(pane)
    }

    fn switch(&self, pane: On<Where>) -> Option<Switch> {
        match pane.id {
            Where::Pane(_) => None,
            Where::Page(page, _) => self.switch(page),
        }
    }

    fn diff(&self, pane: On<Where>) -> &DiffState {
        let shown = self.view_in(pane).and_then(|view| view.diff.as_ref());
        shown.map_or(&self.no_diff, Shown::state)
    }

    fn change_diff(&mut self, pane: On<Where>) -> &mut DiffState {
        let view = self.views.iter_mut().find(|view| view.id == pane);
        let shown = view.and_then(|view| view.diff.as_mut());
        shown.map_or(&mut self.no_diff, Shown::change)
    }

    fn did_in_diff(&mut self, pane: On<Where>, did: Did, tx: &mut Tx) {
        let Some(view) = self.view_mut(pane) else {
            return;
        };
        let spots = spots(super::drawn(&view.shows));
        let Some((diff, shown)) = parts::diff(super::drawn(&view.shows)).zip(view.diff.as_mut())
        else {
            return;
        };
        let event = match did {
            Did::Nothing => None,
            Did::Lines(lines) => {
                (diff.on_lines).map(|at| (at, shown.says_lines(lines, diff, &spots)))
            }
            Did::Viewed(file) => (diff.on_viewed).map(|at| (at, shown.says_viewed(diff, file))),
        };
        if let Some((at, arg)) = event {
            self.view_event(pane, at, arg, true, tx);
        }
    }

    fn sees_file(&mut self, pane: On<Where>) {
        let wake = self.changes.wake.clone();
        if let Some(view) = self.view_mut(pane) {
            view.tell_file(&wake);
        }
    }

    /// Before what the press does.
    fn pressed_diff(&mut self, pane: On<Where>, tx: &mut Tx) {
        // Rune says it also when something else lies over the pane, such as a card of the view.
        let is_below = self.view_in(pane).is_some_and(|view| view.open.is_some());
        if is_below || !matches!(self.hears, Hears::Leader(_) | Hears::Field(..)) {
            return tx.live_only();
        }
        // Who writes in a field goes on, also after a click in its text.
        if tx.hovered() == Some(&key_of_typed(pane)) {
            return tx.live_only();
        }
        // Else what somebody pressed there, such as the arrow of a file, takes the next Enter.
        if !tx.text_focused() {
            tx.blur();
        }
        self.click_place(pane, tx);
        if let Some(view) = self.view_mut(pane) {
            view.mark = Mark::Hidden;
            if let Some(shown) = &mut view.diff {
                shown.set_keys(Keys::Lines);
            }
        }
    }

    fn sized_diff(&mut self, pane: On<Where>, width: f32) {
        if let Some(view) = self.view_mut(pane) {
            view.sized_diff(width);
        }
    }
}

/// Draws it in the room that is left. `first`: the number of its first spot.
pub fn draw<S: Holds>(s: &S, diff: &Diff, drawing: &Drawing, first: usize) -> El {
    let (pane, theme) = (drawing.pane, drawing.theme);
    let place = col().grow(1.0).min_w(0.0).min_h(0.0);
    let place = place.key(format!("{}-diff-place", super::key(pane)));
    let place = place.on_layout(move |s: &mut S, [_, _, width, _]| s.sized_diff(pane, width));
    let place = place.on_any_press(move |s: &mut S, _, at, tx: &mut Tx| {
        let is_in = (0.0..=at.w).contains(&at.x) && (0.0..=at.h).contains(&at.y);
        match is_in {
            true => s.pressed_diff(pane, tx),
            false => tx.live_only(),
        }
    });
    let Some(shown) = s.view(pane).and_then(|view| view.diff.as_ref()) else {
        return place;
    };
    let says = match &shown.patch {
        Patch::There => None,
        Patch::Not(why) => Some(super::safe(why)),
        Patch::Wanted | Patch::Asked(_) | Patch::Read(_) => Some("Reading the changes…".to_owned()),
    };
    if let Some(says) = says {
        let says = text(says).font(theme.font).color(rgb(theme.quiet));
        return place.px(INNER).py(EDGE).child(says.wrap().w_full());
    }
    let counts = counts(diff, first);
    let at = drawing.at;
    let typing = drawing.typing.map(|(name, _)| name.to_owned());
    // As here also where only the rows are drawn again.
    let own = Rc::new(theme.clone());
    let on = own.clone();
    let below = move |s: &S, own: &Annotation| {
        under(s, pane, own, &counts, at, typing.as_deref(), &on).unwrap_or_else(col)
    };
    let kit = kit(theme);
    let has_button = diff.on_lines.is_some();
    let on = own.clone();
    let rows = DiffView::new(
        move |s: &S| s.diff(pane),
        move |s: &mut S| s.change_diff(pane),
    )
    .key(format!("{}-diff", super::key(pane)))
    .look(look(&kit, theme))
    .syntax_theme(code(&kit, theme))
    .code_font(theme.text)
    .fold_row(FoldRow::LineInfo)
    .labels(label)
    .scroll_bar(true)
    .annotation(below)
    .decorate_row(move |s: &S, row, line| signed(s, pane, row, line, has_button, &on))
    .on_visible_file(move |s: &mut S, _| s.sees_file(pane));
    let rows = match diff.on_lines {
        Some(_) => rows.on_comment(move |s: &mut S, lines, tx| {
            s.did_in_diff(pane, Did::Lines(lines), tx);
        }),
        None => rows,
    };
    let rows = match diff.on_viewed {
        Some(_) => {
            rows.header_actions(move |s: &S, file| viewed(s, pane, file, &own).unwrap_or_else(el))
        }
        None => rows,
    };
    place.child(rows.build(s, &kit))
}

/// The number of the first spot in each `<Under>`.
fn counts(diff: &Diff, first: usize) -> Vec<usize> {
    let mut next = first;
    let own = diff.unders().map(|under| {
        let first = next;
        next += spots(&under.children).len();
        first
    });
    own.collect()
}

fn under<S: Holds>(
    s: &S,
    pane: On<Where>,
    own: &Annotation,
    counts: &[usize],
    at: Option<usize>,
    typing: Option<&str>,
    theme: &Theme,
) -> Option<El> {
    let view = s.view(pane)?;
    let diff = parts::diff(view.parts())?;
    let mut unders = diff.unders().enumerate();
    let (nth, under) = unders.find(|(nth, under)| id_of(under, *nth) == own.id)?;
    let mut drawing = Drawing {
        count: *counts.get(nth)?,
        sides: EDGE,
        ..view.drawing(Layer::View, at, typing, theme)
    };
    let rows = DiffView::new(
        move |s: &S| s.diff(pane),
        move |s: &mut S| s.change_diff(pane),
    );
    let code = rows
        .code_font(theme.text)
        .annotation_gutter_w(s.diff(pane), own.file)
        + CODE;
    let card = col().w_full().radius(round::CARD).fill(ground::card(theme));
    let card = ground::outlined(card, theme).children(drawing.all(&under.children));
    let place = col().w_full().pl(code).pr(EDGE).py(STEP);
    Some(place.fill(rgb(theme.surface)).child(card))
}

/// The box in the head of a file.
fn viewed<S: Holds>(s: &S, pane: On<Where>, file: usize, theme: &Theme) -> Option<El> {
    let view = s.view(pane)?;
    let is_viewed = view
        .diff
        .as_ref()?
        .is_viewed(parts::diff(view.parts())?, file);
    let color = if is_viewed { theme.ink } else { theme.quiet };
    // As large as the name of the file.
    let font = TextStyle {
        size: RUNES * scale(theme),
        ..theme.font
    };
    let says = text("Viewed").font(font).color(rgb(color));
    let line = row()
        .h(SMALL_BUTTON)
        .pr(STEP)
        .items_center()
        .radius(round::PART);
    let line = line.hover(ground::hover(theme)).cursor(Cursor::Pointer);
    let line = line.role("checkbox").label("Viewed").checked(is_viewed);
    let line = line
        .focusable(false)
        .child(item(&Sign::Task(is_viewed), font, TICK, theme));
    let line = line.on_press(move |s: &mut S, tx: &mut Tx| {
        s.did_in_diff(pane, Did::Viewed(file), tx);
    });
    Some(line.child(says))
}

/// Else it is on both sides, and there is another one beside it.
fn is_removed(state: &DiffState, file: usize, line: u32) -> bool {
    let hunks = state
        .files()
        .get(file)
        .into_iter()
        .flat_map(|file| &file.hunks);
    let mut hunks = hunks.filter(|hunk| {
        let after = u64::from(hunk.old_start) + u64::from(hunk.old_count);
        hunk.old_start <= line && u64::from(line) < after
    });
    let is_it = |own: &Line| own.old == Some(line) && own.kind == LineKind::Removed;
    hunks.any(|hunk| hunk.lines.iter().any(is_it))
}

/// A line with its `+` or `−`, which Rune does not have: with two sides, one for each. The button of a line comes to
/// the same place, at the cursor and under the mouse.
fn signed<S: Holds>(
    s: &S,
    pane: On<Where>,
    line: DiffRowMeta,
    own: El,
    has_button: bool,
    theme: &Theme,
) -> El {
    let state = s.diff(pane);
    let (old, new) = match (line.kind, line.old_line, line.new_line) {
        (DiffRowKind::Line, Some(old), Some(_)) if !is_removed(state, line.file, old) => {
            return own;
        }
        (DiffRowKind::Line, old, new) => (old, new),
        _ => return own,
    };
    let rows = DiffView::new(
        move |s: &S| s.diff(pane),
        move |s: &mut S| s.change_diff(pane),
    );
    let code = rows
        .code_font(theme.text)
        .annotation_gutter_w(state, line.file);
    let is_split = state.mode() == DiffMode::Split && state.sole_side(line.file).is_none();
    let sign = |says: &'static str, color| {
        let says = text(says).font(theme.text).color(rgb(color)).a11y_hidden();
        let says = if has_button {
            says.group_opacity(1.0, 0.0)
        } else {
            says
        };
        col().pl(code - SIGN_BEFORE).child(says)
    };
    let cursor = state.cursor().filter(|_| has_button);
    let is_free = |side, n: &u32| {
        let at = LineRef::new(side, *n);
        cursor
            != Some(DiffLine {
                file: line.file,
                at,
            })
    };
    let old = old
        .filter(|n| is_free(Side::Old, n))
        .map(|_| sign("−", theme.failed).absolute(0.0, 0.0).inert());
    let new = new.filter(|n| is_free(Side::New, n)).map(|_| {
        let half = is_split.then(|| el().w_frac(0.5));
        let halves = row().w_full().children(half);
        halves
            .child(sign("+", theme.done))
            .absolute(0.0, 0.0)
            .inert()
    });
    let line = col().w_full().hover_group_pointer();
    line.child(own).children(old).children(new)
}

/// Kea's words for what Rune says.
fn label(of: DiffLabel<'_>) -> Option<String> {
    let says = match of {
        DiffLabel::UnmodifiedLines(1) => "1 unchanged line".to_owned(),
        DiffLabel::UnmodifiedLines(many) => format!("{many} unchanged lines"),
        DiffLabel::FileStatus(status) => match status {
            FileStatus::Added => "new",
            FileStatus::Deleted => "deleted",
            FileStatus::Renamed => "renamed",
            FileStatus::Copied => "copied",
            FileStatus::Modified => return None,
        }
        .to_owned(),
        DiffLabel::BinaryFile => "A binary file".to_owned(),
        DiffLabel::MovedWithoutChanges => "Only its name is another one".to_owned(),
        DiffLabel::ModeChanged => "Only its rights changed".to_owned(),
        DiffLabel::EmptyFile => "It is empty".to_owned(),
        _ => return None,
    };
    Some(says)
}

/// How much larger than Rune has them. In quarters, so that each row is a whole number of points high: else a jump to
/// a file can end a hair above it.
fn scale(theme: &Theme) -> f32 {
    (theme.font.size / RUNES * 4.0).round() / 4.0
}

/// The parts of Rune in the colours and fonts of Kea.
fn kit(theme: &Theme) -> Kit {
    let kit = Kit::from_palette(PaletteSeed {
        bg: rgb(theme.surface),
        fg: rgb(theme.ink),
        accent: rgb(theme.active),
    });
    let mut kit = kit.with_text_scale(scale(theme));
    kit.ty.ui = theme.font;
    kit.ty.ui_medium = theme.medium;
    // Rune writes the small words of a diff in it, such as "renamed".
    kit.ty.mono = theme.font;
    // Its frame around the line with the cursor has holes at the numbers. The ground and the `+` show that line.
    kit.c.border_focus = Color::TRANSPARENT;
    kit
}

fn look(kit: &Kit, theme: &Theme) -> DiffLook {
    // As in an editor of Kea: whole lines have a ground that one reads the code on.
    let [added, removed, chosen] =
        [Behind::Added, Behind::Removed, Behind::Selection].map(|what| rgb(theme.behind(what)));
    let [quiet, ink, surface] = [theme.quiet, theme.ink, theme.surface].map(rgb);
    let card = rgb(theme.ground.card.over(theme.surface));
    let (more, less) = (rgb(theme.done), rgb(theme.failed));
    DiffLook::from_kit(kit)
        .bg(surface)
        .text(ink)
        .muted(quiet)
        .faint(quiet)
        .border(ground::hair(theme))
        .header(card)
        .hover(ground::hover(theme))
        .added(added, added, added)
        .added_bar(Color::TRANSPARENT)
        .added_number(quiet)
        .added_count(more)
        .removed(removed, removed, removed)
        .removed_bar(Color::TRANSPARENT)
        .removed_number(quiet)
        .removed_count(less)
        .separator(card)
        .empty(card)
        .selected(chosen, chosen)
        .selection(rgb(theme.selection))
        .accent(rgb(theme.active), surface)
}

/// The colours of code, as the editor has them.
fn code(kit: &Kit, theme: &Theme) -> SyntaxTheme {
    let kinds = [
        (Syntax::Keyword, "@keyword"),
        (Syntax::String, "@string"),
        (Syntax::Number, "@number"),
        (Syntax::Comment, "@comment"),
        (Syntax::Type, "@type"),
        (Syntax::Function, "@function"),
        (Syntax::Property, "@property"),
        (Syntax::Punctuation, "@punctuation"),
        (Syntax::Inserted, "Added"),
        (Syntax::Deleted, "Removed"),
        (Syntax::Parameter, "@parameter"),
        (Syntax::Heading, "@markup.heading"),
        (Syntax::Link, "@markup.link"),
        (Syntax::Operator, "@operator"),
        (Syntax::Regex, "@string.regexp"),
        (Syntax::Attribute, "@attribute"),
        (Syntax::Variable, "@variable"),
    ];
    let start = SyntaxTheme::from_kit(kit);
    kinds.into_iter().fold(start, |all, (kind, group)| {
        let own = Look::of_group(group, theme).color.unwrap_or(theme.ink);
        all.with(kind, rgb(own))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_sees_what_turns_or_hides_the_text_of_a_patch() {
        let patch =
            "--- a/a.ts\n+++ b/a.ts\n@@ -0,0 +1 @@\n+\tif (admin\u{202e}) {\u{200b} // \u{1b}[8m\n";
        let read = prepare(patch, DiffMode::Unified);
        let line = &read.files()[0].hunks[0].lines[0];
        assert_eq!(line.text, "\tif (admin\u{fffd}) {\u{fffd} // \u{fffd}[8m");
    }
}
