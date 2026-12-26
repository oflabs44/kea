//! The plugins that somebody added, and only those. Each runs in a process of its own, in the sandbox of
//! [`cage`], and answers its commands there. The server believes nothing that comes out of it.

mod cage;
mod manifest;
mod process;

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use kea_protocol::client::{Command, Plugin as Shown, PluginState};
use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use serde_json::Value;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::time::timeout;

use self::manifest::{can_be_called, check_arguments, described, read};
use self::process::Process;
use crate::core::Core;
use crate::file;
use crate::model::{Refusal, refuse};
use crate::registry::{Answer, Object, Registry, fields};

/// Each one takes about 30 MB.
const MOST_PLUGINS: usize = 32;
/// How many calls one plugin works on. As many more can wait for it.
const MOST_CALLS: usize = 100;

/// The names of the added plugins with their folders, in the folder of the profile.
const LIST: &str = "plugins.json";
type List = BTreeMap<String, Text>;

#[derive(Default)]
pub struct Plugins {
    all: watch::Sender<BTreeMap<String, Plugin>>,
    /// Held while the list on the disk changes.
    list: Mutex<()>,
    turns: AtomicU64,
}

struct Plugin {
    folder: Text,
    /// Of the last manifest that was right.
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
    Running(mpsc::Sender<Call>),
    Broken(String),
}

struct Call {
    /// Without the name of the plugin.
    command: String,
    args: Object,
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
        "Add the plugin in a folder, and run it. It runs in a sandbox: no network, no files but its own, no programs",
        add,
    );
    all.add_work(
        "plugin.load",
        "Run a plugin again after a change. When it does not start, the error has the file and the line",
        load_again,
    );
    all.add_work(
        "plugin.remove",
        "Stop a plugin and forget it. Its files stay",
        remove,
    );
    all.add_work(
        "plugin.list",
        "Show the plugins, and what is wrong with a broken one",
        list,
    );
}

// ---- Commands ----

async fn new(core: Arc<Core>, Named { name }: Named) -> Result<Answer<Runs>, Refusal> {
    can_be_called(&name).or_else(|why| refuse(Reason::InvalidParams, why))?;
    let around = core.settings.with_file_name("plugins");
    let folder = around.join(&name);
    let write = || {
        (DirBuilder::new().recursive(true).mode(0o700)).create(&around)?;
        fs::create_dir(&folder)?;
        let manifest = include_str!("plugin/new/plugin.json").replace("NAME", &name);
        fs::write(folder.join("plugin.json"), manifest)?;
        fs::write(
            folder.join("background.ts"),
            include_str!("plugin/new/background.ts"),
        )
    };
    write().or_else(|e| {
        refuse(
            Reason::System,
            format!("cannot make {}: {e}", folder.display()),
        )
    })?;
    let folder = folder.into_os_string().into();
    add(core, Add { folder }).await
}

async fn add(core: Arc<Core>, Add { folder }: Add) -> Result<Answer<Runs>, Refusal> {
    let (folder, manifest) =
        (read(&core, folder).await).or_else(|why| refuse(Reason::Plugin, why))?;
    let name = manifest.name;
    let folder = Text::from(folder.into_os_string());
    let own = folder.clone();
    change_list(&core, |list| {
        if list.get(&name).is_some_and(|other| *other != folder) {
            let why = "another plugin has this name. 'kea plugin list' shows its folder";
            return refuse(Reason::NameTaken, why);
        }
        if list.len() >= MOST_PLUGINS && !list.contains_key(&name) {
            return refuse(
                Reason::NoRoom,
                format!("{MOST_PLUGINS} plugins are the most"),
            );
        }
        list.insert(name.clone(), folder);
        Ok(())
    })
    .await?;
    load(&core, &name, own).await
}

async fn load_again(core: Arc<Core>, Named { name }: Named) -> Result<Answer<Runs>, Refusal> {
    let folder = core
        .plugins
        .all
        .borrow()
        .get(&name)
        .map(|plugin| plugin.folder.clone());
    match folder {
        Some(folder) => load(&core, &name, folder).await,
        None => refuse(Reason::Plugin, NOT_ADDED),
    }
}

const NOT_ADDED: &str = "no plugin with this name was added. 'kea plugin list' shows them all";

async fn remove(core: Arc<Core>, Named { name }: Named) -> Result<Answer<Removed>, Refusal> {
    let mut folder = None;
    change_list(&core, |list| {
        folder = list.remove(&name);
        Ok(())
    })
    .await?;
    core.plugins.all.send_modify(|all| drop(all.remove(&name)));
    match folder {
        Some(folder) => Ok(Removed { folder }.into()),
        None => refuse(Reason::Plugin, NOT_ADDED),
    }
}

async fn list(core: Arc<Core>, _: Nothing) -> Result<Answer<All>, Refusal> {
    // Only to say when it cannot be read.
    read_list(&core.starter.folder).or_else(|e| refuse(Reason::System, e.to_string()))?;
    let all = core.plugins.all.borrow();
    let plugins = all.iter().map(|(name, plugin)| Shown {
        name: name.clone(),
        folder: plugin.folder.clone(),
        state: match &plugin.state {
            State::Starting => PluginState::Starting,
            State::Running(_) => PluginState::Running,
            State::Broken(why) => PluginState::Broken { why: why.clone() },
        },
    });
    Ok(All {
        plugins: plugins.collect(),
    }
    .into())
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

async fn change_list(
    core: &Core,
    change: impl FnOnce(&mut List) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let _alone = core.plugins.list.lock().await;
    let failed = |e: io::Error| Refusal::new(Reason::System, e.to_string());
    let mut list = read_list(&core.starter.folder).map_err(failed)?;
    change(&mut list)?;
    let bytes = serde_json::to_vec_pretty(&list).expect("it has only string keys");
    file::swap(&core.starter.folder, LIST, &bytes).map_err(failed)
}

/// Whether a plugin was added, for a command line that finds no server. `folder`: of the profile.
pub fn is_added(folder: &Path, name: &str) -> bool {
    read_list(folder).is_ok_and(|list| list.contains_key(name))
}

// ---- Loading ----

/// Runs what was added, when the server starts. Waits until their commands are known, but not for a slow disk.
pub async fn start(core: &Arc<Core>) {
    for (name, folder) in read_list(&core.starter.folder).unwrap_or_default() {
        let core = core.clone();
        core.plugins.set(&name, &folder, State::Starting);
        tokio::spawn(async move { load(&core, &name, folder).await.map(drop) });
    }
    let mut all = core.plugins.all.subscribe();
    let known =
        |plugin: &Plugin| !plugin.commands.is_empty() || matches!(plugin.state, State::Broken(_));
    let known = all.wait_for(|all| all.values().all(known));
    let _ = timeout(Duration::from_secs(2), known).await;
}

async fn load(core: &Arc<Core>, name: &str, folder: Text) -> Result<Answer<Runs>, Refusal> {
    let turn = core.plugins.set(name, &folder, State::Starting);
    let started = async {
        let (real, manifest) = read(core, folder.clone()).await?;
        if manifest.name != name {
            let why = "to give a plugin another name, remove it and add it again";
            return Err(format!("plugin.json: the name was '{name}'. {why}"));
        }
        let commands = described(manifest);
        core.plugins
            .when(name, turn, |plugin| plugin.commands = commands.clone());
        Process::start(core, &real, &commands).await
    };
    let process = match started.await {
        Ok(process) => process,
        Err(why) => {
            core.plugins.when(name, turn, |plugin| {
                plugin.state = State::Broken(why.clone())
            });
            return refuse(Reason::Plugin, format!("{name} does not start: {why}"));
        }
    };
    let (calls, take) = mpsc::channel(MOST_CALLS);
    if !core
        .plugins
        .when(name, turn, |plugin| plugin.state = State::Running(calls))
    {
        return refuse(
            Reason::Plugin,
            format!("{name} was loaded again or removed meanwhile"),
        );
    }
    let (weak, own) = (Arc::downgrade(core), name.to_owned());
    tokio::spawn(async move {
        let mut waits = BTreeMap::new();
        if let Some(why) = process.answer(take, &mut waits).await
            && let Some(core) = weak.upgrade()
        {
            core.plugins
                .when(&own, turn, |plugin| plugin.state = State::Broken(why));
        }
        // Now, so that those who wait find out why.
        drop(waits);
    });
    let name = name.to_owned();
    Ok(Runs { name, folder }.into())
}

impl Plugins {
    /// Puts a plugin there, or in a new state. What ran before ends.
    fn set(&self, name: &str, folder: &Text, state: State) -> u64 {
        let turn = self.turns.fetch_add(1, Ordering::Relaxed);
        self.all.send_modify(|all| {
            let commands = all
                .remove(name)
                .map_or(Vec::new(), |before| before.commands);
            let folder = folder.clone();
            all.insert(
                name.to_owned(),
                Plugin {
                    folder,
                    commands,
                    turn,
                    state,
                },
            );
        });
        turn
    }

    /// Changes it if this is still the newest load.
    fn when(&self, name: &str, turn: u64, change: impl FnOnce(&mut Plugin)) -> bool {
        self.all.send_if_modified(|all| match all.get_mut(name) {
            Some(plugin) if plugin.turn == turn => {
                change(plugin);
                true
            }
            _ => false,
        })
    }

    pub fn commands(&self) -> Vec<Command> {
        let all = self.all.borrow();
        all.values()
            .flat_map(|plugin| plugin.commands.clone())
            .collect()
    }

    pub fn describe(&self, command: &str) -> Option<Command> {
        let all = self.all.borrow();
        let plugin = all.get(command.split_once('.')?.0)?;
        plugin
            .commands
            .iter()
            .find(|own| own.name == command)
            .cloned()
    }

    /// Runs a command of a plugin, which can be one that just starts.
    pub async fn call(&self, own: Command, args: Object) -> Result<Answer<Object>, Refusal> {
        check_arguments(&own, &args)?;
        let (name, command) = own.name.split_once('.').expect("`described` made it");
        let (answer, answered) = oneshot::channel();
        let call = Call {
            command: command.to_owned(),
            args,
            answer,
        };
        let mut all = self.all.subscribe();
        let is_there = |all: &BTreeMap<String, Plugin>| {
            !matches!(
                all.get(name),
                Some(Plugin {
                    state: State::Starting,
                    ..
                })
            )
        };
        // What is not sent is dropped here, or the answer below would never come.
        let is_full = {
            let all = all
                .wait_for(is_there)
                .await
                .expect("the sender is in `self`");
            match all.get(name).map(|plugin| &plugin.state) {
                Some(State::Running(calls)) => {
                    matches!(calls.try_send(call), Err(TrySendError::Full(_)))
                }
                _ => {
                    drop(call);
                    false
                }
            }
        };
        if is_full {
            return refuse(
                Reason::NoRoom,
                format!("{name} has too much to do. Try it again later"),
            );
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
