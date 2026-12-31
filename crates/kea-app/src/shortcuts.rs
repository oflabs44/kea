//! The keys of the window, from the file of the person (`keys.toml` in the folder of the settings). No
//! other place has any: `src/keys.toml` is the file that a person starts with.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::sync::mpsc;

use kea_client::{Calls, Command, KeysFile, NewPane, Placed, Profile, Wrong};
use kea_term::Key;

use crate::call::{self, Call};
use crate::command::{self, Action};
use crate::follow;
use crate::link::Wake;
use crate::panel::MOST;

pub const START: &str = include_str!("keys.toml");

/// What a right file says.
pub struct Keys {
    anywhere: Combo,
    plain: Option<Combo>,
    /// In the order of the file.
    after: Vec<(Vec<Combo>, Bound)>,
    direct: Vec<(Combo, Bound)>,
    lists: Vec<(Combo, InTable)>,
    /// These come before those of the lists, where one only reads.
    cards: Vec<(Combo, InTable)>,
    pub opens: Vec<Opens>,
}

/// What the person gave to a key.
struct Bound {
    call: Call,
    /// For the hints.
    says: String,
    line: usize,
}

/// A key with all that is held, and how the person wrote it.
#[derive(Clone)]
struct Combo {
    key: Key,
    written: String,
}

/// What a key does in a list: in the panel, a picker, the folders, a question of an editor, and a card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InList {
    Next,
    Previous,
    PageDown,
    PageUp,
    HalfDown,
    HalfUp,
    First,
    Last,
    /// Looks into the chosen folder. In a list without folders, it is `Next`.
    Into,
    Take,
    /// A file gets a pane of its own. For all else, it is `Take`.
    TakeBeside,
    Close,
}

/// What a key does in a diff, beside what it does in a list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InDiff {
    NextChange,
    PreviousChange,
    NextFile,
    PreviousFile,
    /// Chooses one more line.
    MoreDown,
    MoreUp,
    /// Folds the file, or opens it.
    Fold,
    /// Says that the file is read, or not any more.
    Viewed,
}

impl InDiff {
    /// Whether it only goes to another place.
    pub fn is_jump(self) -> bool {
        use InDiff::{NextChange, NextFile, PreviousChange, PreviousFile};
        matches!(self, NextChange | PreviousChange | NextFile | PreviousFile)
    }
}

/// What stands in `[list_keys]` and `[card_keys]`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum InTable {
    List(InList),
    Diff(InDiff),
}

/// Their names in the file.
const IN_TABLE: [(&str, InTable); 20] = [
    ("next", InTable::List(InList::Next)),
    ("previous", InTable::List(InList::Previous)),
    ("page-down", InTable::List(InList::PageDown)),
    ("page-up", InTable::List(InList::PageUp)),
    ("half-page-down", InTable::List(InList::HalfDown)),
    ("half-page-up", InTable::List(InList::HalfUp)),
    ("first", InTable::List(InList::First)),
    ("last", InTable::List(InList::Last)),
    ("look-into", InTable::List(InList::Into)),
    ("take", InTable::List(InList::Take)),
    ("take-beside", InTable::List(InList::TakeBeside)),
    ("close", InTable::List(InList::Close)),
    ("next-change", InTable::Diff(InDiff::NextChange)),
    ("previous-change", InTable::Diff(InDiff::PreviousChange)),
    ("next-file", InTable::Diff(InDiff::NextFile)),
    ("previous-file", InTable::Diff(InDiff::PreviousFile)),
    ("more-down", InTable::Diff(InDiff::MoreDown)),
    ("more-up", InTable::Diff(InDiff::MoreUp)),
    ("fold", InTable::Diff(InDiff::Fold)),
    ("viewed", InTable::Diff(InDiff::Viewed)),
];

impl InList {
    /// How many rows down it goes, if it does.
    pub fn steps(self) -> Option<isize> {
        match self {
            InList::Next | InList::Into => Some(1),
            InList::Previous => Some(-1),
            InList::PageDown => Some(MOST as isize),
            InList::PageUp => Some(-(MOST as isize)),
            InList::HalfDown => Some(MOST as isize / 2),
            InList::HalfUp => Some(-(MOST as isize) / 2),
            InList::First => Some(isize::MIN),
            InList::Last => Some(isize::MAX),
            InList::Take | InList::TakeBeside | InList::Close => None,
        }
    }
}

/// These work in each list whatever the file says, so that nobody is locked in. They are the only keys in the code.
fn always(key: &Key) -> Option<InList> {
    match &key.to_string()[..] {
        "enter" => Some(InList::Take),
        "escape" => Some(InList::Close),
        "down" => Some(InList::Next),
        "up" => Some(InList::Previous),
        _ => None,
    }
}

/// One thing that a new pane can open.
#[derive(Debug, PartialEq)]
pub struct Opens {
    pub key: char,
    pub name: String,
    pub runs: Runs,
}

#[derive(Debug, PartialEq)]
pub enum Runs {
    /// Of the person on that machine.
    Shell,
    /// The program and its arguments.
    Program(Vec<String>),
    /// None: the person picks a file of the project, and its editor comes into the pane.
    File,
}

impl Opens {
    pub fn program(&self) -> Option<&[String]> {
        match &self.runs {
            Runs::Program(command) => Some(command),
            Runs::Shell | Runs::File => None,
        }
    }
}

/// What comes after some keys.
pub enum Next {
    Does(Call),
    /// More keys.
    Waits,
    Nothing,
}

impl Keys {
    pub fn read(text: &str) -> Result<Keys, Wrong> {
        let file = KeysFile::read(text)?;
        let anywhere = shortcut(&file.leader_anywhere)?;
        let plain = file.leader.as_ref().map(combo).transpose()?;

        let mut after: Vec<(Vec<Combo>, Bound)> = Vec::new();
        let mut lines = Vec::new();
        for (keys, call) in &file.leader_map {
            let combos = keys.is.split_whitespace().map(|key| parse(key, keys.line));
            let combos = combos.collect::<Result<Vec<_>, _>>()?;
            let Some(first) = combos.first() else {
                return wrong(keys.line, "a key is missing");
            };
            if first.key == anywhere.key {
                let why = "the leader twice sends it to the program, so it can do nothing else";
                return wrong(keys.line, why);
            }
            for ((other, _), line) in after.iter().zip(&lines) {
                if starts(&combos, other) || starts(other, &combos) {
                    let why = format!(
                        "'{}' and '{}' on line {line} begin with the same keys, so one of them would never work",
                        keys.is,
                        written(other)
                    );
                    return wrong(keys.line, why);
                }
            }
            after.push((combos, called(call)?));
            lines.push(keys.line);
        }

        let mut direct: Vec<(Combo, Bound)> = Vec::new();
        for (key, call) in &file.shortcuts {
            let combo = shortcut(key)?;
            let is_leader = [Some(&anywhere), plain.as_ref()];
            if is_leader.into_iter().flatten().any(|l| l.key == combo.key) {
                return wrong(key.line, format!("'{}' is the leader already", key.is));
            }
            if direct.iter().any(|(other, _)| other.key == combo.key) {
                return wrong(key.line, format!("the key '{}' is there twice", key.is));
            }
            direct.push((combo, called(call)?));
        }

        let taken = |key: &Key| {
            let leader = key == &anywhere.key;
            leader || direct.iter().any(|(combo, _)| combo.key == *key)
        };
        let start = KeysFile::read(START).expect("a test reads the starting file");
        let mut lists = in_table(&file.list_keys, taken)?;
        let own = lists.len();
        for (combo, does) in in_table(&start.list_keys, |_| false)? {
            let mut mine = lists[..own].iter();
            if !mine.any(|(other, did)| other.key == combo.key || *did == does) {
                lists.push((combo, does));
            }
        }
        let cards = match (&file.card_keys, &start.card_keys) {
            (Some(own), _) => in_table(own, taken)?,
            (None, start) => in_table(start.as_deref().unwrap_or_default(), |_| false)?,
        };

        let mut opens: Vec<Opens> = Vec::new();
        for entry in file.new_pane {
            let line = entry.key.line;
            let entry = open(entry)?;
            if opens.iter().any(|other| other.key == entry.key) {
                let why = format!("two entries of new_pane have the key '{}'", entry.key);
                return wrong(line, why);
            }
            opens.push(entry);
        }
        Ok(Keys {
            anywhere,
            plain,
            after,
            direct,
            lists,
            cards,
            opens,
        })
    }

    pub fn is_leader(&self, key: &Key, takes_text: bool) -> bool {
        let plain = self.plain.as_ref().filter(|_| !takes_text);
        *key == self.anywhere.key || plain.is_some_and(|plain| *key == plain.key)
    }

    /// What this key does in a list.
    pub fn in_list(&self, key: &Key) -> Option<InList> {
        match found(&self.lists, key) {
            Some(InTable::List(does)) => Some(does),
            Some(InTable::Diff(_)) => None,
            None => always(key),
        }
    }

    /// What this key does in a card, which has no field.
    pub fn in_card(&self, key: &Key) -> Option<InList> {
        match found(&self.cards, key) {
            Some(InTable::List(does)) => Some(does),
            Some(InTable::Diff(_)) => None,
            None => self.in_list(key),
        }
    }

    /// What this key does in a diff only.
    pub fn in_diff(&self, key: &Key) -> Option<InDiff> {
        match found(&self.cards, key).or_else(|| found(&self.lists, key)) {
            Some(InTable::Diff(does)) => Some(does),
            Some(InTable::List(_)) | None => None,
        }
    }

    /// The first key that does this in a list with a field, for a hint. The field gets one that types a character.
    pub fn list_key(&self, does: InList) -> Option<&str> {
        let does = InTable::List(does);
        let mut lists = self.lists.iter();
        let found = lists.find(|(combo, other)| *other == does && combo.key.types().is_none());
        found.map(|(combo, _)| &combo.written[..])
    }

    /// What this key does without the leader.
    pub fn direct(&self, key: &Key) -> Option<Call> {
        let mut direct = self.direct.iter();
        let found = direct.find(|(combo, _)| combo.key == *key);
        found.map(|(_, bound)| bound.call.clone())
    }

    /// What these keys do after the leader.
    pub fn after(&self, keys: &[Key]) -> Next {
        match self.follow(keys).next() {
            Some(([], bound)) => Next::Does(bound.call.clone()),
            Some(_) => Next::Waits,
            None => Next::Nothing,
        }
    }

    /// All that can follow these keys after the leader: the keys that are left, and what they do.
    fn follow(&self, keys: &[Key]) -> impl Iterator<Item = (&[Combo], &Bound)> {
        self.after.iter().filter_map(move |(combos, bound)| {
            let is_same = combos.len() >= keys.len()
                && combos
                    .iter()
                    .zip(keys)
                    .all(|(combo, key)| combo.key == *key);
            is_same.then(|| (&combos[keys.len()..], bound))
        })
    }

    /// The lines of the hints after these keys, in the order of the file. Keys that do the same kind of
    /// thing are on one line.
    pub fn hints(&self, keys: &[Key]) -> Vec<(Vec<String>, &str)> {
        let mut hints: Vec<(Vec<String>, &str)> = Vec::new();
        for (rest, bound) in self.follow(keys) {
            let says = match bound.call {
                Call::Act(Action::Focus(_)) => "Move between panes",
                _ => &bound.says,
            };
            match hints.iter_mut().find(|(_, other)| *other == says) {
                Some((keys, _)) => keys.push(written(rest)),
                None => hints.push((vec![written(rest)], says)),
            }
        }
        hints
    }

    /// The first command that the server of this machine does not have, or not with these arguments. All other keys
    /// work.
    pub fn check(&self, commands: &[Command]) -> Option<String> {
        let after = self.after.iter().map(|(_, bound)| bound);
        let all = after.chain(self.direct.iter().map(|(_, bound)| bound));
        let wrong = all.filter_map(|bound| {
            let Call::Server(words) = &bound.call else {
                return None;
            };
            // Where `..` leads depends on the folder of the pane.
            let words = words.iter().map(|word| word.to_string_lossy());
            let words: Vec<_> = words.map(|word| word.replace("..", "-").into()).collect();
            let why = call::asks(&words, commands, &call::anybody()).err()?;
            Some((bound.line, why))
        });
        let (line, why) = wrong.min_by_key(|(line, _)| *line)?;
        Some(format!(
            "keys.toml, line {line}: {why}. The other keys work."
        ))
    }

    /// Every way to do this by keys, for a person. Empty: there is none.
    pub fn ways(&self, action: Action) -> String {
        self.ways_to(&Call::Act(action))
    }

    /// The same for all that a key can call.
    pub fn ways_to(&self, call: &Call) -> String {
        let does = |bound: &Bound| bound.call == *call;
        let after = self.after.iter().filter(|(_, bound)| does(bound));
        let after = after.map(|(keys, _)| format!("{} {}", self.anywhere.written, written(keys)));
        let direct = self.direct.iter().filter(|(_, bound)| does(bound));
        let direct = direct.map(|(combo, _)| combo.written.clone());
        after.chain(direct).collect::<Vec<_>>().join(", ")
    }
}

fn found(table: &[(Combo, InTable)], key: &Key) -> Option<InTable> {
    let found = table.iter().find(|(combo, _)| combo.key == *key);
    found.map(|(_, does)| *does)
}

/// The keys of `[list_keys]` or `[card_keys]`. `taken`: what never comes to a list.
fn in_table(
    file: &[(Placed<String>, Placed<String>)],
    taken: impl Fn(&Key) -> bool,
) -> Result<Vec<(Combo, InTable)>, Wrong> {
    let read = |(key, does): &(Placed<String>, Placed<String>)| {
        let combo = combo(key)?;
        let found = IN_TABLE.iter().find(|(name, _)| *name == does.is);
        let Some((_, does)) = found else {
            let names = IN_TABLE.map(|(name, _)| name).join(", ");
            let why = format!("a list has no '{}'. It has: {names}", does.is);
            return wrong(does.line, why);
        };
        Ok((combo, *does))
    };
    let mut lists: Vec<(Combo, InTable)> = Vec::new();
    for entry in file {
        let (key, line) = (&entry.0.is, entry.0.line);
        let (combo, does) = read(entry)?;
        if always(&combo.key).is_some() {
            return wrong(line, format!("'{key}' does the same in each list always"));
        }
        if taken(&combo.key) {
            let why = format!("'{key}' is the leader or a shortcut, so no list gets it");
            return wrong(line, why);
        }
        if lists.iter().any(|(other, _)| other.key == combo.key) {
            return wrong(line, format!("the key '{key}' is there twice"));
        }
        lists.push((combo, does));
    }
    Ok(lists)
}

fn wrong<T>(line: usize, why: impl Into<String>) -> Result<T, Wrong> {
    let why = why.into();
    Err(Wrong { line, why })
}

fn starts(keys: &[Combo], with: &[Combo]) -> bool {
    keys.len() >= with.len() && keys.iter().zip(with).all(|(a, b)| a.key == b.key)
}

fn written(keys: &[Combo]) -> String {
    let keys: Vec<_> = keys.iter().map(|combo| &combo.written[..]).collect();
    keys.join(" ")
}

fn parse(written: &str, line: usize) -> Result<Combo, Wrong> {
    // A terminal has another name for it.
    let name = written.replace("cmd+", "super+");
    match name.parse() {
        Ok(key) => Ok(Combo {
            key,
            written: written.to_owned(),
        }),
        Err(()) => wrong(line, format!("Kea knows no key '{written}'")),
    }
}

fn combo(key: &Placed<String>) -> Result<Combo, Wrong> {
    parse(&key.is, key.line)
}

/// A key that works in every program must not be one that a person writes with.
fn shortcut(key: &Placed<String>) -> Result<Combo, Wrong> {
    let combo = combo(key)?;
    match combo.key.is_for_writing() {
        true => wrong(
            key.line,
            format!(
                "'{}' needs ctrl+, alt+, or cmd+, else nobody can type it",
                key.is
            ),
        ),
        false => Ok(combo),
    }
}

fn called(calls: &Placed<Calls>) -> Result<Bound, Wrong> {
    let line = calls.line;
    let call = Call::read(&calls.is).or_else(|why| wrong(line, why))?;
    let says = match (&call, &calls.is) {
        (Call::Act(action), _) => command::says(*action).to_owned(),
        (Call::Page(plugin), _) => format!("The page of {plugin}"),
        (Call::Orchestrator(project), _) => format!("The orchestrator of {project}"),
        (_, Calls::Command(written)) => written.clone(),
        (_, Calls::Program(program, _)) => program.join(" "),
    };
    Ok(Bound { call, says, line })
}

fn open(entry: NewPane) -> Result<Opens, Wrong> {
    let mut chars = entry.key.is.chars();
    let key = match (chars.next(), chars.next()) {
        (Some(key), None) if key.is_alphabetic() => key,
        _ => return wrong(entry.key.line, "the key of a new_pane entry is one letter"),
    };
    if entry.name.is.trim().is_empty() {
        return wrong(entry.name.line, "a new_pane entry needs a name");
    }
    let runs = match (entry.command, entry.action) {
        (None, None) => Runs::Shell,
        (Some(command), None) => {
            if command.is.first().is_none_or(|program| program.is_empty()) {
                let why = "the command has no program. Leave the line out for your shell";
                return wrong(command.line, why);
            }
            Runs::Program(command.is)
        }
        (None, Some(action)) if action.is == "pick.files" => Runs::File,
        (None, Some(action)) => {
            let why = "the action of a new_pane entry can only be 'pick.files'";
            return wrong(action.line, why);
        }
        (Some(_), Some(action)) => {
            let why = "a new_pane entry has a command or an action, not both";
            return wrong(action.line, why);
        }
    };
    Ok(Opens {
        key: key.to_lowercase().next().unwrap_or(key),
        name: entry.name.is,
        runs,
    })
}

/// The keys of the file, or why they cannot be used.
pub type Read = Result<Keys, String>;

/// Reads the file, and again after each change.
pub fn follow(profile: &Profile, wake: Wake) -> Result<(Read, mpsc::Receiver<Read>), String> {
    let path = profile.keys()?;
    if !path.exists() {
        // When that fails, reading it says why.
        let _ = write(&path);
    }
    Ok(follow::follow(path, |path| (read(path), Vec::new()), wake))
}

/// For the time until there is a right file.
pub fn start() -> Keys {
    Keys::read(START).expect("a test reads the starting file")
}

fn read(path: &Path) -> Read {
    let name = path.file_name().unwrap_or_default().display();
    let text = fs::read_to_string(path).map_err(|e| format!("Cannot read {name}: {e}"))?;
    Keys::read(&text).map_err(|wrong| format!("{name}, line {}: {}", wrong.line, wrong.why))
}

/// Writes the starting file, and never over another one.
fn write(path: &Path) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut file = match File::create_new(path) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(()),
        file => file?,
    };
    file.write_all(START.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::follow::Kept;
    use kea_client::PickSource;

    #[test]
    fn the_starting_file_is_never_written_over_a_file_of_the_person() {
        let folder = std::env::temp_dir().join(format!("kea-keys-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("keys.toml");
        fs::write(&path, "mine").unwrap();
        write(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
        fs::remove_file(&path).unwrap();
        write(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), START);
        fs::remove_dir_all(&folder).unwrap();
    }
    use kea_client::Direction::{Down, Left, Right, Up};

    #[test]
    fn the_starting_file_has_the_keys_from_before_there_was_a_file() {
        let keys = Keys::read(START).unwrap();
        assert_eq!(keys.anywhere.written, "ctrl+b");
        assert_eq!(keys.plain.as_ref().unwrap().written, "space");
        for (written, action) in [
            ("h", Action::Focus(Left)),
            ("j", Action::Focus(Down)),
            ("k", Action::Focus(Up)),
            ("l", Action::Focus(Right)),
            ("a", Action::NextWaiting),
            ("v", Action::Split(Right)),
            ("s", Action::Split(Down)),
            ("z", Action::Zoom),
            ("x", Action::Close),
            ("c", Action::NewTab),
            ("n", Action::NextTab),
            ("p", Action::PreviousTab),
            ("f", Action::Find),
            ("e", Action::Files),
            ("t", Action::Text),
            ("y", Action::Pick(PickSource::Symbols)),
            ("i", Action::Pick(PickSource::Outline)),
            ("d", Action::Pick(PickSource::Diagnostics)),
            ("g", Action::Changed),
            ("R", Action::Review),
            ("q", Action::List),
            ("w", Action::Comment),
            ("W", Action::Pick(PickSource::Comments)),
            ("S", Action::SendComments),
            ("b", Action::Sidebar),
            ("o", Action::Fold),
        ] {
            let does = keys.after(&[written.parse().unwrap()]);
            assert!(
                matches!(does, Next::Does(has) if has == Call::Act(action)),
                "{written}"
            );
        }
        // Others can need AltGr on a German keyboard. A capital is only Shift.
        let is_easy = |c: char| c.is_ascii_alphabetic();
        assert!(
            keys.after
                .iter()
                .all(|(k, _)| written(k).chars().all(is_easy))
        );
        let [claude, pi, terminal, file] = &keys.opens[..] else {
            panic!("{:?}", keys.opens);
        };
        assert_eq!((claude.key, pi.key), ('c', 'p'));
        assert_eq!(claude.program().unwrap(), ["claude"]);
        assert_eq!(pi.program().unwrap(), ["pi"]);
        assert_eq!((terminal.key, &terminal.runs), ('t', &Runs::Shell));
        assert_eq!((file.key, &file.runs), ('o', &Runs::File));
    }

    #[test]
    fn a_wrong_file_is_refused_with_its_line() {
        let first = "leader_anywhere = 'ctrl+b'\nleader = 'space'\n";
        for (text, line, why) in [
            ("[leader_map]\n'v' = 'pane.zoom", 4, "string"),
            (
                "[leader_map]\n'v' = 'pane.zoom'\n'v' = 'tab.new'",
                5,
                "the key 'v' is there twice",
            ),
            ("[leader_map]\nv = 1", 4, "a command, or { program"),
            ("[leader_maps]", 3, "leader_maps"),
            (
                "[leader_map]\n\n'hyper+v' = 'pane.zoom'",
                5,
                "no key 'hyper+v'",
            ),
            ("[leader_map]\n'' = 'pane.zoom'", 4, "missing"),
            ("[leader_map]\n'v' = ''", 4, "missing"),
            ("[leader_map]\n'v' = 'attach 3'", 4, "only in a terminal"),
            (
                "[leader_map]\n'v' = 'server  stop'",
                4,
                "only in a terminal",
            ),
            ("[leader_map]\n'v' = 'pane send \"a'", 4, "end of the text"),
            ("[leader_map]\n'v' = { program = [] }", 4, "missing"),
            (
                "[leader_map]\n\n'v' = { program = ['a'], side = 'in' }",
                5,
                "right",
            ),
            (
                "[leader_map]\n'v' = { program = ['a'], shell = 'b' }",
                4,
                "shell",
            ),
            (
                "[leader_map]\n'v x' = 'tab.new'\n'v' = 'tab.next'",
                5,
                "'v x' on line 4",
            ),
            (
                "[leader_map]\n'v' = 'tab.new'\n'v x' = 'tab.next'",
                5,
                "'v' on line 4",
            ),
            // Two names of one key.
            (
                "[leader_map]\n'esc' = 'tab.new'\n'escape' = 'tab.next'",
                5,
                "'esc' on line 4",
            ),
            ("[leader_map]\n'ctrl+b' = 'tab.new'", 4, "twice"),
            ("[shortcuts]\n'ctrl+b' = 'tab.new'", 4, "leader"),
            (
                "[shortcuts]\n'ctrl+t' = 'tab.new'\n'ctrl+T' = 'tab.next'",
                5,
                "twice",
            ),
            ("[shortcuts]\n't' = 'tab.new'", 4, "nobody can type it"),
            ("[shortcuts]\n'enter' = 'tab.new'", 4, "nobody can type it"),
            ("[shortcuts]\n'ctrl+a t' = 'tab.new'", 4, "no key"),
            ("[list_keys]\n'ctrl+j' = 'down'", 4, "page-down"),
            ("[list_keys]\n'esc' = 'next'", 4, "always"),
            ("[list_keys]\n'ctrl+b' = 'next'", 4, "leader"),
            (
                "[list_keys]\n'ctrl+j' = 'next'\n'ctrl+J' = 'close'",
                5,
                "twice",
            ),
            ("[card_keys]\n'ctrl+b' = 'page-up'", 4, "leader"),
            (
                "[[new_pane]]\nkey = 'c'\nname = 'A'\n[[new_pane]]\nkey = 'c'\nname = 'B'",
                7,
                "'c'",
            ),
            ("[[new_pane]]\nkey = 'cc'\nname = 'A'", 4, "one letter"),
            ("[[new_pane]]\nkey = 'c'\nname = ''", 5, "name"),
            (
                "[[new_pane]]\nkey = 'c'\nname = 'A'\ncommand = []",
                6,
                "no program",
            ),
            (
                "[[new_pane]]\nkey = 'c'\nname = 'A'\naction = 'tab.new'",
                6,
                "'pick.files'",
            ),
            (
                "[[new_pane]]\nkey = 'c'\nname = 'A'\ncommand = ['a']\naction = 'pick.files'",
                7,
                "not both",
            ),
            (
                "[[new_pane]]\nkey = 'c'\nname = 'A'\nprogram = 'x'",
                6,
                "program",
            ),
        ] {
            let Err(wrong) = Keys::read(&format!("{first}{text}")) else {
                panic!("{text}");
            };
            assert_eq!(wrong.line, line, "{text}: {}", wrong.why);
            assert!(wrong.why.contains(why), "{text}: {}", wrong.why);
        }
        assert!(Keys::read("").is_err());
        assert_eq!(Keys::read("leader_anywhere = 'b'").err().unwrap().line, 1);
    }

    #[test]
    fn a_list_keeps_the_key_of_each_action_that_the_file_leaves_out() {
        let with =
            |table: &str| Keys::read(&format!("leader_anywhere = 'ctrl+b'\n{table}")).unwrap();
        let does = |keys: &Keys, key: &str| keys.in_list(&key.parse().unwrap());
        // A file from before there was this table, and an empty one.
        for keys in [with(""), with("[list_keys]")] {
            for (key, action) in [
                ("ctrl+n", InList::Next),
                ("shift+tab", InList::Previous),
                ("ctrl+p", InList::Previous),
                ("pagedown", InList::PageDown),
                ("pageup", InList::PageUp),
                ("tab", InList::Into),
                ("ctrl+enter", InList::TakeBeside),
                ("ctrl+c", InList::Close),
                ("ctrl+[", InList::Close),
            ] {
                assert_eq!(does(&keys, key), Some(action), "{key}");
            }
        }
        // `ctrl+p` was for `previous`, which still has its other key.
        let keys = with("[list_keys]\n'ctrl+j' = 'next'\n'ctrl+p' = 'close'");
        assert_eq!(does(&keys, "ctrl+j"), Some(InList::Next));
        assert_eq!(does(&keys, "ctrl+n"), None);
        assert_eq!(does(&keys, "ctrl+p"), Some(InList::Close));
        assert_eq!(does(&keys, "ctrl+c"), None);
        assert_eq!(does(&keys, "shift+tab"), Some(InList::Previous));
        assert_eq!(does(&keys, "enter"), Some(InList::Take));
        assert_eq!(does(&keys, "escape"), Some(InList::Close));
        assert_eq!(does(&keys, "up"), Some(InList::Previous));
        // The field gets a letter, so no hint names it.
        let keys = with("[list_keys]\n'o' = 'look-into'\n'ctrl+o' = 'look-into'");
        assert_eq!(keys.list_key(InList::Into), Some("ctrl+o"));
        assert_eq!(
            with("[list_keys]\n'o' = 'look-into'").list_key(InList::Into),
            None
        );
    }

    #[test]
    fn a_card_has_letters_of_its_own_that_no_list_gets() {
        let with =
            |table: &str| Keys::read(&format!("leader_anywhere = 'ctrl+b'\n{table}")).unwrap();
        let card = |keys: &Keys, key: &str| keys.in_card(&key.parse().unwrap());
        // A file from before there was this table.
        let keys = with("[list_keys]\n'ctrl+j' = 'next'");
        for (key, action) in [
            ("j", InList::Next),
            ("ctrl+j", InList::Next),
            ("ctrl+u", InList::HalfUp),
            ("G", InList::Last),
            ("q", InList::Close),
            ("ctrl+c", InList::Close),
            ("up", InList::Previous),
        ] {
            assert_eq!(card(&keys, key), Some(action), "{key}");
        }
        // In a field, it deletes the line.
        assert_eq!(keys.in_list(&"ctrl+u".parse().unwrap()), None);
        let keys = with("[card_keys]\n'x' = 'close'");
        assert_eq!(card(&keys, "x"), Some(InList::Close));
        assert_eq!(card(&keys, "j"), None);
        assert_eq!(card(&keys, "ctrl+n"), Some(InList::Next));
    }

    #[test]
    fn a_diff_has_its_keys_also_with_an_older_file_and_no_list_or_card_hears_them() {
        let with =
            |table: &str| Keys::read(&format!("leader_anywhere = 'ctrl+b'\n{table}")).unwrap();
        let key = |key: &str| key.parse().unwrap();
        let keys = with("[list_keys]\n'ctrl+j' = 'next'\n[card_keys]\n'j' = 'next'");
        assert_eq!(keys.in_diff(&key("n")), Some(InDiff::NextChange));
        assert_eq!(keys.in_diff(&key("N")), Some(InDiff::PreviousChange));
        assert_eq!(keys.in_diff(&key("j")), None);
        assert_eq!(
            (keys.in_list(&key("n")), keys.in_card(&key("n"))),
            (None, None)
        );
        // What the person wrote wins.
        let keys = with("[card_keys]\n'n' = 'next'\n'x' = 'fold'");
        assert_eq!(keys.in_diff(&key("n")), None);
        assert_eq!(keys.in_card(&key("n")), Some(InList::Next));
        assert_eq!(keys.in_diff(&key("x")), Some(InDiff::Fold));
    }

    #[test]
    fn a_wrong_file_keeps_the_last_good_keys() {
        let zoom_on = |key: &str| {
            let text = format!("leader_anywhere = 'ctrl+a'\n[leader_map]\n'{key}' = 'pane.zoom'");
            Ok(Keys::read(&text).unwrap())
        };
        let mut all = Kept::new(zoom_on("y"), start);
        assert_eq!(all.trouble("keys"), None);
        all.take(Err("line 1".to_owned()));
        assert_eq!(all.now.ways(Action::Zoom), "ctrl+a y");
        assert!(all.trouble("keys").unwrap().contains("line 1"));
        all.take(zoom_on("w"));
        assert_eq!(all.now.ways(Action::Zoom), "ctrl+a w");
        assert_eq!(all.trouble("keys"), None);
        // From the start: then there are no good ones.
        let mut all = Kept::new(Err("line 1".to_owned()), start);
        assert_eq!(all.now.ways(Action::Zoom), "ctrl+b z");
        all.take(Err("line 2".to_owned()));
        assert!(all.trouble("keys").unwrap().contains("starting keys"));
    }
}
