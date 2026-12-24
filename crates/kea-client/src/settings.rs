//! The settings file of a profile, as far as it is about other machines. The person writes it, so
//! everything in it is checked here, and nothing that makes no sense is skipped.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;

use crate::Profile;
use crate::machine::{From, Machine};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    machines: BTreeMap<String, Entry>,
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
    let path = profile.settings()?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let known = profile.folder()?.join("machines");
    read(&text, profile, &known).map_err(|why| format!("{}: {why}", path.display()))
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
    let settings: Settings = toml::from_str(text).map_err(|e| e.to_string())?;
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
            ("[machines.pc]\naddresses = 'a'", "addresses"),
            ("[machines.pc]\naddresses = [1]", "addresses"),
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
