//! `kea theme`: the colours of the window of this machine. It needs no server and no connection.

use std::ffi::OsString;
use std::path::Path;

use kea_client::look::Setting;
use kea_client::theme::{self, CONTRAST, Colours, LEAST};
use kea_client::{Profile, Settings};
use serde_json::json;

use crate::cli::{Failure, Side, clean, columns};

pub const HELP: &str = "\
The colours of the whole window: its parts, the code in editors, and terminals.

Usage: kea theme list
       kea theme set <name>
       kea theme print [name]
       kea theme check [name]

  list        Shows each theme, and the folder where yours are
  set         Changes to a theme, by 'theme' in 'settings.toml'. Its comments and
              all else in it stay as they are
  print       Prints a theme with all its colours, as a file to start from
  check       Shows the contrast of each text on each ground where it stands, the
              worst one first, and how well one sees what is chosen or under the mouse.
              It names each colour that Kea does not know. It ends with exit code 1
              when a person cannot read a text

Without a name, it is the theme of the settings.

A theme is a file: '<name>.toml' in 'themes', beside 'settings.toml'. Three colours
are enough, and Kea makes the others from them:

  surface = \"#1b1f18\"     # behind everything
  ink = \"#e8e9e0\"         # text
  active = \"#a1b473\"      # the line around the active pane, and keys

It can have any other line that 'kea theme print' shows, also '[code]' and
'[terminal]'. With 'from = \"kea-dark\"', it starts from all colours of that theme.
It is light when its ground is lighter than its text. Each open window has a
change about a second after you save the file. A wrong file changes nothing, and
the window says why. A colour that Kea does not know is left out.

A window has the theme of the machine that it is on. So in a pane of another
machine, this does not change the window that shows the pane.

Options:
  --json            Print the result, or the error, as JSON
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help
";

pub enum Wanted {
    List,
    Set(String),
    Print(Option<String>),
    Check(Option<String>),
}

impl Wanted {
    /// The words after `theme`.
    pub fn read(words: &[OsString]) -> Result<Wanted, String> {
        let words: Vec<_> = words.iter().map(|word| word.to_string_lossy()).collect();
        let words: Vec<_> = words.iter().map(|word| &**word).collect();
        match words[..] {
            ["list"] => Ok(Wanted::List),
            ["set", name] => Ok(Wanted::Set(name.to_owned())),
            ["print"] => Ok(Wanted::Print(None)),
            ["print", name] => Ok(Wanted::Print(Some(name.to_owned()))),
            ["check"] => Ok(Wanted::Check(None)),
            ["check", name] => Ok(Wanted::Check(Some(name.to_owned()))),
            _ => Err(
                "Usage: kea theme list, kea theme set <name>, kea theme print [name], or \
                 kea theme check [name]"
                    .to_owned(),
            ),
        }
    }
}

/// The text, and the exit code.
pub fn run(profile: &Profile, wanted: &Wanted, json: bool) -> Result<(String, u8), Failure> {
    let folder = profile.themes().map_err(Failure::Other)?;
    let in_use = || Settings::of(profile).map(|settings| settings.theme);
    let named = |name: &Option<String>| -> Result<(String, Colours, Vec<String>), Failure> {
        let name = name.clone().map_or_else(in_use, Ok);
        let name = name.map_err(Failure::Other)?;
        let read = theme::read(&folder, &name);
        Ok((name, read.colours.map_err(Failure::Other)?, read.unknown))
    };
    match wanted {
        Wanted::List => Ok((list(&folder, &in_use().map_err(Failure::Other)?, json), 0)),
        Wanted::Set(name) => {
            let (name, colours, unknown) = named(&Some(name.clone()))?;
            let setting = Setting::named("theme").expect("it is in the list of the settings");
            Settings::set(profile, setting, &name).map_err(Failure::Other)?;
            let bad = colours
                .check()
                .into_iter()
                .filter(|seen| seen.contrast < LEAST)
                .count();
            if json {
                return Ok((
                    format!(
                        "{}\n",
                        json!({ "theme": name, "unreadable": bad, "unknown": unknown })
                    ),
                    0,
                ));
            }
            let mut text = format!(
                "The theme is '{name}'. Each open window of this machine has it in about a second. \
                 A window on another machine that shows a pane of this one does not: it has the \
                 theme of its own machine, so set it there.\n"
            );
            text += &not_known(&unknown);
            if bad > 0 {
                text +=
                    &format!("A person cannot read some of its text: 'kea theme check {name}'\n");
            }
            Ok((text, 0))
        }
        Wanted::Print(name) => {
            let (name, colours, _) = named(name)?;
            Ok((
                match json {
                    true => format!("{}\n", json!({ "theme": name, "file": colours.file() })),
                    false => colours.file(),
                },
                0,
            ))
        }
        Wanted::Check(name) => {
            let (name, colours, unknown) = named(name)?;
            Ok(check(&name, &colours, &unknown, json))
        }
    }
}

fn kind(colours: &Colours) -> &'static str {
    match colours.is_light() {
        true => "light",
        false => "dark",
    }
}

fn list(folder: &Path, in_use: &str, json: bool) -> String {
    let all = theme::names(folder).into_iter().map(|name| {
        let colours = theme::read(folder, &name).colours;
        let is_own = folder.join(format!("{name}.toml")).is_file();
        (name, is_own, colours)
    });
    if json {
        let all = all.map(|(name, is_own, colours)| {
            let kind = colours.as_ref().map(kind).ok();
            let wrong = colours.err();
            json!({ "name": name, "in_use": name == in_use, "yours": is_own, "kind": kind, "wrong": wrong })
        });
        let all: Vec<_> = all.collect();
        return format!("{}\n", json!({ "folder": folder, "themes": all }));
    }
    let mut rows = vec![["NAME", "KIND", "FROM", ""].map(str::to_owned)];
    rows.extend(all.map(|(name, is_own, colours)| {
        let from = if is_own { "you" } else { "Kea" };
        let (kind, says) = match &colours {
            Ok(colours) if name == in_use => (kind(colours), "in use".to_owned()),
            Ok(colours) => (kind(colours), String::new()),
            Err(why) => ("wrong", clean(why)),
        };
        [clean(&name), kind.to_owned(), from.to_owned(), says]
    }));
    let table = columns(&rows, [Side::Left; 4]);
    format!("{table}\nYours are in {}\n", folder.display())
}

/// A colour that Kea leaves out: a typing error, or one of a newer Kea.
fn not_known(unknown: &[String]) -> String {
    let lines = unknown
        .iter()
        .map(|why| format!("Left out: {}\n", clean(why)));
    lines.collect()
}

fn check(name: &str, colours: &Colours, unknown: &[String], json: bool) -> (String, u8) {
    let seen = colours.check();
    let layers = colours.grounds().layers();
    let bad = seen.iter().filter(|seen| seen.contrast < LEAST).count();
    let code = u8::from(bad > 0);
    if json {
        let all = json!({
            "theme": name, "kind": kind(colours), "unreadable": bad, "contrast": seen,
            "layers": layers, "unknown": unknown,
        });
        return (format!("{all}\n"), code);
    }
    let mut rows = vec![["CONTRAST", "TEXT", "ON", ""].map(str::to_owned)];
    rows.extend(seen.iter().map(|seen| {
        let says = match seen.contrast {
            c if c < LEAST => "a person cannot read it",
            c if c < CONTRAST => "weak",
            _ => "",
        };
        // Cut and not rounded, so that no 2.96 is a 3.0 that fails.
        let contrast = format!("{:.1}", (seen.contrast * 10.0).floor() / 10.0);
        [&contrast, seen.text, seen.on, says].map(str::to_owned)
    }));
    let table = columns(&rows, [Side::Right, Side::Left, Side::Left, Side::Left]);
    let mut rows = vec![["CONTRAST", "LAYER", "ON", ""].map(str::to_owned)];
    rows.extend(layers.iter().map(|layer| {
        let says = match layer.contrast < layer.least {
            true => "hard to see",
            false => "",
        };
        let contrast = format!("{:.2}", (layer.contrast * 100.0).floor() / 100.0);
        [&contrast, layer.layer, layer.on, says].map(str::to_owned)
    }));
    let layers = columns(&rows, [Side::Right, Side::Left, Side::Left, Side::Left]);
    let says = match bad {
        0 => format!("'{name}' is good: a person can read each text"),
        _ => format!("'{name}' is not good: a person cannot read {bad} of its texts"),
    };
    let unknown = not_known(unknown);
    let text = format!(
        "{table}\n{layers}\n{unknown}{says}. {CONTRAST} is easy to read, and {LEAST} is the least.\n"
    );
    (text, code)
}
