//! `kea settings`: how the window of this machine looks and moves. It needs no server and no connection.

use std::ffi::OsString;
use std::io::Write;

use kea_client::look::{ALL, Setting, word};
use kea_client::{Profile, Settings};
use serde_json::json;

use crate::cli::{Failure, Side, columns};

pub const HELP: &str = "\
How the window of Kea looks and moves.

Usage: kea settings list
       kea settings get <name>
       kea settings set <name> <value>

They are in 'settings.toml', in '~/.config/kea-<profile>/', or the same in
$XDG_CONFIG_HOME. Always the file of the machine where you run this. A window
reads the file of the machine that it is on. So in a pane of another machine,
this is not the file of the window that shows the pane.

  list        Shows each setting, its value, its default, and what it can be
  get         Prints the value of one
  set         Writes one into the file. Its comments and all else in it stay as
              they are. An open window has the new value after a second. But
              'claude.link' counts from the next start of the server, and 'pi.link'
              from the next start of Pi

A name has a dot between its table and its key: 'kea settings set font.size 15'
writes 'size = 15' under '[font]'. The machines and the variables in the file
are not settings of the window, and do not show here. 'docs/settings.md' has a
whole file.

Options:
  --json            Print the result, or the error, as JSON
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help
";

const NOT_YET: &str = "A server that runs goes on as before until you restart it: 'kea server stop', then \
                       'kea server start'. Your programs go on";

const NOT_YET_PI: &str = "A Pi that runs goes on as before until you start it again";

pub enum Wanted {
    List,
    Get(&'static Setting),
    Set(&'static Setting, String),
}

impl Wanted {
    /// The words after `settings`.
    pub fn read(words: &[OsString]) -> Result<Wanted, String> {
        let words: Vec<_> = words.iter().map(|word| word.to_string_lossy()).collect();
        let words: Vec<_> = words.iter().map(|word| &**word).collect();
        let named = |name: &str| {
            let why = || format!("there is no setting '{name}'. See 'kea settings list'");
            Setting::named(name).ok_or_else(why)
        };
        match words[..] {
            ["list"] => Ok(Wanted::List),
            ["get", name] => Ok(Wanted::Get(named(name)?)),
            ["set", name, value] => Ok(Wanted::Set(named(name)?, value.to_owned())),
            _ => Err(
                "Usage: kea settings list, kea settings get <name>, or kea settings set <name> <value>"
                    .to_owned(),
            ),
        }
    }
}

pub fn run(profile: &Profile, wanted: &Wanted, json: bool) -> Result<String, Failure> {
    let read = || Settings::of(profile).map_err(Failure::Other);
    let one = |setting: &Setting| -> Result<String, Failure> {
        let value = setting.of(&read()?);
        Ok(match json {
            true => format!("{}\n", json!({ "name": setting.name, "value": value })),
            false => format!("{}\n", word(&value)),
        })
    };
    match wanted {
        Wanted::List => list(&read()?, profile, json),
        Wanted::Get(setting) => one(setting),
        Wanted::Set(setting, value) => {
            Settings::set(profile, setting, value).map_err(Failure::Other)?;
            if setting.from.is_some() && !json {
                // A person who switches it off must not think that nothing goes out any more.
                let not_yet = match setting.name {
                    "pi.link" => NOT_YET_PI,
                    _ => NOT_YET,
                };
                let _ = writeln!(std::io::stderr(), "{not_yet}");
            }
            one(setting)
        }
    }
}

fn list(settings: &Settings, profile: &Profile, json: bool) -> Result<String, Failure> {
    let file = profile.settings().map_err(Failure::Other)?;
    let default = Settings::default();
    let all = ALL.iter().map(|s| (s, s.of(settings), s.of(&default)));
    if json {
        let all = all.map(|(setting, value, default)| {
            json!({
                "name": setting.name,
                "group": setting.group,
                "title": setting.title,
                "value": value,
                "default": default,
                "takes": setting.takes.to_string(),
                "says": setting.says,
            })
        });
        let all: Vec<_> = all.collect();
        return Ok(format!("{}\n", json!({ "file": file, "settings": all })));
    }
    let mut rows = vec![["NAME", "VALUE", "DEFAULT", "CAN BE", "WHAT IT IS"].map(str::to_owned)];
    rows.extend(all.map(|(setting, value, default)| {
        [
            setting.name.to_owned(),
            word(&value),
            word(&default),
            setting.takes.to_string(),
            setting.says.to_owned(),
        ]
    }));
    let table = columns(&rows, [Side::Left; 5]);
    Ok(format!("{table}\nFrom {}\n", file.display()))
}
