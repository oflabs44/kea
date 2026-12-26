//! `kea machine`: the other machines of the settings. It needs no server and no connection.

use std::ffi::OsString;

use kea_client::{Machine, Profile};
use serde_json::{Value, json};

use crate::cli::{Failure, Side, clean, columns};

pub const HELP: &str = "\
The other machines that '--on' can name.

Usage: kea machine list
       kea machine forget <name>

They are in 'settings.toml', in '~/.config/kea-<profile>/', or the same in
$XDG_CONFIG_HOME:

  [machines.pc]
  addresses = [\"pc\", \"ssh://me@pc.example.org:2222\"]
  kea = \"/home/me/bin/kea\"
  profile = \"dev\"

  addresses   What 'ssh' takes, the best one first. Each next one is tried when
              the one before failed, or did not answer within a second. Keys, and
              all else that ssh needs, are in ~/.ssh/config
  kea         Where 'kea' is there. Without it: on the PATH, or in ~/.local/bin,
              ~/.cargo/bin, /opt/homebrew/bin, or /usr/local/bin
  profile     The profile there. Without it: the same as here

A program in a pane that uses '--on' may, on the other machine, see names and
status and send messages. The person allows more in the settings there, by the
ID that the refusal names: 'read' adds the screens of panes, 'control' all else.

  [allow]
  \"0123456789abcdef0123456789abcdef\" = \"read\"

A name that is not in the settings goes to 'ssh' as it is, so '--on' takes any
name that works with 'ssh'. 'forget' takes such a name too, and 'list' shows
only the machines of the settings.

The first connection remembers which Kea it met, and says so. Later, another one
is refused at every address before it is asked anything. A command that needs a
server can still start one there, when none ran.

  list        Shows the machines, their addresses, and which Kea each one is
  forget      Forgets which Kea a machine was, such as when it has a new one. The
              next connection remembers the one that it meets then

Options:
  --json            Print the result, or the error, as JSON
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help
";

pub enum Wanted {
    List,
    Forget(String),
}

impl Wanted {
    /// The words after `machine`.
    pub fn read(words: &[OsString]) -> Result<Wanted, String> {
        let usage = |why: String| {
            Err(format!(
                "{why}\nUsage: kea machine list, or kea machine forget <name>"
            ))
        };
        let texts: Vec<_> = words.iter().map(|word| word.to_string_lossy()).collect();
        let texts: Vec<_> = texts.iter().map(|text| &**text).collect();
        match texts[..] {
            ["list"] => Ok(Wanted::List),
            ["forget", name] => Ok(Wanted::Forget(name.to_owned())),
            [] => usage("a word is missing after 'machine'".to_owned()),
            ["forget"] => usage("<name> is missing".to_owned()),
            ["list", extra, ..] | ["forget", _, extra, ..] | [extra, ..] => {
                usage(format!("unknown argument '{extra}'"))
            }
        }
    }
}

pub fn run(profile: &Profile, wanted: &Wanted, json: bool) -> Result<String, Failure> {
    match wanted {
        Wanted::List => list(
            &Machine::all(profile).map_err(Failure::Other)?,
            profile,
            json,
        ),
        Wanted::Forget(name) => {
            let was = find(profile, name)?.forget().map_err(Failure::Other)?;
            let next = "The next connection remembers the one that it meets then.";
            Ok(match (json, was) {
                (true, was) => format!("{}\n", json!({ "forgot": was })),
                (false, Some(was)) => {
                    format!("Forgot that {name} is the Kea {}. {next}\n", clean(&was))
                }
                (false, None) => format!("Nothing was remembered of {name}. {next}\n"),
            })
        }
    }
}

/// The machine with this name: one of the settings, else one that `ssh` knows by this name.
pub fn find(profile: &Profile, name: &str) -> Result<Machine, Failure> {
    match Machine::named(profile, name).map_err(Failure::Other)? {
        Some(machine) => Ok(machine),
        None => Err(Failure::Usage(format!(
            "'{name}' is no machine of the settings, and no name that ssh takes: a host or \
             'user@host'. See 'kea machine --help'"
        ))),
    }
}

fn list(machines: &[Machine], profile: &Profile, json: bool) -> Result<String, Failure> {
    let mut rows = Vec::new();
    for machine in machines {
        let id = machine
            .identity()
            .map_err(Failure::Other)?
            .map(String::from);
        rows.push((machine.name(), machine.addresses(), id));
    }
    if json {
        let machines = rows.into_iter().map(|(name, addresses, id)| -> Value {
            json!({ "name": name, "addresses": addresses, "identity": id })
        });
        let machines: Vec<_> = machines.collect();
        return Ok(format!("{}\n", json!({ "machines": machines })));
    }
    if rows.is_empty() {
        let path = profile.settings().map_err(Failure::Other)?;
        let how = "See 'kea machine --help'";
        return Ok(format!("No machines are in {}. {how}.\n", path.display()));
    }
    let mut lines = vec![["NAME", "IDENTITY", "ADDRESSES"].map(str::to_owned)];
    lines.extend(rows.into_iter().map(|(name, addresses, id)| {
        let id = id.unwrap_or_else(|| "not met yet".to_owned());
        [name.to_owned(), id, addresses.join(", ")]
    }));
    Ok(columns(&lines, [Side::Left; 3]))
}
