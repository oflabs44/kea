//! The settings file of a profile: how the window looks, the other machines, and the variables for every pane. The
//! person writes it, so everything in it is checked here, and nothing that makes no sense is skipped.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use kea_protocol::text::{Environment, Text};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};

use crate::Profile;
use crate::look::{
    self, Bar, Claude, CurrentLine, Cursor, Font, NewProject, Orchestrator, Pi, ReduceMotion,
    Scroll, Setting, Terminal, UiFont,
};
use kea_protocol::client::Level;
use kea_protocol::hello::MachineId;

use crate::machine::{From, Machine};
use crate::theme::SHIPPED;

/// The whole file. What is not in it has its default. The variables can be secrets, so it has no `Debug`, and they
/// are never written out.
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Its name. Whether there is one is not checked here.
    pub theme: String,
    /// Where the small folder of a new project goes. Of the machine of the project.
    pub project_folder: String,
    pub line_height: f64,
    pub current_line: CurrentLine,
    pub reduce_motion: ReduceMotion,
    pub font: Font,
    pub ui_font: UiFont,
    pub terminal: Terminal,
    pub cursor: Cursor,
    pub sidebar: Bar,
    pub scroll: Scroll,
    pub claude: Claude,
    pub pi: Pi,
    pub orchestrator: Orchestrator,
    pub new_project: NewProject,
    /// Kea has none any more. A file that still names it stays right.
    #[serde(skip_serializing)]
    status_bar: IgnoredAny,
    #[serde(skip_serializing)]
    machines: BTreeMap<String, Entry>,
    #[serde(skip_serializing)]
    env: Table,
    /// Which machines the person limited, by the ID of their Kea.
    #[serde(skip_serializing)]
    allow: BTreeMap<String, Level>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            theme: SHIPPED[0].0.to_owned(),
            project_folder: "~/kea".to_owned(),
            line_height: 1.618,
            current_line: CurrentLine::All,
            reduce_motion: ReduceMotion::System,
            font: Font::default(),
            ui_font: UiFont::default(),
            terminal: Terminal::default(),
            cursor: Cursor::default(),
            sidebar: Bar::default(),
            status_bar: IgnoredAny,
            scroll: Scroll::default(),
            claude: Claude::default(),
            pi: Pi::default(),
            orchestrator: Orchestrator::default(),
            new_project: NewProject::default(),
            machines: BTreeMap::new(),
            env: Table::new(),
            allow: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Those of the file. An error names it.
    pub fn of(profile: &Profile) -> Result<Settings, String> {
        of_file(profile, |text| Settings::read(text, profile))
    }

    /// The text of the file, with everything in it checked.
    pub fn read(text: &str, profile: &Profile) -> Result<Settings, String> {
        let settings = parse(text)?;
        look::check(&settings, text)?;
        table(text)?;
        read(text, profile, Path::new(""))?;
        Ok(settings)
    }

    /// [`Settings::project_folder`] as a whole path.
    pub fn project_folder(&self, home: &Path) -> Result<PathBuf, String> {
        let written = &self.project_folder;
        match written.strip_prefix('~') {
            Some(below) => Ok(home.join(below.trim_start_matches('/'))),
            None => Ok(PathBuf::from(written)),
        }
    }

    pub fn has_machines(&self) -> bool {
        !self.machines.is_empty()
    }

    /// Changes one setting here only: a window shows a change before it is in the file.
    pub fn change(&mut self, setting: &Setting, word: &str) -> Result<(), String> {
        let value = setting.read(word)?;
        let failed = |e: serde_json::Error| e.to_string();
        let mut all = serde_json::to_value(&*self).map_err(failed)?;
        if let Some(place) = all.pointer_mut(&setting.pointer()) {
            *place = value;
        }
        let new = serde_json::from_value(all).map_err(failed)?;
        // These are not in the JSON.
        let (machines, env) = (mem::take(&mut self.machines), mem::take(&mut self.env));
        let allow = mem::take(&mut self.allow);
        *self = Settings {
            machines,
            env,
            allow,
            ..new
        };
        Ok(())
    }

    /// Writes one setting into the file, and leaves all else in it as it is. A file that is wrong stays as it is.
    pub fn set(profile: &Profile, setting: &Setting, word: &str) -> Result<(), String> {
        let path = profile.settings()?;
        let named = |why: String| format!("{}: {why}", path.display());
        let failed = |e: io::Error| format!("cannot write {}: {e}", path.display());
        let file = place(&path).map_err(failed)?;
        // One after the other: agents can do this at the same time. The file itself is a new one each time.
        let folder = File::open(file.parent().unwrap_or(&file)).map_err(failed)?;
        folder.lock().map_err(failed)?;

        let old = text_of(&file).map_err(failed)?;
        let was = Settings::read(&old, profile).map_err(named)?;
        let new = setting.put(&old, word).map_err(named)?;
        // In a table without a header of its own, the new line can be wrong, or be another setting.
        let is_right = |is: Settings| {
            let mut others = look::ALL.iter().filter(|other| other.name != setting.name);
            others.all(|other| other.of(&is) == other.of(&was))
        };
        if !Settings::read(&new, profile).is_ok_and(is_right) {
            let name = setting.name;
            return Err(named(format!(
                "there is no place for one more line in its table. Write {name} there yourself"
            )));
        }
        write(&file, &old, &new).map_err(failed)
    }
}

/// Where the file is, or will be. A link stays one: the file can be in a folder with others of the person.
fn place(path: &Path) -> io::Result<PathBuf> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    match fs::canonicalize(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => match path.is_symlink() {
            true => Err(io::Error::other("it is a link to a file that is not there")),
            false => Ok(path.to_owned()),
        },
        file => file,
    }
}

/// The new text takes the place of the old one at once, so nobody reads a half of it and none is lost.
fn write(path: &Path, old: &str, text: &str) -> io::Result<()> {
    let new = path.with_extension(format!("toml.{}", std::process::id()));
    let mut file = File::create_new(&new)?;
    let written = (|| {
        if let Ok(old) = fs::metadata(path) {
            // Else the new file would take the place of one that nobody may write.
            if old.permissions().readonly() {
                return Err(io::Error::other("it is read only"));
            }
            file.set_permissions(old.permissions())?;
        }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        // An editor does not wait for this.
        if text_of(path)? != old {
            return Err(io::Error::other("it changed just now. Try again"));
        }
        fs::rename(&new, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

/// A file that is not there is an empty one.
fn text_of(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        text => text,
    }
}

/// Variables by their names. Kea does not know what they are for.
type Table = BTreeMap<String, Variable>;

#[derive(Clone, Deserialize)]
#[serde(
    untagged,
    expecting = "a variable is a text, or { add = \"a folder\" }"
)]
enum Variable {
    Is(String),
    Adds(Adds),
}

/// One more entry at the end of a list with `:`, such as `PATH`. Not a struct: that could also be a list.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Adds {
    Add(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    addresses: Vec<String>,
    kea: Option<String>,
    profile: Option<String>,
    /// `false`: the server here does not stay connected to it.
    connect: Option<bool>,
}

/// Every machine of the settings, by its name. An error is for a person, and names the file.
pub fn machines(profile: &Profile) -> Result<Vec<Machine>, String> {
    let known = profile.folder()?.join("machines");
    of_file(profile, |text| read(text, profile, &known))
}

/// An error names the file.
fn of_file<T>(
    profile: &Profile,
    read: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, String> {
    let path = profile.settings()?;
    let text = text_of(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    read(&text).map_err(|why| format!("{}: {why}", path.display()))
}

/// What a caller of another machine may do here: all, or less where `[allow]` says so.
pub struct Allows {
    profile: Profile,
    /// The last good ones. `None`: the file could never be read.
    good: Mutex<Option<BTreeMap<String, Level>>>,
}

impl Allows {
    pub fn new(profile: Profile) -> Allows {
        let good = Mutex::default();
        let allows = Allows { profile, good };
        // So that there are good ones when the file breaks before the first call.
        let _ = allows.of(None);
        allows
    }

    /// Reads the file each time, so a change counts at once. A file that is wrong changes nothing.
    pub fn level(&self, machine: &MachineId) -> Result<Level, String> {
        self.of(Some(machine))
    }

    fn of(&self, machine: Option<&MachineId>) -> Result<Level, String> {
        let mut good = self.good.lock().unwrap_or_else(PoisonError::into_inner);
        let wrong = match of_file(&self.profile, parse) {
            Ok(settings) => {
                *good = Some(settings.allow);
                None
            }
            Err(why) => Some(why),
        };
        match (&*good, wrong) {
            (None, Some(why)) => Err(why),
            (allow, _) => {
                let id = machine.map(|machine| String::from(machine.clone()));
                let level = id.and_then(|id| allow.as_ref()?.get(&id).copied());
                Ok(level.unwrap_or_default())
            }
        }
    }
}

/// The machine of the settings that was met as this Kea: what `--on` takes to reach it.
pub fn name_of(profile: &Profile, id: &MachineId) -> Option<String> {
    let mut all = machines(profile).unwrap_or_default().into_iter();
    let met = all.find(|machine| machine.identity().is_ok_and(|met| met.as_ref() == Some(id)));
    met.map(|machine| machine.name)
}

/// What the person wants in the environment of every pane, from `[env]`.
pub struct Variables {
    profile: Profile,
    /// The last good ones.
    good: Mutex<Table>,
}

impl Variables {
    pub fn new(profile: Profile) -> Variables {
        let good = Mutex::default();
        Variables { profile, good }
    }

    /// Reads the file each time, so a change applies to the next program. When it is wrong, the last good
    /// variables stay, and the text says why.
    pub fn add_to(&self, base: &Environment) -> (Environment, Option<String>) {
        let mut good = self.good.lock().unwrap_or_else(PoisonError::into_inner);
        let wrong = match of_file(&self.profile, table) {
            Ok(table) => {
                *good = table;
                None
            }
            Err(why) => Some(format!(
                "every pane keeps the last good variables that this server read, or has none: {why}"
            )),
        };
        (added(base, &good), wrong)
    }
}

/// An error has the line and what belongs there, and never what is there: a variable can be a secret.
/// `toml` shows the whole line, and `serde` a value of a wrong type.
fn parse(text: &str) -> Result<Settings, String> {
    toml::from_str(text).map_err(|e: toml::de::Error| {
        let before = e.span().and_then(|span| text.get(..span.start));
        let line = before.map(|before| format!("line {}: ", before.matches('\n').count() + 1));
        let why = match e.message() {
            why if why.starts_with("invalid type") || why.starts_with("invalid value") => {
                let expected = why.rsplit_once(", expected ").map(|(_, what)| what);
                // The words of `serde` for a number and a table are those of Rust.
                let expected = match expected {
                    Some("f64") => "a number",
                    Some(what) if what.starts_with("struct ") => "a table",
                    Some(what) => what,
                    None => "something else",
                };
                format!("expected {expected}")
            }
            // One of several words.
            "wanted string or table" => "expected a string".to_owned(),
            why => why.to_owned(),
        };
        line.unwrap_or_default() + &why
    })
}

fn table(text: &str) -> Result<Table, String> {
    let Settings { env, .. } = parse(text)?;
    for (name, variable) in &env {
        let (Variable::Is(value) | Variable::Adds(Adds::Add(value))) = variable;
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(format!("env.{name:?}: no program can have such a variable"));
        }
    }
    Ok(env)
}

fn added(base: &Environment, table: &Table) -> Environment {
    let mut all = base.0.clone();
    for (name, variable) in table {
        let is_it = |has: &Text| matches!(has, Text::Utf8(has) if has == name);
        let old = all.iter().position(|(has, _)| is_it(has));
        let old = old.map(|at| OsString::from(all.remove(at).1));
        let value = match (variable, old.filter(|old| !old.is_empty())) {
            (Variable::Adds(Adds::Add(add)), Some(mut list)) => {
                list.push(":");
                list.push(add);
                list
            }
            (Variable::Is(value) | Variable::Adds(Adds::Add(value)), _) => value.into(),
        };
        all.push((Text::Utf8(name.clone()), value.into()));
    }
    Environment(all)
}

/// A machine that is not in the settings: its name goes to `ssh` as the one address, so any name
/// that works with `ssh` works here. `None`: it is no such name.
pub fn by_ssh_name(profile: &Profile, name: &str) -> Result<Option<Machine>, String> {
    // It also becomes the name of a file.
    if check_address(name).is_err() || name.contains('/') || name.starts_with('.') {
        return Ok(None);
    }
    let addresses = vec![name.to_owned()];
    Ok(Some(Machine {
        addresses,
        ..by_name(profile, name, name)?
    }))
}

/// One without an address. `file`: of what is remembered of it.
pub fn by_name(profile: &Profile, name: &str, file: &str) -> Result<Machine, String> {
    Ok(Machine {
        known: profile.folder()?.join("machines").join(file),
        name: name.to_owned(),
        addresses: Vec::new(),
        kea: None,
        profile: profile.clone(),
        from: From::Name,
        caller: None,
        connects: false,
        through: None,
        agent: None,
        hurry: Default::default(),
    })
}

fn read(text: &str, profile: &Profile, known: &Path) -> Result<Vec<Machine>, String> {
    let settings = parse(text)?;
    let machine = |(name, entry): (String, Entry)| {
        let wrong = |key: &str, why: &str| Err(format!("machines.{name}{key}: {why}"));
        if let Err(why) = check_name(&name) {
            return wrong("", why);
        }
        let Entry {
            addresses,
            kea,
            profile: theirs,
            connect,
        } = entry;
        if addresses.is_empty() {
            return wrong(".addresses", "it needs at least one address");
        }
        for address in &addresses {
            if let Err(why) = check_address(address) {
                return wrong(".addresses", &format!("{address:?} {why}"));
            }
        }
        if let Some(kea) = &kea
            && !is_program(kea)
        {
            let why =
                "it must begin with '/' or '~/', and have only letters, digits, and . _ - + @ /";
            return wrong(".kea", why);
        }
        let theirs = match theirs {
            Some(name) => match Profile::named(&name) {
                Ok(profile) => profile,
                Err(why) => return wrong(".profile", &why),
            },
            None => profile.clone(),
        };
        Ok(Machine {
            known: known.join(&name),
            name,
            addresses,
            kea,
            profile: theirs,
            from: From::Settings {
                // Beside the folder of the known ones.
                server: known.with_file_name("socket"),
            },
            caller: None,
            connects: connect.unwrap_or(true),
            through: None,
            agent: None,
            hurry: Default::default(),
        })
    };
    settings.machines.into_iter().map(machine).collect()
}

/// It becomes the name of a file.
pub(crate) fn check_name(name: &str) -> Result<(), &'static str> {
    let fine = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    match !name.is_empty() && !name.starts_with('-') && name.bytes().all(fine) {
        true => Ok(()),
        false => Err("a name has only letters, digits, '-', and '_', and does not begin with '-'"),
    }
}

/// `ssh` gets it as an argument, and can put its parts into a `ProxyCommand`, which a shell reads.
/// So it can be no option, and it has no character that means something to a shell.
fn check_address(address: &str) -> Result<(), &'static str> {
    let (is_url, rest) = match address.strip_prefix("ssh://") {
        Some(rest) => (true, rest),
        None => (false, address),
    };
    let fine = |b: u8| b.is_ascii_alphanumeric() || b"._-@:[]".contains(&b);
    if rest.is_empty() || !rest.bytes().all(fine) {
        return Err(
            "is no address for ssh: a host, 'user@host', or 'ssh://user@host:port'. \
                    What needs more belongs in ~/.ssh/config, under a name of its own",
        );
    }
    let mut parts = rest.split('@');
    if parts.clone().count() > 2 || parts.any(|part| part.is_empty() || part.starts_with('-')) {
        return Err("has an empty part, or one that begins with '-'");
    }
    // `fe80::1` is a host.
    if !is_url && rest.bytes().filter(|b| *b == b':').count() == 1 {
        return Err("has a port: write it as 'ssh://user@host:port'");
    }
    Ok(())
}

/// Any shell takes such a path as it is, so nobody has to quote it.
fn is_program(path: &str) -> bool {
    let fine = |b: u8| b.is_ascii_alphanumeric() || b"._-+@/".contains(&b);
    let rest = path.strip_prefix('~').unwrap_or(path);
    rest.starts_with('/') && rest.bytes().all(fine)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Vec<Machine>, String> {
        super::read(text, &Profile::named("dev").unwrap(), Path::new("/k"))
    }

    #[test]
    fn what_makes_no_sense_is_an_error_that_names_it() {
        for (text, names) in [
            ("[machine.pc]\naddresses = ['a']", "machine"),
            ("[machines.pc]\naddresses = ['a']\nport = 22", "port"),
            ("[machines.pc]\naddresses = 'a'", "line 2: expected a seq"),
            ("[machines.pc]\naddresses = [1]", "line 2: expected a str"),
            ("[machines.pc]\nkea = '/kea'", "addresses"),
            ("[machines.pc]\naddresses = []", "machines.pc.addresses"),
            ("[machines.-pc]\naddresses = ['a']", "machines.-pc"),
            ("[machines.'../pc']\naddresses = ['a']", "machines.../pc"),
            (
                "[machines.pc]\naddresses = ['a']\nkea = 'kea'",
                "machines.pc.kea",
            ),
            (
                "[machines.pc]\naddresses = ['a']\nkea = '/a;b'",
                "machines.pc.kea",
            ),
            (
                "[machines.pc]\naddresses = ['a']\nprofile = '../x'",
                "machines.pc.profile",
            ),
        ] {
            let why = read(text).err().unwrap_or_else(|| panic!("{text}"));
            assert!(why.contains(names), "{text}: {why}");
        }
    }

    #[test]
    fn the_settings_of_the_window_are_checked_and_an_error_says_what_can_be_there() {
        let read = |text: &str| Settings::read(text, &Profile::named("dev").unwrap());
        for (text, says) in [
            (
                "\n[font]\nsize = 100",
                "line 3: font.size must be a number from 6 to 72",
            ),
            (
                "line_height = nan",
                "line 1: line_height must be a number from 1 to 3",
            ),
            ("font.family = ' '", "line 1: font.family must be a font"),
            (
                "[cursor]\nstyle = 'round'",
                "line 2: unknown variant `round`, expected one of `solid`",
            ),
            ("[cursor]\nblink = 1", "line 2: expected a boolean"),
            ("[cursor]\nstyle = 1", "line 2: expected a string"),
            ("line_height = '2'", "line 1: expected a number"),
            ("font = 14", "line 1: expected a table"),
            (
                "[orchestrator]\nrefresh_at = 4",
                "line 2: orchestrator.refresh_at must be a number from 5 to 95, or \"off\"",
            ),
            (
                "[orchestrator]\nrefresh_at = 'never'",
                "line 2: orchestrator.refresh_at must be a number from 5 to 95, or \"off\"",
            ),
            (
                "ui_font.size = 19",
                "line 1: ui_font.size must be a number from 6 to 18",
            ),
            ("[font]\nsise = 14", "line 2: unknown field `sise`"),
            ("[machines.pc]\naddresses = []", "machines.pc.addresses"),
        ] {
            let why = read(text).err().unwrap_or_else(|| panic!("{text}"));
            assert!(why.starts_with(says), "{text}: {why}");
        }
        let off = Setting::named("orchestrator.refresh_at")
            .unwrap()
            .put("", "off");
        assert_eq!(off.unwrap(), "[orchestrator]\nrefresh_at = \"off\"\n");
        // A model that is gone is no fault of the file.
        let gone = "[new_project]\nagent = 'gone'\nclaude_model = 'gone'\npi_model = ''";
        assert_eq!(read(gone).unwrap().new_project.claude_model, "gone");
        let settings = read("[font]\nsize = 16\n[env]\nKEY = 'xyzzy'").unwrap();
        assert_eq!((settings.font.size, settings.font.weight), (16.0, 400.0));
        assert!(!serde_json::to_string(&settings).unwrap().contains("xyzzy"));
    }

    #[test]
    fn every_setting_is_in_the_list_and_takes_its_default() {
        let all = serde_json::to_value(Settings::default()).unwrap();
        let names = all
            .as_object()
            .unwrap()
            .iter()
            .flat_map(|(name, value)| match value {
                serde_json::Value::Object(table) => {
                    table.keys().map(|key| format!("{name}.{key}")).collect()
                }
                _ => vec![name.clone()],
            });
        let mut names: Vec<_> = names.collect();
        let mut listed: Vec<_> = look::ALL.iter().map(|setting| setting.name).collect();
        names.sort();
        listed.sort();
        assert_eq!(names, listed);
        for setting in look::ALL {
            let words = match &setting.takes {
                look::Takes::One(names) | look::Takes::Last(names) if !names.is_empty() => {
                    names.iter().map(|name| (*name).to_owned()).collect()
                }
                _ => match setting.of(&Settings::default()) {
                    serde_json::Value::String(text) => vec![text],
                    value => vec![value.to_string()],
                },
            };
            for word in words {
                let text = setting.put("", &word).unwrap();
                let read = Settings::read(&text, &Profile::named("dev").unwrap());
                assert!(read.is_ok(), "{text}: {:?}", read.err());
            }
        }
    }

    #[test]
    fn the_documented_file_has_every_default() {
        let docs = include_str!("../../../docs/settings.md");
        let file = docs.split("```toml\n").nth(1).unwrap();
        let file = file.split("```").next().unwrap();
        let read = Settings::read(file, &Profile::named("dev").unwrap()).unwrap();
        let json = |settings: &Settings| serde_json::to_value(settings).unwrap();
        assert_eq!(json(&read), json(&Settings::default()));
        let has = |s: &&look::Setting| {
            let key = s.name.rsplit('.').next().unwrap();
            file.contains(&format!("\n{key} = "))
        };
        assert_eq!(look::ALL.iter().filter(has).count(), look::ALL.len());
    }

    #[test]
    fn one_setting_changes_and_the_rest_of_the_file_stays() {
        let set = |text: &str, name: &str, word: &str| {
            Setting::named(name).unwrap().put(text, word).unwrap()
        };
        let mine = "# Mine.\n[env]\nKEY = 'a' # secret\n\n[font] # code\nsize = 16  # large\n";
        assert_eq!(set(mine, "font.size", "15.5"), mine.replace("16", "15.5"));
        assert_eq!(
            set(mine, "font.family", "Iosevka, \"X\""),
            mine.replace("# code\n", "# code\nfamily = \"Iosevka, \\\"X\\\"\"\n")
        );
        assert_eq!(
            set(mine, "cursor.blink", "true"),
            format!("{mine}\n[cursor]\nblink = true\n")
        );
        let first = set(mine, "line_height", "1.5");
        assert_eq!(first, format!("line_height = 1.5\n{mine}"));
        assert_eq!(
            set(&first, "current_line", "line"),
            format!("line_height = 1.5\ncurrent_line = \"line\"\n{mine}")
        );
        // The line ends of Windows, and the mark that some of its editors write first.
        assert_eq!(
            set("\u{feff}[font]\r\n", "font.size", "14"),
            "\u{feff}[font]\r\nsize = 14\r\n"
        );
        assert_eq!(
            set("\u{feff}[font]\r\n", "line_height", "1.5"),
            "\u{feff}line_height = 1.5\r\n[font]\r\n"
        );
        assert_eq!(set("[font]", "font.size", "14"), "[font]\nsize = 14\n");
        assert_eq!(set("", "font.size", "14"), "[font]\nsize = 14\n");
        for (name, word) in [
            ("font.size", "100"),
            ("font.size", "nan"),
            ("cursor.blink", "yes"),
            ("cursor.style", "round"),
            ("font.family", ""),
            ("new_project.agent", "codex"),
        ] {
            assert!(
                Setting::named(name).unwrap().put(mine, word).is_err(),
                "{word}"
            );
        }
    }

    #[test]
    fn a_change_in_the_window_only_keeps_the_machines_and_the_variables() {
        let text = "[env]\nKEY = 'a'\n[machines.pc]\naddresses = ['pc']\n";
        let mut settings = Settings::read(text, &Profile::named("dev").unwrap()).unwrap();
        let size = Setting::named("font.size").unwrap();
        settings.change(size, "20").unwrap();
        assert_eq!(settings.font.size, 20.0);
        assert!(settings.has_machines() && settings.env.contains_key("KEY"));
        assert!(settings.change(size, "100").is_err());
        assert_eq!(settings.font.size, 20.0);
    }

    #[test]
    fn an_error_names_the_line_and_never_shows_a_variable() {
        for wrong in [
            "[env]\nKEY = 'xyzzy",
            "[env]\nKEY = \"xyzzy",
            "[env]\nKEY = xyzzy",
            "[env]\nKEY = 7xyzzy",
            "[env]\nKEY = '\nxyzzy'",
            "[env]\nKEY = 'a'\nxyzzy",
            "[env]\nKEY = \"\"\"a\nxyzzy",
            "[env]\nKEY = 'xyzzy' xyzzy",
            "[env]\nKEY = \"xyzzy\\q\"",
            "[env]\nKEY = ['xyzzy']",
            "[env]\nKEY = { add = 'xyzzy', more = 'xyzzy' }",
            "[env]\nKEY = { put = 'xyzzy' }",
            "[env]\nKEY = { add = ['xyzzy'] }",
            "[env]\nKEY = 'xyzzy'\nKEY = 'xyzzy'",
            "# A table.\nenv = 'xyzzy, expected xyzzy'",
            "[machines.pc]\naddresses = 'xyzzy'",
        ] {
            for why in [table(wrong).err(), read(wrong).err()] {
                let why = why.unwrap_or_else(|| panic!("{wrong}"));
                assert!(why.contains("line ") && !why.contains("xyzzy"), "{why}");
            }
        }
    }

    #[test]
    fn an_address_is_never_an_option_or_a_command() {
        let read = |address: &str| read(&format!("[machines.pc]\naddresses = [{address:?}]"));
        for address in [
            "pc",
            "me@pc.lan",
            "ssh://me@pc:2222",
            "192.168.1.2",
            "fe80::1",
        ] {
            assert!(read(address).is_ok(), "{address}");
        }
        for address in [
            "",
            "-oProxyCommand=id",
            "-pc",
            "me@-pc",
            "-me@pc",
            "ssh://-pc",
            "ssh://%2dpc",
            "ssh://",
            "pc -oProxyCommand=id",
            "pc;id",
            "$(id)",
            "`id`",
            "pc\n",
            "a@b@c",
            "pc:22",
            "pc/x",
        ] {
            assert!(read(address).is_err(), "{address:?}");
        }
    }
}
