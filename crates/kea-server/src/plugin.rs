//! The plugins that somebody added, and only those. Each runs in a process of its own, in the sandbox of
//! [`cage`], and answers its commands there. The server believes nothing that comes out of it.

mod cage;

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use kea_protocol::client::{Command, Field, Kind, Plugin as Shown, PluginState};
use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdout};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::time::{Instant, sleep_until, timeout};

use crate::core::Core;
use crate::model::{Refusal, refuse};
use crate::registry::{Answer, Object, Registry, fields, nothing_left};
use crate::{commands, file, sys};

/// Each one takes about 30 MB.
const MOST_PLUGINS: usize = 32;
/// How many calls one plugin works on. As many more can wait for it.
const MOST_CALLS: usize = 100;
const MOST_ARGUMENTS: usize = 64 << 10;
/// Of a line that comes out of a plugin. `host.js` has it too.
const MOST_LINE: usize = 1 << 20;
const MOST_MANIFEST: u64 = 64 << 10;
const STARTS_IN: Duration = Duration::from_secs(10);
const ANSWERS_IN: Duration = Duration::from_secs(30);

/// The names of the added plugins with their folders, in the folder of the profile.
const LIST: &str = "plugins.json";
type List = BTreeMap<String, Text>;

/// What the program `kea` does itself, without the server.
const OF_THE_PROGRAM: [&str; 10] = [
    "app", "attach", "connect", "events", "guide", "help", "machine", "serve", "settings", "theme",
];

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: String,
    about: String,
    commands: Vec<Does>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Does {
    name: String,
    about: String,
    #[serde(default)]
    args: Vec<Takes>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Takes {
    name: String,
    about: String,
    r#type: Type,
    #[serde(default)]
    optional: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Type {
    Text,
    Number,
    Flag,
}

/// What `host.js` says.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Says {
    Ready,
    Done { id: u64, text: String },
    Failed { id: u64, error: String },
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

// ---- The manifest ----

fn is_word(word: &str, also: char) -> bool {
    word.len() <= 32
        && word.starts_with(|c: char| c.is_ascii_lowercase())
        && (word.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == also)
}

/// Kea's own names win, also those of a later Kea: then the plugin is broken and says why.
fn can_be_called(name: &str) -> Result<(), String> {
    if !is_word(name, '-') {
        return Err("a plugin has a name of 1 to 32 small letters, digits, and '-'".to_owned());
    }
    let is_own = |command: &Command| {
        command.name.split('.').next() == Some(name) || command.short.as_deref() == Some(name)
    };
    match OF_THE_PROGRAM.contains(&name) || commands::all().list().iter().any(is_own) {
        true => Err(format!(
            "'{name}' is a command of Kea itself. Give the plugin another name"
        )),
        false => Ok(()),
    }
}

/// Reads and checks the manifest. Gives the real folder.
async fn read(core: &Core, folder: Text) -> Result<(PathBuf, Manifest), String> {
    let (home, state) = (core.home.clone(), core.starter.folder.clone());
    let read = move || {
        let folder = PathBuf::from(std::ffi::OsString::from(folder));
        let real = fs::canonicalize(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        // It can read all that is in its folder, and reach a socket there.
        let has = |path: &Path| {
            path.canonicalize()
                .is_ok_and(|path| path.starts_with(&real))
        };
        if has(&home) || has(&state) {
            return Err(
                "a plugin needs a folder of its own, and this one has your other files".to_owned(),
            );
        }
        let bad = |e: io::Error| format!("plugin.json: {e}");
        // A pipe would keep the server waiting.
        let file = (OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK))
            .open(real.join("plugin.json"))
            .map_err(bad)?;
        let mut text = Vec::new();
        file.take(MOST_MANIFEST)
            .read_to_end(&mut text)
            .map_err(bad)?;
        let manifest: Manifest = serde_json::from_slice(&text).map_err(|e| {
            let why = e.to_string();
            let why = why.rsplit_once(" at line ").map_or(&*why, |(why, _)| why);
            format!("plugin.json:{}:{}: {why}", e.line(), e.column())
        })?;
        check(&manifest).map_err(|why| format!("plugin.json: {why}"))?;
        Ok((real, manifest))
    };
    (tokio::task::spawn_blocking(read).await).unwrap_or_else(|e| Err(e.to_string()))
}

fn check(manifest: &Manifest) -> Result<(), String> {
    can_be_called(&manifest.name)?;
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
        return Err(format!(
            "{name:?} is not a name: 1 to 32 small letters, digits, and '_'"
        ));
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
    match abouts
        .iter()
        .all(|about| !about.chars().any(char::is_control))
    {
        true => Ok(()),
        false => Err("an 'about' is one line of plain text".to_owned()),
    }
}

fn described(manifest: Manifest) -> Vec<Command> {
    let field = |Takes {
                     name,
                     about,
                     r#type,
                     optional,
                 }| {
        let (kind, optional) = match r#type {
            Type::Text => (Kind::Text, optional),
            Type::Number => (Kind::Number, optional),
            // One that is not there is a no.
            Type::Flag => (Kind::Flag, true),
        };
        Field {
            name,
            about,
            kind,
            optional,
        }
    };
    let result = Field {
        name: "text".to_owned(),
        about: "What the plugin answers".to_owned(),
        kind: Kind::Lines,
        optional: false,
    };
    let commands = manifest.commands.into_iter().map(|does| Command {
        name: format!("{}.{}", manifest.name, does.name),
        short: None,
        about: does.about,
        args: does.args.into_iter().map(field).collect(),
        result: vec![result.clone()],
    });
    commands.collect()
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

fn check_arguments(command: &Command, args: &Object) -> Result<(), Refusal> {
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
            return refuse(
                Reason::InvalidParams,
                format!("`{}` is missing or has a wrong value", field.name),
            );
        }
    }
    nothing_left(&left, &command.args)?;
    match serde_json::to_vec(args).is_ok_and(|args| args.len() <= MOST_ARGUMENTS) {
        true => Ok(()),
        false => refuse(Reason::NoRoom, "a plugin takes at most 64 KB of arguments"),
    }
}

// ---- The process ----

struct Process {
    child: Child,
    from: ChildStdout,
    /// What came and was not read yet.
    came: Vec<u8>,
    seen: PathBuf,
}

struct Waiting {
    until: Instant,
    call: Call,
}

impl Process {
    async fn start(core: &Core, folder: &Path, commands: &[Command]) -> Result<Process, String> {
        let around = core.starter.folder.join("node");
        // Its real path, because a link leads nowhere in the sandbox.
        let node = fs::canonicalize(around.join("bin/node")).map_err(|_| {
            let around = around.display();
            format!(
                "plugins need Node 26, and Kea has none. Unpack the download for this system from \
                 https://nodejs.org so that {around}/bin/node is there"
            )
        })?;
        let mut command = cage::node(&node, folder).await?;
        command.args([
            "--input-type=module",
            "-e",
            include_str!("plugin/host.js"),
            "--",
        ]);
        command.arg(cage::seen(folder));
        command.args(
            commands
                .iter()
                .filter_map(|c| Some(c.name.split_once('.')?.1)),
        );
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        sys::leave_no_core(command.as_std_mut());
        let mut child = (command.kill_on_drop(true).spawn())
            .map_err(|e| format!("cannot start the sandbox: {e}"))?;
        let from = child.stdout.take().expect("it is a pipe");
        let errors = child.stderr.take().expect("it is a pipe");
        // At the same time, because one that nobody reads stops the plugin.
        let said = tokio::spawn(async move {
            let mut said = Vec::new();
            let _ = errors.take(64 << 10).read_to_end(&mut said).await;
            said
        });
        let mut process = Process {
            child,
            from,
            came: Vec::new(),
            seen: cage::seen(folder).to_owned(),
        };
        match timeout(STARTS_IN, process.next()).await {
            Ok(Ok(Says::Ready)) => {
                said.abort();
                Ok(process)
            }
            Ok(Ok(_)) => Err(GARBLED.to_owned()),
            Ok(Err(why)) => {
                let said = timeout(Duration::from_secs(1), said).await;
                let said = said.ok().and_then(Result::ok).unwrap_or_default();
                Err(place(&String::from_utf8_lossy(&said), &process.seen).unwrap_or(why))
            }
            Err(_) => Err(format!(
                "it was not ready after {} seconds",
                STARTS_IN.as_secs()
            )),
        }
    }

    /// Can be dropped while it waits: nothing gets lost.
    async fn next(&mut self) -> Result<Says, String> {
        loop {
            if let Some(end) = self.came.iter().position(|byte| *byte == b'\n') {
                let line = self.came.drain(..=end);
                return serde_json::from_slice(line.as_slice()).map_err(|_| GARBLED.to_owned());
            }
            if self.came.len() > MOST_LINE {
                return Err("it wrote a line of more than 1 MB".to_owned());
            }
            if !matches!(self.from.read_buf(&mut self.came).await, Ok(1..)) {
                let ended = timeout(Duration::from_secs(1), self.child.wait()).await;
                let ended = ended.map_or("it closed its output".to_owned(), |ended| match ended {
                    // 128 and SIGABRT: how the sandbox tells it.
                    Ok(status) if status.code() == Some(134) => {
                        "it ended by an abort, as Node does when 256 MB of memory are not enough"
                            .to_owned()
                    }
                    Ok(status) => format!("it ended ({status})"),
                    Err(e) => e.to_string(),
                });
                return Err(ended);
            }
        }
    }

    /// Answers calls until nobody can send one any more, or until something is wrong, which it gives.
    async fn answer(
        mut self,
        mut calls: mpsc::Receiver<Call>,
        waits: &mut BTreeMap<u64, Waiting>,
    ) -> Option<String> {
        let mut to = self.child.stdin.take().expect("it is a pipe");
        let (mut last, mut unsent) = (0, Vec::new());
        loop {
            // The numbers grow, so the first one is the oldest.
            let oldest = waits.values().next().map(|waiting| waiting.until);
            tokio::select! {
                call = calls.recv(), if waits.len() < MOST_CALLS => {
                    let call = call?;
                    last += 1;
                    let line = json!({ "id": last, "command": call.command, "args": call.args });
                    unsent.extend(format!("{line}\n").into_bytes());
                    waits.insert(last, Waiting { until: Instant::now() + ANSWERS_IN, call });
                }
                said = self.next() => {
                    let (id, text) = match said {
                        Ok(Says::Done { id, text }) => (id, Ok(text)),
                        Ok(Says::Failed { id, error }) => (id, Err(error)),
                        Ok(Says::Ready) => return Some(GARBLED.to_owned()),
                        Err(why) => return Some(why),
                    };
                    let Some(Waiting { call, .. }) = waits.remove(&id) else {
                        return Some(GARBLED.to_owned());
                    };
                    // Whoever asked can be gone.
                    let _ = call.answer.send(text.or_else(|error| {
                        let why = place(&error, &self.seen).unwrap_or(error);
                        refuse(Reason::Plugin, format!("'{}' failed: {why}", call.command))
                    }));
                }
                wrote = to.write(&unsent), if !unsent.is_empty() => match wrote {
                    Ok(count) => drop(unsent.drain(..count)),
                    // It ended, and then `next` says how.
                    Err(_) => unsent.clear(),
                },
                () = sleep_until(oldest.unwrap_or_else(Instant::now)), if oldest.is_some() => {
                    let command = waits.values().next().map_or("", |waiting| &waiting.call.command);
                    let seconds = ANSWERS_IN.as_secs();
                    return Some(format!("'{command}' gave no answer in {seconds} seconds"));
                }
            }
        }
    }
}

const GARBLED: &str =
    "it wrote something to its output that is no answer. Use 'console.log' or 'return'";

/// The place and the message in what Node says about an error, such as `background.ts:7:12: Unexpected token`.
fn place(error: &str, seen: &Path) -> Option<String> {
    let folder = format!("{}/", seen.display());
    let own = |text: &str| {
        let (_, own) = text.split_once(&folder)?;
        let own = own.trim_end_matches(')');
        // Not the file that an import did not find.
        own.ends_with(|c: char| c.is_ascii_digit())
            .then(|| own.to_owned())
    };
    let (said, stack) = error.split_once("\n    at ").unwrap_or((error, ""));
    let lines: Vec<&str> = said.lines().collect();
    // Node can show the line, with a mark below the column. The message comes after that.
    let mark = lines
        .iter()
        .rposition(|line| line.trim_start().starts_with('^'));
    let after = &lines[mark.map_or(0, |mark| mark + 1)..];
    let message = after.iter().find(|line| !line.trim().is_empty())?;
    let marked = mark.and_then(|mark| {
        let file = lines[..mark].iter().rev().find_map(|line| own(line))?;
        Some(format!("{file}:{}", lines[mark].find('^')? + 1))
    });
    let called = || stack.lines().find_map(own);
    let message: String = message.replace(&folder, "").chars().take(500).collect();
    Some(match marked.or_else(called) {
        Some(place) => format!("{place}: {message}"),
        None => message,
    })
}
