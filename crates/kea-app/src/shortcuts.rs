//! The keys of the window, from the file of the person (`keys.toml` in the folder of the settings). No
//! other place has any: `src/keys.toml` is the file that a person starts with.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use kea_client::{KeysFile, NewPane, Placed, Profile, Wrong};
use kea_term::Key;

use crate::command::{self, Action, Command};
use crate::link::Wake;

pub const START: &str = include_str!("keys.toml");
/// Between two looks at the file.
const LOOK: Duration = Duration::from_secs(1);

/// What a right file says.
pub struct Keys {
    anywhere: Combo,
    plain: Option<Combo>,
    /// In the order of the file.
    after: Vec<(Vec<Combo>, &'static Command)>,
    direct: Vec<(Combo, &'static Command)>,
    #[allow(
        dead_code,
        reason = "the choice in a new pane, the next step, reads it"
    )]
    pub opens: Vec<Opens>,
}

/// A key with all that is held, and how the person wrote it.
#[derive(Clone)]
struct Combo {
    key: Key,
    written: String,
}

/// One thing that a new pane can open.
#[allow(
    dead_code,
    reason = "the choice in a new pane, the next step, reads it"
)]
#[derive(Debug, PartialEq)]
pub struct Opens {
    pub key: char,
    pub name: String,
    /// The program and its arguments. `None`: the shell of the person on that machine.
    pub command: Option<Vec<String>>,
}

/// What comes after some keys.
pub enum Next {
    Does(Action),
    /// More keys.
    Waits,
    Nothing,
}

impl Keys {
    pub fn read(text: &str) -> Result<Keys, Wrong> {
        let file = KeysFile::read(text)?;
        let anywhere = shortcut(&file.leader_anywhere)?;
        let plain = file.leader.as_ref().map(combo).transpose()?;

        let mut after: Vec<(Vec<Combo>, &Command)> = Vec::new();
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

        let mut direct: Vec<(Combo, &Command)> = Vec::new();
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
            opens,
        })
    }

    pub fn is_leader(&self, key: &Key, takes_text: bool) -> bool {
        let plain = self.plain.as_ref().filter(|_| !takes_text);
        *key == self.anywhere.key || plain.is_some_and(|plain| *key == plain.key)
    }

    /// What this key does without the leader.
    pub fn direct(&self, key: &Key) -> Option<Action> {
        let mut direct = self.direct.iter();
        let found = direct.find(|(combo, _)| combo.key == *key);
        found.map(|(_, command)| command.action)
    }

    /// What these keys do after the leader.
    pub fn after(&self, keys: &[Key]) -> Next {
        match self.follow(keys).next() {
            Some(([], command)) => Next::Does(command.action),
            Some(_) => Next::Waits,
            None => Next::Nothing,
        }
    }

    /// All that can follow these keys after the leader: the keys that are left, and the command.
    fn follow(&self, keys: &[Key]) -> impl Iterator<Item = (&[Combo], &'static Command)> {
        self.after.iter().filter_map(move |(combos, command)| {
            let is_same = combos.len() >= keys.len()
                && combos
                    .iter()
                    .zip(keys)
                    .all(|(combo, key)| combo.key == *key);
            is_same.then(|| (&combos[keys.len()..], *command))
        })
    }

    /// The lines of the hints after these keys, in the order of the file. Keys that do the same kind of
    /// thing are on one line.
    pub fn hints(&self, keys: &[Key]) -> Vec<(Vec<String>, &'static str)> {
        let mut hints: Vec<(Vec<String>, &str)> = Vec::new();
        for (rest, command) in self.follow(keys) {
            let says = match command.action {
                Action::Focus(_) => "Move between panes",
                _ => command.says,
            };
            match hints.iter_mut().find(|(_, other)| *other == says) {
                Some((keys, _)) => keys.push(written(rest)),
                None => hints.push((vec![written(rest)], says)),
            }
        }
        hints
    }

    /// Every way to do this by keys, for a person. Empty: there is none.
    pub fn ways(&self, action: Action) -> String {
        let after = self.after.iter().filter(|(_, c)| c.action == action);
        let after = after.map(|(keys, _)| format!("{} {}", self.anywhere.written, written(keys)));
        let direct = self.direct.iter().filter(|(_, c)| c.action == action);
        let direct = direct.map(|(combo, _)| combo.written.clone());
        after.chain(direct).collect::<Vec<_>>().join(", ")
    }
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

fn called(call: &Placed<String>) -> Result<&'static Command, Wrong> {
    command::find(&call.is).or_else(|why| wrong(call.line, why))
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
    if let Some(command) = &entry.command
        && command.is.first().is_none_or(|program| program.is_empty())
    {
        let why = "the command has no program. Leave the line out for your shell";
        return wrong(command.line, why);
    }
    Ok(Opens {
        key: key.to_lowercase().next().unwrap_or(key),
        name: entry.name.is,
        command: entry.command.map(|command| command.is),
    })
}

/// The keys that work now, and what is wrong with the file.
pub struct Shortcuts {
    pub keys: Keys,
    file: State,
}

/// A right file makes it `Right`. With a wrong one, `Right` becomes `Before`, and the other two stay.
enum State {
    Right,
    /// The keys from before the fault still work.
    Before(String),
    /// The file was wrong from the start, so the starting keys work.
    Start(String),
}

/// The keys of the file, or why they cannot be used.
pub type Read = Result<Keys, String>;

impl Shortcuts {
    pub fn new(read: Read) -> Shortcuts {
        match read {
            Ok(keys) => Shortcuts {
                keys,
                file: State::Right,
            },
            Err(why) => Shortcuts {
                keys: Keys::read(START).expect("a test reads the starting file"),
                file: State::Start(why),
            },
        }
    }

    pub fn take(&mut self, read: Read) {
        self.file = match (read, &self.file) {
            (Ok(keys), _) => {
                self.keys = keys;
                State::Right
            }
            (Err(why), State::Start(_)) => State::Start(why),
            (Err(why), State::Right | State::Before(_)) => State::Before(why),
        };
    }

    /// For the person, until the file is right.
    pub fn trouble(&self) -> Option<String> {
        match &self.file {
            State::Right => None,
            State::Before(why) => Some(format!("{why}. The keys from before still work.")),
            State::Start(why) => Some(format!("{why}. Until it is right, the starting keys work.")),
        }
    }
}

/// Reads the file, and again after each change, on a thread of its own.
pub fn follow(profile: &Profile, wake: Wake) -> Result<(Read, mpsc::Receiver<Read>), String> {
    let path = profile.keys()?;
    let mut before = seen(&path);
    if before.is_none() {
        // When that fails, reading it says why.
        let _ = write(&path);
        before = seen(&path);
    }
    let first = read(&path);
    let (tell, reads) = mpsc::channel();
    std::thread::spawn(move || {
        // How many looks found no file, or a link to nothing.
        let mut gone = 0_u32;
        loop {
            std::thread::sleep(LOOK);
            let now = seen(&path);
            gone = match now {
                Some(_) => 0,
                None => gone.saturating_add(1),
            };
            // An editor can take the file away for a moment while it saves. So it must be gone twice
            // before the window says so. Kea writes no new one now: the person may be moving it.
            // Before the reading: what changes during it is seen the next time.
            let is_new = (now.is_some() && now != before) || gone == 2;
            before = now;
            if is_new {
                if tell.send(read(&path)).is_err() {
                    return;
                }
                wake();
            }
        }
    });
    Ok((first, reads))
}

/// Which file it is, and when it last changed. That time also changes with who may read it, and when an
/// older file takes its place. `None`: there is no file.
fn seen(path: &Path) -> Option<(u64, i64, i64)> {
    let about = fs::metadata(path).ok()?;
    Some((about.ino(), about.ctime(), about.ctime_nsec()))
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
            ("b", Action::Sidebar),
            ("o", Action::Fold),
        ] {
            let does = keys.after(&[written.parse().unwrap()]);
            assert!(
                matches!(does, Next::Does(has) if has == action),
                "{written}"
            );
        }
        // Others need a second key on a German keyboard.
        let is_easy = |c: char| c.is_ascii_lowercase();
        assert!(
            keys.after
                .iter()
                .all(|(k, _)| written(k).chars().all(is_easy))
        );
        let opens = |key, name: &str, command: Option<&str>| Opens {
            key,
            name: name.to_owned(),
            command: command.map(|program| vec![program.to_owned()]),
        };
        let expected = [
            opens('c', "Claude", Some("claude")),
            opens('p', "Pi", Some("pi")),
            opens('t', "Terminal", None),
        ];
        assert_eq!(keys.opens, expected);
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
            ("[leader_map]\nv = 1", 4, "expected a string"),
            ("[leader_maps]", 3, "leader_maps"),
            (
                "[leader_map]\n\n'hyper+v' = 'pane.zoom'",
                5,
                "no key 'hyper+v'",
            ),
            ("[leader_map]\n'' = 'pane.zoom'", 4, "missing"),
            (
                "[leader_map]\n'v' = 'pane.zoomed'",
                4,
                "no command 'pane.zoomed'",
            ),
            ("[leader_map]\n'v' = ''", 4, "missing"),
            (
                "[leader_map]\n'v' = 'pane.zoom direction=up'",
                4,
                "no argument",
            ),
            ("[leader_map]\n'v' = 'pane.split'", 4, "direction=right"),
            (
                "[leader_map]\n'v' = 'pane.split direction=in'",
                4,
                "direction=right",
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
    fn a_wrong_file_keeps_the_last_good_keys() {
        let zoom_on = |key: &str| {
            let text = format!("leader_anywhere = 'ctrl+a'\n[leader_map]\n'{key}' = 'pane.zoom'");
            Ok(Keys::read(&text).unwrap())
        };
        let mut all = Shortcuts::new(zoom_on("y"));
        assert_eq!(all.trouble(), None);
        all.take(Err("line 1".to_owned()));
        assert_eq!(all.keys.ways(Action::Zoom), "ctrl+a y");
        assert!(all.trouble().unwrap().contains("line 1"));
        all.take(zoom_on("w"));
        assert_eq!(all.keys.ways(Action::Zoom), "ctrl+a w");
        assert_eq!(all.trouble(), None);
        // From the start: then there are no good ones.
        let mut all = Shortcuts::new(Err("line 1".to_owned()));
        assert_eq!(all.keys.ways(Action::Zoom), "ctrl+b z");
        all.take(Err("line 2".to_owned()));
        assert!(all.trouble().unwrap().contains("starting keys"));
    }
}
