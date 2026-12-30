//! The plugins that somebody added, and only those. Each runs in a process of its own, in the sandbox of
//! [`cage`], and answers its commands there. The server believes nothing that comes out of it.

mod cage;
mod manifest;
mod needs;
mod node;
mod process;
pub mod view;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kea_protocol::client::{Command, Kind, Plugin as Shown, PluginState};
use kea_protocol::rpc::Reason;
use kea_protocol::state::{FooterWord, Level, PaneId, PluginPage, Project, ProjectId, Ring};
use kea_protocol::text::{Environment, Text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use self::manifest::{Fresh, Manifest, can_be_called, check_arguments, described, read};
use self::needs::Needs;
use self::node::Pin;
use self::process::{IS_OLD, Process};
use crate::core::Core;
use crate::file;
use crate::hears::Hears;
use crate::messages::Caller;
use crate::model::{ProjectRef, Refusal, refuse};
use crate::pick::harmless;
use crate::registry::{Answer, Argument, Fields, Lines, Object, Registry, fields};
use crate::{editor, environment, login, sys};

/// Each one takes about 30 MB.
const MOST_PLUGINS: usize = 32;
/// To read its files, so that a drive that is gone ends it too, and then the same again to start.
const STARTS_IN: Duration = Duration::from_secs(10);
const LATE: &str = "it was not ready after 10 seconds";

/// The added plugins by their names, in the folder of the profile.
const LIST: &str = "plugins.json";
type List = BTreeMap<String, Added>;
/// What the plugins keep, beside it: one file for each.
const KEPT: &str = "plugin-state";
const MOST_KEPT: usize = 64 << 10;
/// In the footer, in characters.
const LONGEST_WORD: usize = 30;
/// Over a ring: so many lines, each with so many characters. More would not fit above the foot of the sidebar.
const MOST_LINES: usize = 4;
const LONGEST_LINE: usize = 40;
/// The names between which one switches on a page, and the characters of each.
const MOST_ACCOUNTS: usize = 20;
const LONGEST_ACCOUNT: usize = 40;
const NO_NAMES: &str = "'accounts' takes at most 20 different names, each with 1 to 40 characters";
/// Windows hear of new words only so often, and then of the last ones.
const WORDS_EACH: Duration = Duration::from_secs(1);
/// A version that ran so long is started again when its process ends. One that ends sooner would only end again.
const RUNS_WELL: Duration = Duration::from_secs(60);
/// So long after the end of a program, a command that it sent just before still has the name of its plugin. Later, the
/// system can have given its number to another one.
const COUNTS_FOR: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize)]
struct Added {
    folder: Text,
    /// Of the last `add` or `load` that worked. Only these give it more.
    needs: Needs,
    /// Where it is off. No other project gets the number of one that is gone.
    off: Vec<ProjectId>,
}

struct Program {
    /// See [`sys::Process::started`].
    started: u64,
    plugin: String,
    /// `None`: it runs. Its group is killed when it ends.
    ended: Option<Instant>,
}

impl Program {
    fn counts(&self) -> bool {
        self.ended.is_none_or(|ended| ended.elapsed() < COUNTS_FOR)
    }
}

/// Of a program that runs for a plugin: it ended when this is dropped.
struct Running<'a> {
    all: &'a Plugins,
    process: u32,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut programs = (self.all.programs.lock()).unwrap_or_else(PoisonError::into_inner);
        if let Some(program) = programs.get_mut(&self.process) {
            program.ended = Some(Instant::now());
        }
    }
}

#[derive(Default)]
pub struct Plugins {
    all: watch::Sender<BTreeMap<String, Plugin>>,
    /// Held while the list on the disk changes.
    list: Arc<Mutex<()>>,
    /// Held while Kea gets Node.
    node: Arc<Mutex<()>>,
    turns: AtomicU64,
    /// The programs that run for plugins, or did a moment ago, by the process that leads the group.
    programs: std::sync::Mutex<BTreeMap<u32, Program>>,
    /// Whether the server knows the commands of all that it started with, or waited long enough.
    known: watch::Sender<bool>,
    /// What the windows show of the views, by the pane.
    shown: std::sync::Mutex<BTreeMap<PaneId, view::Shown>>,
}

struct Plugin {
    folder: Text,
    /// What it may do.
    needs: Needs,
    off: Vec<ProjectId>,
    /// These three are of the last manifest that was right.
    about: String,
    help: String,
    commands: Vec<Command>,
    /// Which load this is. What an older one still says does not count.
    turn: u64,
    /// It kept something so many times, on the disk or in memory.
    kept: u64,
    /// The names between which one switches on its page, the active one first.
    accounts: Vec<String>,
    /// What it keeps in memory only, as it gave it, of each of those and of none. It can be private: it never goes to
    /// the disk or to the account of Kea, and to another computer only for the page of that name in a window there. A
    /// line of a plugin has at most 1 MB, so each of them too.
    memory: BTreeMap<Option<String>, Arc<str>>,
    state: State,
    /// All that run, also an old one that ends its last calls. They end when this is dropped.
    versions: JoinSet<()>,
}

/// ```text
/// load:            Starting | Broken -> Starting,    Running | Swapping | LastGood -> Swapping
/// it starts:       Starting | Swapping -> Running
/// it does not:     Starting -> Broken,               Swapping -> LastGood
/// its process ends: Running | LastGood -> Broken,    Swapping -> Starting
/// ```
///
/// Kea itself does the `load` only when the server starts, and when a process ends that ran for [`RUNS_WELL`].
enum State {
    /// Nothing answers yet, and calls wait.
    Starting,
    Running(Version),
    /// A new version starts, and this one answers.
    Swapping(Version),
    /// The new version did not start, so this one goes on.
    LastGood(Version, String),
    Broken(String),
}

/// One that answers. When this is dropped, it ends the calls that it has, and then itself.
struct Version {
    /// The load that started it.
    turn: u64,
    since: Instant,
    calls: mpsc::UnboundedSender<Call>,
    by_itself: ByItself,
    /// What it says in the footer: for the machine, and for projects. The next version goes on with it.
    words: BTreeMap<Option<ProjectId>, FooterWord>,
    /// The code of its view.
    view: Option<Arc<str>>,
    /// Of that view.
    page: Option<PluginPage>,
    /// Of that view too.
    fresh: Option<Fresh>,
    /// Held while that command runs, for each account.
    refreshes: std::sync::Mutex<BTreeMap<Option<String>, Arc<Mutex<()>>>>,
}

/// What a version does outside of its calls, such as in `start`.
enum ByItself {
    Fine,
    /// The last error. It can go on after it.
    Failed(String),
}

impl State {
    fn answers(&self) -> Option<&Version> {
        match self {
            State::Running(version) | State::Swapping(version) | State::LastGood(version, _) => {
                Some(version)
            }
            State::Starting | State::Broken(_) => None,
        }
    }

    /// The version of this load, if it is the one that answers.
    fn version(&mut self, of: u64) -> Option<&mut Version> {
        match self {
            State::Running(version) | State::Swapping(version) | State::LastGood(version, _) => {
                (version.turn == of).then_some(version)
            }
            State::Starting | State::Broken(_) => None,
        }
    }

    fn load(self) -> State {
        match self {
            State::Running(version) | State::Swapping(version) | State::LastGood(version, _) => {
                State::Swapping(version)
            }
            State::Starting | State::Broken(_) => State::Starting,
        }
    }

    fn does_not_start(self, why: String) -> State {
        match self {
            State::Swapping(version) => State::LastGood(version, why),
            _ => State::Broken(why),
        }
    }

    fn ends(self, turn: u64, why: String) -> State {
        match self {
            // An older one, whose end changes nothing.
            state if state.answers().is_none_or(|version| version.turn != turn) => state,
            State::Swapping(_) => State::Starting,
            _ => State::Broken(why),
        }
    }
}

struct Call {
    /// Without the name of the plugin.
    command: String,
    args: Object,
    /// The pane that the caller is in.
    from: Option<PaneId>,
    /// The same, of a caller on another machine.
    far: Option<PaneId>,
    answer: oneshot::Sender<Result<String, Refusal>>,
}

fields! {
    struct Named {
        /// The name of the plugin
        name: String,
    }
    struct New {
        /// The name of the plugin
        name: String,
        /// Also with a view, which a pane shows with 'kea split --view'
        view: Option<bool>,
    }
    struct Add {
        /// The folder of the plugin, with its plugin.json. It stays where it is
        folder: Text,
    }
    struct Runs {
        /// The plugin that runs now
        name: String,
        /// Its folder
        folder: Text,
        /// What it may do outside its folder, by its plugin.json
        may: Vec<String>,
    }
    struct Switch {
        /// The name of the plugin
        name: String,
        /// The project, by its name or number
        project: ProjectRef,
    }
    struct Switched {
        /// The projects where the plugin is off now
        off: Vec<String>,
    }
    struct Help {
        /// What the plugin says about itself
        text: Lines,
    }
    struct Removed {
        /// The folder that it was in. Its files stay
        folder: Text,
    }
    struct Nothing {}
    struct Word {
        /// The words for the footer
        text: String,
        /// How much they matter
        level: Option<Level>,
        /// How much of the ring is full, from 0 to 1. Then the words show as a ring
        share: Option<Share>,
        /// The lines over the ring
        about: Option<String>,
    }
    struct Of {
        /// The project that the words are for, by its name or number
        project: ProjectRef,
    }
    struct All {
        /// Each plugin with its state: `starting`, `running`, `faulty` when its commands work but what it does by itself had an error, `last_good` when the newest version does not start and the one before goes on, or `broken`. The last three have the reason
        plugins: Vec<Shown>,
    }
}

pub fn add_to(all: &mut Registry) {
    all.add_work(
        "plugin.new",
        "Write a small plugin that works, as a start for your own, and add it. First read 'kea guide plugin'",
        new,
    );
    all.add_work(
        "plugin.add",
        "Add the plugin in a folder, and run it. It can do what its plugin.json asks for, and nothing else outside its folder",
        add,
    );
    all.add_work(
        "plugin.load",
        "Run a plugin again after a change, and allow what its plugin.json asks for now. The old version answers until the new one runs. When that does not start, the error has the file and the line, and the old one goes on",
        load_again,
    );
    all.add_work(
        "plugin.remove",
        "Stop a plugin, and forget it and what it kept with 'state'. Its files stay",
        remove,
    );
    all.add_work(
        "plugin.off",
        "Turn a plugin off in one project. A new one is on everywhere",
        |core, args| switch(core, args, false),
    );
    all.add_work(
        "plugin.on",
        "Turn a plugin on again in one project",
        |core, args| switch(core, args, true),
    );
    all.add_work(
        "plugin.help",
        "Show what a plugin says about itself. 'kea <plugin> --help' has its commands too",
        help,
    );
    all.add_work(
        "plugin.list",
        "Show the plugins, what each may do, and what is wrong with a broken one",
        list,
    );
    view::add_to(all);
}

// ---- Commands ----

async fn new(core: Arc<Core>, New { name, view }: New) -> Result<Answer<Runs>, Refusal> {
    can_be_called(&name).or_else(|why| refuse(Reason::InvalidParams, why))?;
    let around = core.settings.with_file_name("plugins");
    let folder = around.join(&name);
    let own = folder.clone();
    let write = move || {
        (DirBuilder::new().recursive(true).mode(0o700)).create(&around)?;
        fs::create_dir(&own)?;
        let mut manifest = include_str!("plugin/new/plugin.json").replace("NAME", &name);
        let mut code = include_str!("plugin/new/background.ts");
        if view == Some(true) {
            manifest = manifest.replacen(
                "  \"commands\"",
                "  \"view\": \"view.tsx\",\n  \"commands\"",
                1,
            );
            code = include_str!("plugin/new/background-with-view.ts");
            let view = include_str!("plugin/new/view.tsx").replace("NAME", &name);
            fs::write(own.join("view.tsx"), view)?;
        }
        fs::write(own.join("plugin.json"), manifest)?;
        fs::write(own.join("background.ts"), code)
    };
    let failed = |e: io::Error| format!("cannot make {}: {e}", folder.display());
    (aside(write).await).or_else(|e| refuse(Reason::System, failed(e)))?;
    let folder = folder.into_os_string().into();
    add(core, Add { folder }).await
}

async fn add(core: Arc<Core>, Add { folder }: Add) -> Result<Answer<Runs>, Refusal> {
    let read = in_time(read(&core, folder)).await;
    let (folder, Manifest { name, .. }) = read.or_else(|why| refuse(Reason::Plugin, why))?;
    let (own, added) = (name.clone(), folder.clone());
    change_list(&core, move |list| {
        if list.get(&name).is_some_and(|other| other.folder != folder) {
            let why = "another plugin has this name. 'kea plugin list' shows its folder";
            return refuse(Reason::NameTaken, why);
        }
        if list.len() >= MOST_PLUGINS && !list.contains_key(&name) {
            let why = format!("{MOST_PLUGINS} plugins are the most");
            return refuse(Reason::NoRoom, why);
        }
        // `load` writes what it needs.
        let (needs, off) = (Needs::default(), Vec::new());
        list.entry(name).or_insert(Added { folder, needs, off });
        Ok(())
    })
    .await?;
    load(&core, &own, added, None).await
}

async fn load_again(core: Arc<Core>, Named { name }: Named) -> Result<Answer<Runs>, Refusal> {
    let folder = (core.plugins.all.borrow().get(&name)).map(|plugin| plugin.folder.clone());
    match folder {
        Some(folder) => load(&core, &name, folder, None).await,
        None => refuse(Reason::Plugin, NOT_ADDED),
    }
}

const NOT_ADDED: &str = "no plugin with this name was added. 'kea plugin list' shows them all";

async fn remove(core: Arc<Core>, Named { name }: Named) -> Result<Answer<Removed>, Refusal> {
    let own = name.clone();
    let folder = change_list(&core, move |list| match list.remove(&own) {
        Some(Added { folder, .. }) => Ok(folder),
        // Such a name can also be a path, so nothing below may see it.
        None => refuse(Reason::Plugin, NOT_ADDED),
    });
    let folder = folder.await?;
    core.plugins.all.send_modify(|all| drop(all.remove(&name)));
    let kept = core.starter.folder.join(KEPT).join(format!("{name}.json"));
    // Only now, when nothing of it writes any more.
    change_list(&core, move |list| match list.contains_key(&name) {
        false => match fs::remove_file(kept) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                refuse(Reason::System, format!("cannot remove what it kept: {e}"))
            }
            _ => Ok(()),
        },
        true => Ok(()),
    })
    .await?;
    Ok(Removed { folder }.into())
}

async fn switch(
    core: Arc<Core>,
    Switch { name, project }: Switch,
    on: bool,
) -> Result<Answer<Switched>, Refusal> {
    let project = core.look(|model| (model.position(&project)).map(|at| model.projects[at].id))?;
    let own = name.clone();
    let off = change_list(&core, move |list| {
        let Some(added) = list.get_mut(&own) else {
            return refuse(Reason::Plugin, NOT_ADDED);
        };
        added.off.retain(|other| *other != project);
        if !on {
            added.off.push(project);
        }
        Ok(added.off.clone())
    })
    .await?;
    let names = names(&core, &off);
    core.plugins.all.send_modify(|all| {
        if let Some(plugin) = all.get_mut(&name) {
            plugin.off = off;
        }
    });
    Ok(Switched { off: names }.into())
}

/// For the list of all.
fn shortened(name: &str, mut may: Vec<String>) -> Vec<String> {
    const SHOWN: usize = 5;
    if may.len() > SHOWN {
        let more = may.split_off(SHOWN).len();
        may.push(format!("and {more} more: kea plugin help {name}"));
    }
    may
}

/// Without those that are gone.
fn names(core: &Core, projects: &[ProjectId]) -> Vec<String> {
    core.look(|model| {
        let all = model.projects.iter();
        let these =
            all.filter(|project| projects.contains(&project.id) && Hears::caller_of(project));
        these.map(|project| project.name.clone()).collect()
    })
}

async fn help(core: Arc<Core>, Named { name }: Named) -> Result<Answer<Help>, Refusal> {
    let all = core.plugins.all.borrow();
    let Some(plugin) = all.get(&name) else {
        return refuse(Reason::Plugin, NOT_ADDED);
    };
    let may = may(&plugin.needs).join("\n  ");
    let all = [
        plugin.about.clone(),
        plugin.help.clone(),
        format!("It may:\n  {may}"),
    ];
    let parts: Vec<_> = (all.iter().map(|part| part.trim()))
        .filter(|part| !part.is_empty())
        .collect();
    let text = Lines(parts.join("\n\n"));
    Ok(Help { text }.into())
}

async fn list(core: Arc<Core>, _: Nothing) -> Result<Answer<All>, Refusal> {
    // Only to say when it cannot be read.
    let folder = core.starter.folder.clone();
    let read = aside(move || read_list(&folder)).await;
    read.or_else(|e| refuse(Reason::System, e.to_string()))?;
    let node_comes = core.plugins.node.try_lock().is_err();
    let waits = node_comes.then(|| Pin::here().ok().map(|pin| pin.comes()));
    let waits = waits.flatten();
    let all = core.plugins.all.borrow();
    let plugins = all.iter().map(|(name, plugin)| Shown {
        name: name.clone(),
        folder: plugin.folder.clone(),
        about: plugin.about.clone(),
        off: names(&core, &plugin.off),
        may: shortened(name, may(&plugin.needs)),
        footer: core.look(|model| {
            let version = plugin.state.answers().into_iter();
            let words = version.flat_map(|version| version.words.values());
            words.filter(|word| model.can_say(word)).cloned().collect()
        }),
        state: match &plugin.state {
            State::Starting => PluginState::Starting { why: waits.clone() },
            State::Running(version) | State::Swapping(version) => match &version.by_itself {
                ByItself::Fine => PluginState::Running,
                ByItself::Failed(why) => PluginState::Faulty { why: why.clone() },
            },
            State::LastGood(_, why) => PluginState::LastGood { why: why.clone() },
            State::Broken(why) => PluginState::Broken { why: why.clone() },
        },
    });
    let mut plugins: Vec<Shown> = plugins.collect();
    // A limited machine hears no paths, and no text that a plugin chose.
    if Caller::is_limited() {
        plugins.iter_mut().for_each(without_details);
    }
    Ok(All { plugins }.into())
}

/// Name, about, and where it is off stay.
fn without_details(plugin: &mut Shown) {
    plugin.folder = Text::Utf8(String::new());
    plugin.may.clear();
    plugin.footer.clear();
    match &mut plugin.state {
        PluginState::Starting { why } => *why = None,
        PluginState::Running => {}
        PluginState::Faulty { why }
        | PluginState::LastGood { why }
        | PluginState::Broken { why } => why.clear(),
    }
}

fn may(needs: &Needs) -> Vec<String> {
    match needs.words() {
        nothing if nothing.is_empty() => vec!["nothing outside its folder".to_owned()],
        words => words,
    }
}

// ---- The list ----

fn read_list(folder: &Path) -> io::Result<List> {
    let path = folder.join(LIST);
    let bad = |why: String| io::Error::other(format!("cannot read {}: {why}", path.display()));
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(List::new()),
        Err(e) => Err(bad(e.to_string())),
    }
}

async fn change_list<T: Send + 'static>(
    core: &Core,
    change: impl FnOnce(&mut List) -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    let alone = core.plugins.list.clone().lock_owned().await;
    let folder = core.starter.folder.clone();
    let change = move || {
        // Also when nobody waits for this any more.
        let _alone = alone;
        let failed = |e: io::Error| Refusal::new(Reason::System, e.to_string());
        let mut list = read_list(&folder).map_err(failed)?;
        let changed = change(&mut list)?;
        let bytes = serde_json::to_vec_pretty(&list).expect("it has only string keys");
        file::swap(&folder, LIST, &bytes).map_err(failed)?;
        Ok(changed)
    };
    aside(change).await
}

/// What a plugin keeps, as it gave it.
async fn kept(core: &Core, name: &str) -> Result<Option<String>, String> {
    // After a last write of an old version.
    let alone = core.plugins.list.clone().lock_owned().await;
    let path = (core.starter.folder.join(KEPT)).join(format!("{name}.json"));
    let read = move || match fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    };
    let kept = aside(read).await;
    drop(alone);
    kept
}

/// `turn`: the load that started the version that wants it.
async fn keep(core: &Core, name: &str, turn: u64, value: String) -> Result<(), String> {
    if value.len() > MOST_KEPT {
        return Err("a plugin keeps at most 64 KB, as JSON".to_owned());
    }
    // With the list, or it could come back after a `remove`.
    let alone = core.plugins.list.clone().lock_owned().await;
    if core.plugins.is_old(name, turn) {
        return Err(IS_OLD.to_owned());
    }
    let (own, around, name) = (name, core.starter.folder.clone(), name.to_owned());
    let write = move || {
        let _alone = alone;
        if !read_list(&around)?.contains_key(&name) {
            return Err(io::Error::other("the plugin was removed"));
        }
        let folder = around.join(KEPT);
        (DirBuilder::new().recursive(true).mode(0o700)).create(&folder)?;
        file::swap(&folder, &format!("{name}.json"), value.as_bytes())
    };
    (aside(write).await).map_err(|e| format!("cannot keep it: {e}"))?;
    // Its view draws it now.
    (core.plugins.all).send_modify(|all| {
        if let Some(plugin) = all.get_mut(own) {
            plugin.kept += 1;
        }
    });
    Ok(())
}

/// The same for what is in memory only. With `null`, it is forgotten.
fn remember(
    core: &Core,
    name: &str,
    turn: u64,
    of: Option<String>,
    value: String,
) -> Result<(), String> {
    let mut did = Err(IS_OLD.to_owned());
    core.plugins.all.send_if_modified(|all| {
        let Some(plugin) = all.get_mut(name).filter(|plugin| plugin.is_of(turn)) else {
            return false;
        };
        if let Some(of) = of.as_ref().filter(|of| !plugin.accounts.contains(of)) {
            let of = harmless(of);
            did = Err(format!("'{of}' is none of the names that 'accounts' said"));
            return false;
        }
        match value == "null" {
            true => plugin.memory.remove(&of),
            false => plugin.memory.insert(of, value.into()),
        };
        plugin.kept += 1;
        did = Ok(());
        true
    });
    did
}

/// The names between which one switches on the page. What is in memory of one that is no more goes with it.
fn has_accounts(core: &Core, name: &str, turn: u64, names: Vec<String>) -> Result<(), String> {
    let is_good = |name: &String| {
        (1..=LONGEST_ACCOUNT).contains(&name.chars().count()) && harmless(name) == *name
    };
    let is_there_once = |(at, name): (usize, &String)| !names[..at].contains(name);
    if names.len() > MOST_ACCOUNTS
        || !names.iter().all(is_good)
        || !names.iter().enumerate().all(is_there_once)
    {
        return Err(NO_NAMES.to_owned());
    }
    let mut answers = false;
    core.plugins.all.send_if_modified(|all| {
        let Some(plugin) = all.get_mut(name).filter(|plugin| plugin.is_of(turn)) else {
            return false;
        };
        answers = true;
        (plugin.memory).retain(|of, _| of.as_ref().is_none_or(|of| names.contains(of)));
        let is_new = plugin.accounts != names;
        plugin.accounts = names;
        is_new
    });
    match answers {
        true => Ok(()),
        false => Err(IS_OLD.to_owned()),
    }
}

/// Changes what a plugin says in the footer, for the machine or for one project. No word takes away the one of the
/// project, or all of them. `turn`: as in [`keep`].
fn says(
    core: &Core,
    name: &str,
    turn: u64,
    word: Option<Object>,
    of: Option<Object>,
) -> Result<Value, String> {
    let why = |refusal: Refusal| refusal.why;
    // JavaScript writes NaN and Infinity as null. That is no ring that is left out.
    if (word.as_ref()).is_some_and(|word| word.get("share") == Some(&Value::Null)) {
        return Err(format!("`share` {}", Share::WRONG));
    }
    let word = word.map(Word::read).transpose().map_err(why)?;
    let of = of.map(Of::read).transpose().map_err(why)?;
    let project = of.map(|Of { project }| {
        core.look(|model| (model.position(&project)).map(|at| model.projects[at].id))
    });
    let project = project.transpose().map_err(why)?;
    let word = word.map(|word| {
        let Word {
            text,
            level,
            share,
            about,
        } = word;
        Ok::<_, String>(FooterWord {
            plugin: name.to_owned(),
            project,
            text: harmless(text.trim()),
            level: level.unwrap_or(Level::Info),
            ring: ring(share, about)?,
        })
    });
    let word = word.transpose()?;
    // It is never cut: half of it could say something else.
    let fits = |word: &FooterWord| (1..=LONGEST_WORD).contains(&word.text.chars().count());
    if !word.as_ref().is_none_or(fits) {
        return Err(format!(
            "`text` has 1 to {LONGEST_WORD} characters. 'footer()' takes it away"
        ));
    }
    let mut answers = false;
    core.plugins.all.send_if_modified(|all| {
        let plugin = all.get_mut(name);
        let version = plugin.and_then(|plugin| plugin.state.version(turn));
        answers = version.is_some();
        version.is_some_and(|Version { words, .. }| match (word, project) {
            (Some(word), _) => words.insert(project, word.clone()) != Some(word),
            (None, Some(_)) => words.remove(&project).is_some(),
            (None, None) => !std::mem::take(words).is_empty(),
        })
    });
    match answers {
        true => Ok(Value::Null),
        false => Err(IS_OLD.to_owned()),
    }
}

/// A part of a whole, in 1/10,000.
struct Share(u16);

impl Argument for Share {
    const WRONG: &str = "is not a number from 0 to 1";

    fn kind() -> Kind {
        Kind::Number
    }

    fn read(value: Value) -> Option<Share> {
        let share = value.as_f64()?;
        let is_one = (0.0..=1.0).contains(&share);
        is_one.then_some(Share((share * 10_000.0).round() as u16))
    }

    fn write(self) -> Value {
        Value::from(f64::from(self.0) / 10_000.0)
    }
}

/// What the words show as a ring. The lines are never cut either.
fn ring(share: Option<Share>, about: Option<String>) -> Result<Option<Ring>, String> {
    let Some(Share(share)) = share else {
        return match about {
            Some(_) => Err("`about` is the text over a ring, so it needs `share`".to_owned()),
            None => Ok(None),
        };
    };
    let about = about.map(|about| about.trim().lines().map(harmless).collect::<Vec<_>>());
    let fits = |lines: &Vec<String>| {
        let is_line = |line: &String| (1..=LONGEST_LINE).contains(&line.chars().count());
        (1..=MOST_LINES).contains(&lines.len()) && lines.iter().all(is_line)
    };
    if !about.as_ref().is_none_or(fits) {
        return Err(format!(
            "`about` has 1 to {MOST_LINES} lines, each with 1 to {LONGEST_LINE} characters"
        ));
    }
    let about = about.map(|lines| lines.join("\n"));
    Ok(Some(Ring { share, about }))
}

/// Gives the windows what the plugins say in the footer, as part of the state.
async fn tell_words(core: Weak<Core>, mut all: watch::Receiver<BTreeMap<String, Plugin>>) {
    // An error: the server ends.
    while all.changed().await.is_ok() {
        let words = (all.borrow_and_update().values())
            .filter_map(|plugin| plugin.state.answers())
            .flat_map(|version| version.words.values().cloned())
            .collect();
        let Some(core) = core.upgrade() else { return };
        core.learn(|model| {
            model.footer = words;
            model.forget_words();
        });
        drop(core);
        sleep(WORDS_EACH).await;
    }
}

/// Whether a plugin was added, for a command line that finds no server. `folder`: of the profile.
pub fn is_added(folder: &Path, name: &str) -> bool {
    read_list(folder).is_ok_and(|list| list.contains_key(name))
}

// ---- Loading ----

/// Runs what was added, when the server starts. Nothing waits for it but [`Plugins::known_commands`].
pub fn start(core: &Arc<Core>) {
    // So that no load of this server has the number of one of another server, which a window can know.
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |since| since.as_millis() as u64);
    core.plugins.turns.store(now, Ordering::Relaxed);
    tokio::spawn(view::tell(
        Arc::downgrade(core),
        core.plugins.all.subscribe(),
    ));
    tokio::spawn(tell_words(
        Arc::downgrade(core),
        core.plugins.all.subscribe(),
    ));
    for (name, added) in read_list(&core.starter.folder).unwrap_or_default() {
        let Added { folder, needs, off } = added;
        let core = core.clone();
        let turn = core.plugins.set(&name, &folder);
        (core.plugins).when(&name, turn, |plugin| {
            (plugin.needs, plugin.off) = (needs.clone(), off);
        });
        tokio::spawn(async move { load(&core, &name, folder, Some(needs)).await.map(drop) });
    }
    let core = core.clone();
    tokio::spawn(async move {
        let known = |plugin: &Plugin| {
            !plugin.commands.is_empty() || matches!(plugin.state, State::Broken(_))
        };
        let mut all = core.plugins.all.subscribe();
        let known = all.wait_for(|all| all.values().all(known));
        // Not for a slow disk.
        let _ = timeout(Duration::from_secs(2), known).await.map(drop);
        core.plugins.known.send_replace(true);
    });
}

/// On a thread of its own, because a disk can stand still, and the server has only one thread.
async fn aside<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or_else(|broke| std::panic::resume_unwind(broke.into_panic()))
}

async fn in_time<T>(work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    (timeout(STARTS_IN, work).await).unwrap_or_else(|_| Err(LATE.to_owned()))
}

/// The program that all plugins run in, by its real path, because a link leads nowhere in the sandbox. Kea gets it when
/// it is not there, and the server does its other work meanwhile.
async fn node(core: &Arc<Core>) -> Result<PathBuf, String> {
    let pin = Pin::here()?;
    let path = pin.path(&core.starter.folder);
    // Also when Node is there: nobody else may have put it there.
    let around = path.parent().expect("`Pin::path` made it").to_owned();
    let private = aside(move || crate::private_folder(&around)).await;
    private.map_err(|e| format!("cannot use the folder of Node: {e}"))?;
    let real = |path: &Path| {
        let path = path.to_owned();
        aside(move || fs::canonicalize(path))
    };
    if let Ok(node) = real(&path).await {
        return Ok(node);
    }
    let turn = core.plugins.node.clone().lock_owned().await;
    let (login, _) = core.login.get().await;
    let env = environment::for_program(&login, &core.starter);
    let node = path.clone();
    let get = move || {
        // Also when nobody waits for this any more: the next plugin needs it too.
        let _turn = turn;
        node::get(&pin, &node, &env)
    };
    aside(get).await?;
    (real(&path).await).map_err(|e| format!("cannot use {}: {e}", path.display()))
}

/// The folder of a profile, and where its server looks for the Node of the plugins.
pub fn node_of(folder: &Path) -> Result<PathBuf, String> {
    Pin::here().map(|pin| pin.path(folder))
}

/// With a `.` on the PATH, it could be a file of a project.
fn on_path(env: &Environment, program: &str) -> Option<PathBuf> {
    editor::on_path(env, program).filter(|found| found.is_absolute())
}

/// A program with its environment. It and its group end when its input closes, so also when somebody kills the server.
fn watched(env: Environment, found: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", login::WATCHED]).arg(found).env_clear();
    let env = env.0.into_iter();
    command.envs(env.map(|(name, value)| (OsString::from(name), OsString::from(value))));
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    sys::lead_a_session(&mut command);
    command
}

/// `kept`: what it may do, when nobody asked for this load. Else it gets what its manifest has now.
async fn load(
    core: &Arc<Core>,
    name: &str,
    folder: Text,
    kept: Option<Needs>,
) -> Result<Answer<Runs>, Refusal> {
    let turn = core.plugins.set(name, &folder);
    let started = async {
        let (real, manifest) = in_time(read(core, folder.clone())).await?;
        if manifest.name != name {
            let why = "to give a plugin another name, remove it and add it again";
            return Err(format!("plugin.json: the name was '{name}'. {why}"));
        }
        if real != folder {
            let why = "its folder is a link now. To run what is there, remove it and add it again";
            return Err(why.to_owned());
        }
        let (needs, view, page) = (manifest.needs(), manifest.code.clone(), manifest.page());
        let fresh = manifest.fresh.clone();
        let (about, help) = (manifest.about.clone(), manifest.help.clone());
        let commands = described(manifest);
        let own = commands.clone();
        let shows = move |plugin: &mut Plugin| {
            (plugin.about, plugin.help, plugin.commands) = (about, help, own);
        };
        // Calls can wait for these. An old version has its own until the end.
        (core.plugins).when(name, turn, |plugin| {
            if plugin.state.answers().is_none() {
                shows.clone()(plugin);
            }
        });
        if let Some(kept) = &kept {
            let new = needs.beyond(kept).words();
            if !new.is_empty() {
                let new = new.join("; ");
                return Err(format!(
                    "plugin.json asks for more than at the last load: {new}. To allow it: kea plugin load {name}"
                ));
            }
        }
        (core.plugins).when(name, turn, |plugin| {
            if plugin.state.answers().is_none() {
                plugin.needs = needs.clone();
            }
        });
        let folder = PathBuf::from(OsString::from(real));
        let notices = match &view {
            Some(code) => view::check_new(core, name, code, &folder).await?,
            None => Vec::new(),
        };
        let node = node(core).await?;
        let process = Process::start(&node, name, &folder, &commands, needs.clone(), turn);
        let process = in_time(process).await?;
        // Only now, because one that does not start must not change what the version before it may do.
        if kept.is_none() {
            let (own, new) = (name.to_owned(), needs.clone());
            let kept = change_list(core, move |list| {
                if let Some(added) = list.get_mut(&own) {
                    added.needs = new;
                }
                Ok(())
            });
            in_time(async { kept.await.map_err(|refusal| refusal.why) }).await?;
        }
        let may = may(&needs);
        let shows = move |plugin: &mut Plugin| {
            shows(plugin);
            plugin.needs = needs;
        };
        Ok((process, shows, may, view, page, fresh, notices))
    };
    let mut all = core.plugins.all.subscribe();
    let is_old = |all: &BTreeMap<_, Plugin>| all.get(name).is_none_or(|new| new.turn != turn);
    let started = tokio::select! {
        started = started => started,
        // What it started ends here.
        _ = all.wait_for(is_old) => Err("it was loaded again or removed meanwhile".to_owned()),
    };
    let (process, shows, may, view, page, fresh, notices) = match started {
        Ok(started) => started,
        Err(why) => {
            let mut goes_on = "";
            (core.plugins).when(name, turn, |plugin| {
                plugin.change(|state| state.does_not_start(why.clone()));
                if plugin.state.answers().is_some() {
                    goes_on = ". The version before it goes on";
                }
            });
            let why = format!("{name} does not start: {why}{goes_on}");
            return refuse(Reason::Plugin, why);
        }
    };
    let (calls, take) = mpsc::unbounded_channel();
    let (weak, own) = (Arc::downgrade(core), name.to_owned());
    let answers = async move {
        let mut waits = BTreeMap::new();
        let fault = |why: String| {
            if let Some(core) = weak.upgrade() {
                core.plugins.fails_by_itself(&own, turn, why);
            }
        };
        let ends = process.answer(weak.clone(), take, &mut waits, fault);
        let mut again = None;
        if let Some(why) = ends.await
            && let Some(core) = weak.upgrade()
        {
            core.plugins.all.send_modify(|all| {
                let Some(plugin) = all.get_mut(&own) else {
                    return;
                };
                let version = plugin.state.version(turn);
                let ran_well = version.is_some_and(|one| one.since.elapsed() >= RUNS_WELL);
                plugin.change(|state| state.ends(turn, why));
                if ran_well && matches!(plugin.state, State::Broken(_)) {
                    again = Some((plugin.folder.clone(), plugin.needs.clone()));
                }
            });
        }
        // Now, so that those who wait find out why.
        drop(waits);
        if let Some((folder, needs)) = again
            && let Some(core) = weak.upgrade()
        {
            starts_again(core, own, folder, needs);
        }
    };
    // If a newer load began, this is dropped, and the process ends.
    (core.plugins).when(name, turn, |plugin| {
        shows(plugin);
        while plugin.versions.try_join_next().is_some() {}
        plugin.versions.spawn(answers);
        let by_itself = ByItself::Fine;
        let before = plugin.state.answers();
        let words = before.map_or(BTreeMap::new(), |before| before.words.clone());
        plugin.state = State::Running(Version {
            turn,
            since: Instant::now(),
            calls,
            by_itself,
            words,
            view,
            page,
            fresh,
            refreshes: Default::default(),
        });
    });
    let name = name.to_owned();
    let result = Runs { name, folder, may };
    Ok(Answer { result, notices })
}

/// As when the server starts. A function of its own, because this is a part of `load`.
fn starts_again(core: Arc<Core>, name: String, folder: Text, needs: Needs) {
    tokio::spawn(async move { load(&core, &name, folder, Some(needs)).await.map(drop) });
}

impl Plugin {
    /// Whether the version of this load is the one that answers.
    fn is_of(&self, turn: u64) -> bool {
        self.state.answers().is_some_and(|own| own.turn == turn)
    }

    fn change(&mut self, change: impl FnOnce(State) -> State) {
        self.state = change(std::mem::replace(&mut self.state, State::Starting));
    }
}

impl Plugins {
    /// Puts a plugin there, or starts it again.
    fn set(&self, name: &str, folder: &Text) -> u64 {
        let turn = self.turns.fetch_add(1, Ordering::Relaxed);
        self.all.send_modify(|all| {
            let new = Plugin {
                folder: folder.clone(),
                needs: Needs::default(),
                off: Vec::new(),
                about: String::new(),
                help: String::new(),
                commands: Vec::new(),
                turn,
                kept: 0,
                accounts: Vec::new(),
                memory: BTreeMap::new(),
                state: State::Starting,
                versions: JoinSet::new(),
            };
            let plugin = all.entry(name.to_owned()).or_insert(new);
            plugin.folder = folder.clone();
            plugin.turn = turn;
            plugin.change(State::load);
        });
        turn
    }

    /// Changes it if this is still the newest load.
    fn when(&self, name: &str, turn: u64, change: impl FnOnce(&mut Plugin)) {
        self.all.send_modify(|all| {
            if let Some(plugin) = all.get_mut(name).filter(|plugin| plugin.turn == turn) {
                change(plugin);
            }
        });
    }

    /// For the list of plugins, because nobody waits for an answer.
    fn fails_by_itself(&self, name: &str, turn: u64, why: String) {
        self.all.send_modify(|all| {
            let version = (all.get_mut(name)).and_then(|own| own.state.version(turn));
            if let Some(version) = version {
                version.by_itself = ByItself::Failed(why);
            }
        });
    }

    /// Whether this version answers no more, also when the one after it is broken.
    fn is_old(&self, name: &str, turn: u64) -> bool {
        let all = self.all.borrow();
        let version = all.get(name).and_then(|plugin| plugin.state.answers());
        version.is_none_or(|version| version.turn != turn)
    }

    /// It runs until the answer is dropped.
    fn runs_program(&self, process: u32, name: &str) -> Running<'_> {
        let started = sys::process(process).map_or(0, |found| found.started);
        let program = Program {
            started,
            plugin: name.to_owned(),
            ended: None,
        };
        let mut programs = self.programs.lock().unwrap_or_else(PoisonError::into_inner);
        programs.retain(|_, program| program.counts());
        programs.insert(process, program);
        Running { all: self, process }
    }

    /// The plugin that a command comes from through a program of its list. `chain`: [`Caller::chain`], which has the
    /// first process of the program also when that ended already.
    pub fn of_program(&self, chain: &[u32]) -> Option<String> {
        let programs = self.programs.lock().unwrap_or_else(PoisonError::into_inner);
        chain.iter().find_map(|process| {
            let program = programs.get(process).filter(|program| program.counts())?;
            // Else the system gave its number to another one.
            let is_it = sys::process(*process).is_none_or(|found| found.started == program.started);
            is_it.then(|| program.plugin.clone())
        })
    }

    /// See [`Needs::offers`].
    pub fn offers(&self, name: &str, command: &[String]) -> bool {
        let all = self.all.borrow();
        all.get(name)
            .is_some_and(|plugin| plugin.needs.offers(name, command))
    }

    /// The mods for a Claude Code that starts in this project. Only of plugins that run: one that was refused, such as
    /// because its folder is a link now, must not get around that here. One that starts is waited for, but not for long.
    pub async fn claude_mods(&self, project: ProjectId) -> Vec<PathBuf> {
        let starts = |plugin: &Plugin| {
            plugin.needs.claude.is_some() && matches!(plugin.state, State::Starting)
        };
        let mut all = self.all.subscribe();
        let decided = all.wait_for(|all| !all.values().any(starts));
        let _ = timeout(Duration::from_secs(2), decided).await.map(drop);
        let all = self.all.borrow();
        let runs =
            |plugin: &&Plugin| plugin.state.answers().is_some() && !plugin.off.contains(&project);
        let mods = all.values().filter(runs).filter_map(|plugin| {
            let folder = PathBuf::from(OsString::from(plugin.folder.clone()));
            Some(folder.join(plugin.needs.claude.as_ref()?))
        });
        mods.collect()
    }

    /// Waits after a start of the server, for at most 2 seconds.
    pub async fn known_commands(&self) {
        let _ = self.known.subscribe().wait_for(|known| *known).await;
    }

    pub fn commands(&self) -> Vec<Command> {
        let all = self.all.borrow();
        let commands = all.values().flat_map(|plugin| &plugin.commands);
        commands.cloned().collect()
    }

    pub fn describe(&self, command: &str) -> Option<Command> {
        let mut all = self.commands().into_iter();
        all.find(|own| own.name == command)
    }

    /// Runs a command of a plugin, which can be one that just starts.
    /// `from`: [`caller`].
    pub async fn call(
        &self,
        own: Command,
        args: Object,
        from: Option<PaneId>,
    ) -> Result<Answer<Object>, Refusal> {
        check_arguments(&own, &args)?;
        let (name, command) = own.name.split_once('.').expect("`described` made it");
        let (answer, answered) = oneshot::channel();
        let command = command.to_owned();
        let call = Call {
            command,
            args,
            from,
            far: Caller::there().and_then(|there| there.pane),
            answer,
        };
        let mut all = self.all.subscribe();
        let is_there = |all: &BTreeMap<_, Plugin>| {
            (all.get(name)).is_none_or(|plugin| !matches!(plugin.state, State::Starting))
        };
        {
            let all = all.wait_for(is_there).await;
            let all = all.expect("the sender is in `self`");
            // What is not sent is dropped here, or the answer below would never come.
            match all.get(name).and_then(|plugin| plugin.state.answers()) {
                Some(version) => drop(version.calls.send(call)),
                None => drop(call),
            }
        }
        if let Ok(answered) = answered.await {
            let text = answered?;
            return Ok(Object::from_iter([("text".to_owned(), Value::String(text))]).into());
        }
        let why = match self.all.borrow().get(name).map(|plugin| &plugin.state) {
            Some(State::Broken(why)) => {
                format!("is broken: {why}. When it is mended: kea plugin load {name}")
            }
            _ => "ended before it answered, or was removed".to_owned(),
        };
        refuse(Reason::Plugin, format!("{name} {why}"))
    }
}

/// The pane that a command comes from, as the system knows it: that of its process, or of one above it.
pub fn caller(core: &Core) -> Option<PaneId> {
    let chain = Caller::chain();
    core.look(|model| chain.iter().find_map(|id| model.pane_of_process(*id)))
}

/// Refuses a command of a plugin that is off in the project of the caller.
pub fn can_call(core: &Core, own: &Command, from: Option<PaneId>) -> Result<(), Refusal> {
    let name = own.name.split('.').next().unwrap_or_default();
    let project = from.and_then(|pane| {
        core.look(|model| Some(model.projects[model.project_with(pane).ok()?].clone()))
    });
    project.map_or(Ok(()), |project| is_on(core, name, &project))
}

pub fn is_on(core: &Core, name: &str, project: &Project) -> Result<(), Refusal> {
    let all = core.plugins.all.borrow();
    match all.get(name) {
        Some(plugin) if plugin.off.contains(&project.id) => {
            let (own, id) = (&project.name, project.id.0);
            let why = format!(
                "{name} is off in the project '{own}'. To turn it on: kea plugin on {name} --project {id}"
            );
            refuse(Reason::Plugin, why)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stranger that gets the number and ends is in the chain of its child, and nothing says when it started.
    #[test]
    fn the_number_of_a_program_says_its_plugin_only_until_a_moment_after_its_end() {
        let plugins = Plugins::default();
        let mut program = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let process = program.id();
        let of = || plugins.of_program(&[process]);
        let running = plugins.runs_program(process, "tool");
        assert_eq!(of().as_deref(), Some("tool"));
        program.kill().unwrap();
        program.wait().unwrap();
        drop(running);
        // What it sent just before can come now.
        assert_eq!(of().as_deref(), Some("tool"));
        let long_ago = Instant::now().checked_sub(COUNTS_FOR);
        plugins
            .programs
            .lock()
            .unwrap()
            .get_mut(&process)
            .unwrap()
            .ended = long_ago;
        assert_eq!(of(), None);
    }
}
