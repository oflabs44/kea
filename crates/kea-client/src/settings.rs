//! The settings file of a profile: the other machines, and the variables for every pane. The person writes it, so
//! everything in it is checked here, and nothing that makes no sense is skipped.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use kea_protocol::text::{Environment, Text};
use serde::Deserialize;

use crate::Profile;
use crate::machine::{From, Machine};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    machines: BTreeMap<String, Entry>,
    #[serde(default)]
    env: Table,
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
}

/// Every machine of the settings, by its name. An error is for a person, and names the file.
pub fn machines(profile: &Profile) -> Result<Vec<Machine>, String> {
    let known = profile.folder()?.join("machines");
    of_file(profile, |text| read(text, profile, &known))
}

/// An error names the file. One that is not there is an empty one.
fn of_file<T>(
    profile: &Profile,
    read: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, String> {
    let path = profile.settings()?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    read(&text).map_err(|why| format!("{}: {why}", path.display()))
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
                format!("expected {}", expected.unwrap_or("something else"))
            }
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
    Ok(Some(Machine {
        known: profile.folder()?.join("machines").join(name),
        name: name.to_owned(),
        addresses: vec![name.to_owned()],
        kea: None,
        profile: profile.clone(),
        from: From::Name,
    }))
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
            from: From::Settings,
        })
    };
    settings.machines.into_iter().map(machine).collect()
}

/// It becomes the name of a file.
fn check_name(name: &str) -> Result<(), &'static str> {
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
