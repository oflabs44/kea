//! What `plugin.json` says, and the check of it.

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::ops::RangeInclusive;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kea_protocol::client::{Command, Field, Kind};
use kea_protocol::rpc::Reason;
use kea_protocol::state::{PAGE_ICONS, PluginPage};
use kea_protocol::text::Text;
use serde::Deserialize;
use serde_json::Value;

use super::aside;
use super::needs::Needs;
use crate::commands;
use crate::core::Core;
use crate::model::{Refusal, refuse};
use crate::registry::{Object, nothing_left};

const MOST_ARGUMENTS: usize = 64 << 10;
const MOST_MANIFEST: u64 = 64 << 10;

const MOST_HELP: usize = 4 << 10;

/// How often a view can be fresh, in seconds.
const EVERY: RangeInclusive<u64> = 10..=86_400;

/// Of a page, in characters. It stands over its icon and in its head.
const LONGEST_TITLE: usize = 30;

const VIEW: &str = "view.tsx";
const MOST_VIEW: u64 = 128 << 10;
const MOST_PICTURE: u64 = 2 << 20;

/// What the program `kea` does itself, without the server.
const OF_THE_PROGRAM: [&str; 10] = [
    "app", "attach", "connect", "events", "guide", "help", "machine", "serve", "settings", "theme",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub about: String,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    network: bool,
    #[serde(default)]
    run: Vec<String>,
    claude: Option<String>,
    /// Always [`VIEW`], as the code of the commands is always in `background.ts`.
    view: Option<String>,
    /// The view is a page of the window too.
    page: Option<Page>,
    /// What keeps the view up to date while somebody looks at it.
    pub fresh: Option<Fresh>,
    /// What is in that file.
    #[serde(skip)]
    pub code: Option<Arc<str>>,
    commands: Vec<Does>,
}

impl Manifest {
    pub fn needs(&self) -> Needs {
        Needs {
            network: self.network,
            run: self.run.clone(),
            claude: self.claude.clone(),
        }
    }

    pub fn page(&self) -> Option<PluginPage> {
        let Page { title, icon } = self.page.as_ref()?;
        let usual = || PAGE_ICONS[PAGE_ICONS.len() - 1].to_owned();
        Some(PluginPage {
            title: title.clone(),
            icon: icon.clone().unwrap_or_else(usual),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    title: String,
    icon: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fresh {
    pub command: String,
    /// In seconds.
    pub every: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Does {
    name: String,
    about: String,
    #[serde(default)]
    changes: bool,
    #[serde(default)]
    args: Vec<Takes>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Takes {
    name: String,
    about: String,
    #[serde(rename = "type", with = "Type")]
    kind: Kind,
    #[serde(default)]
    optional: bool,
}

/// What an argument can be.
#[derive(Deserialize)]
#[serde(remote = "Kind", rename_all = "snake_case")]
enum Type {
    Text,
    Number,
    Flag,
}

fn is_word(word: &str, also: char) -> bool {
    word.len() <= 32
        && word.starts_with(|c: char| c.is_ascii_lowercase())
        && (word.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == also)
}

/// Kea's own names win, also those of a later Kea: then the plugin is broken and says why.
pub fn can_be_called(name: &str) -> Result<(), String> {
    if !is_word(name, '-') {
        return Err("a plugin has a name of 1 to 32 small letters, digits, and '-'".to_owned());
    }
    let is_own = |command: &Command| {
        command.name.split('.').next() == Some(name) || command.short.as_deref() == Some(name)
    };
    match OF_THE_PROGRAM.contains(&name) || commands::all().list().iter().any(is_own) {
        true => Err(format!(
            "'{name}' is a command of Kea itself. Take another name"
        )),
        false => Ok(()),
    }
}

/// Reads and checks the manifest. Gives the real folder.
pub async fn read(core: &Core, folder: Text) -> Result<(Text, Manifest), String> {
    let (home, state) = (core.home.clone(), core.starter.folder.clone());
    let read = move || {
        let folder = PathBuf::from(std::ffi::OsString::from(folder));
        let real = fs::canonicalize(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        // It can read all that is in its folder, and reach a socket there.
        let has = |path: &Path| (path.canonicalize()).is_ok_and(|path| path.starts_with(&real));
        if has(&home) || has(&state) {
            let why = "a plugin needs a folder of its own, and this one has your other files";
            return Err(why.to_owned());
        }
        let text = read_file(&real, "plugin.json", MOST_MANIFEST)?;
        let mut manifest: Manifest =
            serde_json::from_slice(&text).map_err(|e| format!("plugin.json: {e}"))?;
        check(&manifest).map_err(|why| format!("plugin.json: {why}"))?;
        if let Some(claude) = &manifest.claude {
            let inside = real.join(claude).canonicalize();
            if !inside.is_ok_and(|inside| inside.starts_with(&real) && inside.is_dir()) {
                return Err("plugin.json: 'claude' is a folder in that of the plugin".to_owned());
            }
            // The variable that names it to Claude Code is a list with a `:` between two.
            if real.join(claude).to_string_lossy().contains(':') {
                return Err("a folder with a mod for Claude Code has no ':' in its path".to_owned());
            }
        }
        if manifest.view.is_some() {
            let code = read_file(&real, VIEW, MOST_VIEW + 1)?;
            if code.len() as u64 > MOST_VIEW {
                return Err(format!("{VIEW} is longer than 128 KB"));
            }
            let code = String::from_utf8(code).map_err(|_| format!("{VIEW} is no UTF-8 text"))?;
            manifest.code = Some(code.into());
        }
        Ok((real.into_os_string().into(), manifest))
    };
    aside(read).await
}

/// A PNG or a JPEG in the folder of a plugin. `folder`: the real one.
pub fn read_picture(folder: &Path, name: &str) -> Result<Vec<u8>, String> {
    let real = (folder.join(name).canonicalize()).map_err(|e| format!("{name}: {e}"))?;
    // Also what a link names must be inside.
    let Ok(inside) = real.strip_prefix(folder) else {
        return Err(format!("{name} is not in the folder of the plugin"));
    };
    let bytes = read_file(folder, &inside.to_string_lossy(), MOST_PICTURE + 1)?;
    if bytes.len() as u64 > MOST_PICTURE {
        return Err(format!("{name} is larger than 2 MB"));
    }
    let is_picture = [&b"\x89PNG\r\n\x1a\n"[..], b"\xff\xd8\xff"];
    match is_picture.iter().any(|begin| bytes.starts_with(begin)) {
        true => Ok(bytes),
        false => Err(format!("{name} is no PNG and no JPEG")),
    }
}

fn read_file(folder: &Path, name: &str, most: u64) -> Result<Vec<u8>, String> {
    let bad = |e: io::Error| format!("{name}: {e}");
    // A pipe would keep the server waiting, and a link could show a file from outside.
    let file = (OpenOptions::new().read(true))
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(folder.join(name))
        .map_err(bad)?;
    let mut text = Vec::new();
    (file.take(most).read_to_end(&mut text)).map_err(bad)?;
    Ok(text)
}

fn check(manifest: &Manifest) -> Result<(), String> {
    can_be_called(&manifest.name)?;
    manifest.needs().check()?;
    if manifest.view.as_ref().is_some_and(|view| view != VIEW) {
        return Err(format!(
            "'view' is always \"{VIEW}\", a file beside plugin.json"
        ));
    }
    if let Some(Page { title, icon }) = &manifest.page {
        if manifest.view.is_none() {
            return Err(format!(
                "a 'page' shows the view, so it needs \"view\": \"{VIEW}\""
            ));
        }
        let length = title.chars().count();
        if title.trim().is_empty() || length > LONGEST_TITLE || title.contains(char::is_control) {
            return Err(format!(
                "the 'title' of a page is one line of 1 to {LONGEST_TITLE} characters"
            ));
        }
        if let Some(icon) = icon
            .as_ref()
            .filter(|icon| !PAGE_ICONS.contains(&&icon[..]))
        {
            let all = PAGE_ICONS.join(", ");
            return Err(format!(
                "there is no icon {icon:?} for a page. There are: {all}"
            ));
        }
    }
    if let Some(Fresh { command, every }) = &manifest.fresh {
        if manifest.view.is_none() {
            return Err(format!(
                "'fresh' is for a view, so it needs \"view\": \"{VIEW}\""
            ));
        }
        if !EVERY.contains(every) {
            let (least, most) = EVERY.into_inner();
            return Err(format!(
                "the 'every' of 'fresh' is {least} to {most} seconds"
            ));
        }
        // Nobody presses anything for it.
        let runs_alone = |does: &Does| {
            !does.changes
                && does
                    .args
                    .iter()
                    .all(|arg| arg.optional || arg.kind == Kind::Flag)
        };
        let mut commands = manifest.commands.iter();
        if !commands.any(|does| does.name == *command && runs_alone(does)) {
            return Err(format!(
                "'fresh' needs a command of this plugin that takes no argument and has no \"changes\", and {command:?} is none"
            ));
        }
    }
    let is_text = |c: char| c == '\n' || !c.is_control();
    if manifest.help.len() > MOST_HELP || !manifest.help.chars().all(is_text) {
        return Err("'help' is plain text of at most 4 KiB".to_owned());
    }
    let mut names = Vec::new();
    let mut abouts = vec![&manifest.about];
    for command in &manifest.commands {
        names.push((String::new(), &command.name));
        abouts.push(&command.about);
        for arg in &command.args {
            names.push((format!("{}.", command.name), &arg.name));
            abouts.push(&arg.about);
        }
    }
    if names.is_empty() {
        return Err("it has no command".to_owned());
    }
    if let Some((_, name)) = names.iter().find(|(_, name)| !is_word(name, '_')) {
        let rule = "1 to 32 small letters, digits, and '_'";
        return Err(format!("{name:?} is not a name: {rule}"));
    }
    let of_kea = ["help", "json", "on", "profile"];
    if let Some((_, name)) =
        (names.iter()).find(|(of, name)| !of.is_empty() && of_kea.contains(&&***name))
    {
        return Err(format!("each command has the option --{name} already"));
    }
    names.sort();
    if let Some(twice) = names.windows(2).find(|two| two[0] == two[1]) {
        return Err(format!("'{}' is there twice", twice[0].1));
    }
    // The help and the guide have each in full, and agents read them.
    let is_good =
        |about: &&String| about.chars().count() <= 200 && !about.contains(char::is_control);
    match abouts.iter().all(is_good) {
        true => Ok(()),
        false => Err("an 'about' is one line of plain text, at most 200 characters".to_owned()),
    }
}

pub fn described(manifest: Manifest) -> Vec<Command> {
    let field = |arg: Takes| Field {
        name: arg.name,
        about: arg.about,
        // A flag that is not there is a no.
        optional: arg.optional || arg.kind == Kind::Flag,
        is_old: false,
        kind: arg.kind,
    };
    let result = Field {
        name: "text".to_owned(),
        about: "What the plugin answers".to_owned(),
        kind: Kind::Lines,
        optional: false,
        is_old: false,
    };
    let commands = manifest.commands.into_iter().map(|does| Command {
        name: format!("{}.{}", manifest.name, does.name),
        short: None,
        about: does.about,
        is_old: false,
        changes: does.changes,
        args: does.args.into_iter().map(field).collect(),
        result: vec![result.clone()],
    });
    commands.collect()
}

pub fn check_arguments(command: &Command, args: &Object) -> Result<(), Refusal> {
    let mut left = args.clone();
    for field in &command.args {
        let value = left.remove(&field.name);
        let fits = match (&field.kind, &value) {
            (_, None | Some(Value::Null)) => field.optional,
            (Kind::Number, Some(value)) => value.is_u64(),
            (Kind::Flag, Some(value)) => value.is_boolean(),
            (_, Some(value)) => value.is_string(),
        };
        if !fits {
            let why = format!("`{}` is missing or has a wrong value", field.name);
            return refuse(Reason::InvalidParams, why);
        }
    }
    nothing_left(&left, &command.args)?;
    match serde_json::to_vec(args).is_ok_and(|args| args.len() <= MOST_ARGUMENTS) {
        true => Ok(()),
        false => refuse(Reason::NoRoom, "a plugin takes at most 64 KB of arguments"),
    }
}
