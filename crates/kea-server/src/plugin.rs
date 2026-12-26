//! The plugins that somebody added, and only those. Each runs in a process of its own, in the sandbox of
//! [`cage`], and answers its commands there. The server believes nothing that comes out of it.

mod cage;
mod manifest;
mod needs;
mod process;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io;
use std::iter::from_fn;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use kea_protocol::client::{Command, Plugin as Shown, PluginState};
use kea_protocol::rpc::Reason;
use kea_protocol::state::{PaneId, ProjectId};
use kea_protocol::text::Text;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::time::timeout;

use self::manifest::{Manifest, can_be_called, check_arguments, described, read};
use self::needs::Needs;
use self::process::Process;
use crate::core::Core;
use crate::messages::CALLER;
use crate::model::{ProjectRef, Refusal, refuse};
use crate::registry::{Answer, Lines, Object, Registry, fields};
use crate::{file, sys};

/// Each one takes about 30 MB.
const MOST_PLUGINS: usize = 32;
/// With the reading of its files, so that a drive that is gone ends it too.
const STARTS_IN: Duration = Duration::from_secs(10);
const LATE: &str = "it was not ready after 10 seconds";

/// The added plugins by their names, in the folder of the profile.
const LIST: &str = "plugins.json";
type List = BTreeMap<String, Added>;

#[derive(Serialize, Deserialize)]
struct Added {
    folder: Text,
    /// Of the last `add` or `load`. Only these give it more.
    needs: Needs,
    /// Where it is off. No other project gets the number of one that is gone.
    off: Vec<ProjectId>,
}

#[derive(Default)]
pub struct Plugins {
    all: watch::Sender<BTreeMap<String, Plugin>>,
    /// Held while the list on the disk changes.
    list: Arc<Mutex<()>>,
    turns: AtomicU64,
    /// Whether the server knows the commands of all that it started with, or waited long enough.
    known: watch::Sender<bool>,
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
    state: State,
}

/// `load` leads from each to `Starting`, and that to one of the others. A process that ends leads to `Broken`,
/// and nothing but `load` starts it again.
enum State {
    Starting,
    /// The process ends when this is dropped.
    Running(mpsc::UnboundedSender<Call>),
    Broken(String),
}

struct Call {
    /// Without the name of the plugin.
    command: String,
    args: Object,
    /// The pane that the caller is in.
    from: Option<PaneId>,
    answer: oneshot::Sender<Result<String, Refusal>>,
}

fields! {
    struct Named {
        /// The name of the plugin
        name: String,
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
    struct All {
        /// Each plugin with its state: `starting`, `running`, or `broken` with the reason
        plugins: Vec<Shown>,
    }
}

pub fn add_to(all: &mut Registry) {
    all.add_work(
        "plugin.new",
        "Write a small plugin that works, as a start for your own, and add it",
        new,
    );
    all.add_work(
        "plugin.add",
        "Add the plugin in a folder, and run it. It can do what its plugin.json asks for, and nothing else outside its folder",
        add,
    );
    all.add_work(
        "plugin.load",
        "Run a plugin again after a change, and allow what its plugin.json asks for now. When it does not start, the error has the file and the line",
        load_again,
    );
    all.add_work(
        "plugin.remove",
        "Stop a plugin and forget it. Its files stay",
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
}

// ---- Commands ----

async fn new(core: Arc<Core>, Named { name }: Named) -> Result<Answer<Runs>, Refusal> {
    can_be_called(&name).or_else(|why| refuse(Reason::InvalidParams, why))?;
    let around = core.settings.with_file_name("plugins");
    let folder = around.join(&name);
    let own = folder.clone();
    let write = move || {
        (DirBuilder::new().recursive(true).mode(0o700)).create(&around)?;
        fs::create_dir(&own)?;
        let manifest = include_str!("plugin/new/plugin.json").replace("NAME", &name);
        fs::write(own.join("plugin.json"), manifest)?;
        let code = include_str!("plugin/new/background.ts");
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
    let folder = change_list(&core, move |list| Ok(list.remove(&own))).await?;
    core.plugins.all.send_modify(|all| drop(all.remove(&name)));
    match folder {
        Some(Added { folder, .. }) => Ok(Removed { folder }.into()),
        None => refuse(Reason::Plugin, NOT_ADDED),
    }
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
        let these = all.filter(|project| projects.contains(&project.id));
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
    let all = core.plugins.all.borrow();
    let plugins = all.iter().map(|(name, plugin)| Shown {
        name: name.clone(),
        folder: plugin.folder.clone(),
        about: plugin.about.clone(),
        off: names(&core, &plugin.off),
        may: shortened(name, may(&plugin.needs)),
        state: match &plugin.state {
            State::Starting => PluginState::Starting,
            State::Running(_) => PluginState::Running,
            State::Broken(why) => PluginState::Broken { why: why.clone() },
        },
    });
    let plugins = plugins.collect();
    Ok(All { plugins }.into())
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

/// Whether a plugin was added, for a command line that finds no server. `folder`: of the profile.
pub fn is_added(folder: &Path, name: &str) -> bool {
    read_list(folder).is_ok_and(|list| list.contains_key(name))
}

// ---- Loading ----

/// Runs what was added, when the server starts. Nothing waits for it but [`Plugins::known_commands`].
pub fn start(core: &Arc<Core>) {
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

/// `kept`: what it may do, when nobody asked for this load. Else it gets what its manifest has now.
async fn load(
    core: &Arc<Core>,
    name: &str,
    folder: Text,
    kept: Option<Needs>,
) -> Result<Answer<Runs>, Refusal> {
    let turn = core.plugins.set(name, &folder);
    let started = async {
        let (real, manifest) = read(core, folder.clone()).await?;
        if manifest.name != name {
            let why = "to give a plugin another name, remove it and add it again";
            return Err(format!("plugin.json: the name was '{name}'. {why}"));
        }
        if real != folder {
            let why = "its folder is a link now. To run what is there, remove it and add it again";
            return Err(why.to_owned());
        }
        let needs = manifest.needs();
        let (about, help) = (manifest.about.clone(), manifest.help.clone());
        let commands = described(manifest);
        (core.plugins).when(name, turn, |plugin| {
            (plugin.about, plugin.help) = (about, help);
            plugin.commands = commands.clone();
        });
        match kept {
            Some(kept) => {
                let new = needs.beyond(&kept).words();
                if !new.is_empty() {
                    let new = new.join("; ");
                    return Err(format!(
                        "plugin.json asks for more than at the last load: {new}. To allow it: kea plugin load {name}"
                    ));
                }
            }
            None => {
                let (own, new) = (name.to_owned(), needs.clone());
                let kept = change_list(core, move |list| {
                    if let Some(added) = list.get_mut(&own) {
                        added.needs = new;
                    }
                    Ok(())
                });
                kept.await.map_err(|refusal| refusal.why)?;
            }
        }
        (core.plugins).when(name, turn, |plugin| plugin.needs = needs.clone());
        let folder = PathBuf::from(OsString::from(real));
        let process = Process::start(core, &folder, &commands, needs.clone()).await?;
        Ok((process, may(&needs)))
    };
    let mut all = core.plugins.all.subscribe();
    let is_old = |all: &BTreeMap<_, Plugin>| all.get(name).is_none_or(|new| new.turn != turn);
    let started = tokio::select! {
        started = in_time(started) => started,
        // What it started ends here.
        _ = all.wait_for(is_old) => Err("it was loaded again or removed meanwhile".to_owned()),
    };
    let (process, may) = match started {
        Ok(started) => started,
        Err(why) => {
            (core.plugins).when(name, turn, |plugin| {
                plugin.state = State::Broken(why.clone())
            });
            return refuse(Reason::Plugin, format!("{name} does not start: {why}"));
        }
    };
    let (calls, take) = mpsc::unbounded_channel();
    // If it is old by now, `calls` is dropped, and the process ends.
    (core.plugins).when(name, turn, |plugin| plugin.state = State::Running(calls));
    let (weak, own) = (Arc::downgrade(core), name.to_owned());
    tokio::spawn(async move {
        let mut waits = BTreeMap::new();
        if let Some(why) = process.answer(weak.clone(), take, &mut waits).await
            && let Some(core) = weak.upgrade()
        {
            (core.plugins).when(&own, turn, |plugin| plugin.state = State::Broken(why));
        }
        // Now, so that those who wait find out why.
        drop(waits);
    });
    let name = name.to_owned();
    Ok(Runs { name, folder, may }.into())
}

impl Plugins {
    /// Puts a plugin there, or starts it again. What ran before ends.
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
                state: State::Starting,
            };
            let plugin = all.entry(name.to_owned()).or_insert(new);
            plugin.folder = folder.clone();
            (plugin.turn, plugin.state) = (turn, State::Starting);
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
            match all.get(name).map(|plugin| &plugin.state) {
                Some(State::Running(calls)) => drop(calls.send(call)),
                _ => drop(call),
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
            _ => "was loaded again or removed meanwhile".to_owned(),
        };
        refuse(Reason::Plugin, format!("{name} {why}"))
    }
}

/// The pane that a command comes from, as the system knows it: that of its process, or of one above it.
pub fn caller(core: &Core) -> Option<PaneId> {
    let caller = CALLER.try_with(|caller| *caller).ok()??;
    let (mut next, mut latest) = (caller.process, caller.came);
    // A parent is never younger than its child. Else the system gave its number away again.
    let above = from_fn(|| {
        let found = sys::process(next).filter(|found| found.started <= latest)?;
        latest = found.started;
        Some(std::mem::replace(&mut next, found.parent))
    });
    let chain: Vec<_> = above.take(64).collect();
    core.look(|model| chain.iter().find_map(|id| model.pane_of_process(*id)))
}

/// Refuses a command of a plugin that is off in the project of the caller.
pub fn is_on(core: &Core, own: &Command, from: Option<PaneId>) -> Result<(), Refusal> {
    let name = own.name.split('.').next().unwrap_or_default();
    let project = from.and_then(|pane| {
        core.look(|model| Some(model.projects[model.project_with(pane).ok()?].clone()))
    });
    let all = core.plugins.all.borrow();
    match (project, all.get(name)) {
        (Some(project), Some(plugin)) if plugin.off.contains(&project.id) => {
            let (own, id) = (&project.name, project.id.0);
            let why = format!(
                "{name} is off in the project '{own}'. To turn it on: kea plugin on {name} --project {id}"
            );
            refuse(Reason::Plugin, why)
        }
        _ => Ok(()),
    }
}
