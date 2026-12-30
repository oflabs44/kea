//! The view of a plugin in a pane. The window draws it, and has the engine for it, so the server asks the program of
//! the window to check one. That needs no screen and no window.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{PaneId, PluginView};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

mod still;

pub use still::{Looks, still};

use super::manifest::read_picture;
use super::{Plugin, State, Version, aside, is_on, kept};
use crate::core::Core;
use crate::hears::Hears;
use crate::messages::Caller;
use crate::model::{PaneRef, Refusal, refuse};
use crate::pick::harmless;
use crate::registry::{Answer, Object, Registry, fields};
use crate::sys;

const VIEW: &str = "plugin.view";
const PRESS: &str = "plugin.press";
const SHOWS: &str = "plugin.shows";
const PICTURE: &str = "plugin.picture";
const ANSWER: &str = "plugin.answer";
const FRESH: &str = "plugin.fresh";
/// What only the window does, as with [`crate::comments::SEND`].
pub const OF_THE_WINDOW: [&str; 3] = [PRESS, SHOWS, FRESH];
const OF_A_PAGE: [&str; 6] = [VIEW, PICTURE, ANSWER, PRESS, SHOWS, FRESH];
/// The argument of a command that says for whom it works.
const ACCOUNT: &str = "account";

/// Whether this asks for the page of an account, which the person switched to. A window on another computer may.
pub fn is_of_an_account(command: &str, args: &Object) -> bool {
    OF_A_PAGE.contains(&command) && args.get(ACCOUNT).is_some_and(Value::is_string)
}

/// Takes out what goes only to a window, when somebody else on another computer asks.
pub fn without_memory(command: &str, args: &mut Object) {
    if command == VIEW {
        args.remove("memory");
    }
}

/// It is in the same folder as `kea`.
const APP: &str = "kea-app";
const CHECKED_IN: Duration = Duration::from_secs(10);
/// The most of its words that the server keeps, in bytes. The window sends no more.
const MOST_WORDS: usize = 256 << 10;

/// What a window showed last in a pane.
pub struct Shown {
    load: u64,
    kept: u64,
    says: Says,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Says {
    /// What is there, row by row.
    Words(String),
    /// Why it cannot be drawn.
    Wrong(String),
}

/// What the check of a view gave.
pub enum Checked {
    Words(String),
    Wrong(String),
    /// And why.
    Not(String),
}

fields! {
    struct Which {
        /// The pane with the view
        pane: Option<PaneRef>,
        /// In place of a pane: the plugin whose view is a page
        plugin: Option<String>,
        /// With `plugin`: the name that the page is switched to
        account: Option<String>,
        /// The number of the load whose code you have. Then the code comes only when it is another one
        has: Option<u64>,
        /// Also what the plugin keeps in memory only. A window on another computer gets only that of an account
        memory: Option<bool>,
    }
    struct View {
        /// The plugin
        plugin: String,
        /// The number of its load
        load: u64,
        /// How many times it kept something
        kept: u64,
        /// The code of the view
        code: Option<String>,
        /// What the plugin keeps, as JSON
        state: String,
        /// What it keeps in memory only, as JSON
        memory: Option<String>,
    }
    struct WhichPicture {
        /// The pane with the view
        pane: Option<PaneRef>,
        /// In place of a pane: the plugin whose view is a page
        plugin: Option<String>,
        /// With `plugin`: the name that the page is switched to
        account: Option<String>,
        /// The file, from the folder of the plugin
        name: String,
    }
    struct Picture {
        /// The file, in base64
        picture: String,
    }
    struct Press {
        /// The pane with the view
        pane: Option<PaneRef>,
        /// In place of a pane: the plugin whose view is a page
        plugin: Option<String>,
        /// With `plugin`: the name that the page is switched to
        account: Option<String>,
        /// The command of its plugin, without the name of the plugin
        command: String,
        /// The arguments, as a JSON object
        args: String,
    }
    struct Asked {
        /// The pane with the view
        pane: Option<PaneRef>,
        /// In place of a pane: the plugin whose view is a page
        plugin: Option<String>,
        /// With `plugin`: the name that the page is switched to
        account: Option<String>,
        /// The command of its plugin, without the name of the plugin. One that changes something is refused
        command: String,
        /// The arguments, as a JSON object
        args: String,
    }
    struct Shows {
        /// The pane with the view
        pane: Option<PaneRef>,
        /// In place of a pane: the plugin whose view is a page
        plugin: Option<String>,
        /// With `plugin`: the name that the page is switched to
        account: Option<String>,
    }
    struct Did {
        /// What the plugin answered
        text: String,
    }
    struct Showed {
        /// The pane with the view
        pane: Option<PaneRef>,
        /// In place of a pane: the plugin whose view is a page
        plugin: Option<String>,
        /// With `plugin`: the name that the page is switched to
        account: Option<String>,
        /// The number of the load that it shows
        load: u64,
        /// The number of what the plugin kept, as the view has it
        kept: u64,
        /// The words that are there
        words: Option<String>,
        /// Why it cannot be drawn
        wrong: Option<String>,
    }
    struct Nothing {}
}

pub fn add_to(all: &mut Registry) {
    all.add_wait(
        VIEW,
        "Show the code of the view in a pane, and the state that it draws. 'kea pane capture' has its words",
        view,
    );
    all.add_wait(
        PICTURE,
        "Show a PNG or JPEG from the folder of the plugin whose view is in a pane",
        picture,
    );
    all.add_wait(
        ANSWER,
        "Show what a command of the plugin whose view is in a pane answers, such as the patch that the view draws",
        answer,
    );
    all.add_wait(
        PRESS,
        "Run a command of a plugin because the person pressed something in its view. Only the window does this",
        press,
    );
    all.add_wait(
        SHOWS,
        "Say what a view shows now, for 'kea pane capture'. Only the window does this",
        shows,
    );
    all.add_wait(
        FRESH,
        "Run the command that keeps a view up to date, when it does not run already. Only the window does this",
        fresh,
    );
}

// ---- Commands ----

/// The plugin of a pane, when it has a view that can be shown there.
fn plugin_of(core: &Core, pane: &PaneRef) -> Result<(PaneId, String), Refusal> {
    core.look(|model| {
        let pane = model.resolve(pane)?;
        let (view, project) = model.view_in(pane)?;
        is_on(core, &view.plugin, project)?;
        Ok((pane, view.plugin.clone()))
    })
}

/// Where a view is.
struct Place {
    /// `None`: it is a page.
    pane: Option<PaneId>,
    plugin: String,
    /// Of a page, the name that a person switched it to.
    account: Option<String>,
}

/// A page belongs to no project, so its plugin is off nowhere.
fn shown_in(
    core: &Core,
    pane: Option<PaneRef>,
    plugin: Option<String>,
    account: Option<String>,
) -> Result<Place, Refusal> {
    let (pane, plugin) = match (pane, plugin) {
        (Some(pane), None) if account.is_none() => {
            plugin_of(core, &pane).map(|(pane, plugin)| (Some(pane), plugin))?
        }
        (None, Some(plugin)) => (None, plugin),
        _ => {
            let why = "either `pane` or `plugin`, and `account` only with `plugin`";
            return refuse(Reason::InvalidParams, why);
        }
    };
    if let Some(account) = &account {
        let all = core.plugins.all.borrow();
        if !(all.get(&plugin)).is_some_and(|plugin| plugin.accounts.contains(account)) {
            let why = format!("{} is not signed in here any more", harmless(account));
            return refuse(Reason::Plugin, why);
        }
    }
    Ok(Place {
        pane,
        plugin,
        account,
    })
}

/// The view of the version that answers, or why there is none, for the person who looks at the pane.
fn found(core: &Core, name: &str) -> Result<(u64, u64, Arc<str>), Refusal> {
    let all = core.plugins.all.borrow();
    let why = match all.get(name) {
        None => format!("The plugin {name} is not here. To add it: kea plugin add <its folder>"),
        Some(plugin) => match (plugin.state.answers(), &plugin.state) {
            (Some(Version { turn, view, .. }), _) => match view {
                Some(code) => return Ok((*turn, plugin.kept, code.clone())),
                None => format!(
                    "The plugin {name} has no view. It needs a file view.tsx, and in plugin.json: \"view\": \"view.tsx\""
                ),
            },
            (None, State::Broken(why)) => format!(
                "The plugin {name} is broken: {why}. When it is mended: kea plugin load {name}"
            ),
            (None, _) => format!("The plugin {name} starts…"),
        },
    };
    refuse(Reason::Plugin, why)
}

/// Whether a new pane can have the view of this plugin. One that starts is waited for, but not for long.
pub async fn is_there(core: &Core, name: &str) -> Result<(), Refusal> {
    let _ = timeout(CHECKED_IN, until_decided(core, name)).await;
    found(core, name).map(drop)
}

/// Waits while the plugin starts. The first one can wait for Node to come.
async fn until_decided(core: &Core, name: &str) {
    let mut all = core.plugins.all.subscribe();
    let decided = |all: &BTreeMap<_, Plugin>| {
        !(all.get(name)).is_some_and(|plugin| matches!(plugin.state, State::Starting))
    };
    // The sender is in the core.
    let _ = all.wait_for(decided).await;
}

async fn view(core: Arc<Core>, asks: Which) -> Result<Answer<View>, Refusal> {
    let Which {
        pane,
        plugin,
        account,
        has,
        memory,
    } = asks;
    let place = shown_in(&core, pane, plugin, account)?;
    let Place {
        plugin, account, ..
    } = place;
    until_decided(&core, &plugin).await;
    // The number first: a state that is newer than it only comes twice.
    let (load, count, code) = found(&core, &plugin)?;
    let state = now(&core, &plugin).await;
    let memory = (memory == Some(true)).then(|| match &account {
        // The connection takes `memory` out for whoever is on another computer and is no window.
        Some(_) => memory_of(&core, &plugin, account.as_ref()),
        None => in_memory(&core, &plugin),
    });
    let memory = memory.flatten().map(|memory| {
        Hears::caller_gets_less(&core, &memory).unwrap_or_else(|| memory.to_string())
    });
    Ok(View {
        plugin,
        load,
        kept: count,
        code: (has != Some(load)).then(|| code.to_string()),
        state: state.or_else(|why| refuse(Reason::System, why))?,
        memory,
    }
    .into())
}

/// What the plugin keeps in memory only, for whoever asks now and names no account. It never goes to another computer.
fn in_memory(core: &Core, plugin: &str) -> Option<Arc<str>> {
    memory_of(core, plugin, None).filter(|_| Caller::is_here())
}

/// Whether the words of a window can have something that the caller must not get.
fn hides_memory(core: &Core, plugin: &str) -> bool {
    !Caller::is_here() && has_memory(core, plugin)
}

fn has_memory(core: &Core, plugin: &str) -> bool {
    let all = core.plugins.all.borrow();
    all.get(plugin)
        .is_some_and(|plugin| !plugin.memory.is_empty())
}

/// Only for the server itself. Without an account, that of the active one, where each window begins.
fn memory_of(core: &Core, plugin: &str, account: Option<&String>) -> Option<Arc<str>> {
    let all = core.plugins.all.borrow();
    let plugin = all.get(plugin)?;
    let account = account.or(plugin.accounts.first());
    plugin.memory.get(&account.cloned()).cloned()
}

/// What the server says of a view that cannot be drawn with what is in memory. The words of the error can have a part of
/// that, such as a key that is there twice, and other computers can read them. The pane shows them whole.
fn only_place(why: &str) -> String {
    let place = why.split(": ").next();
    let place = place.filter(|place| place.starts_with("view.tsx:"));
    let place = place.map_or(String::new(), |place| format!("{}: ", harmless(place)));
    format!(
        "{place}the view cannot be drawn with what the plugin has in memory. The words of the error can be private, so only the pane shows them"
    )
}

async fn now(core: &Core, plugin: &str) -> Result<String, String> {
    Ok((kept(core, plugin).await?).unwrap_or_else(|| "null".to_owned()))
}

async fn picture(core: Arc<Core>, asks: WhichPicture) -> Result<Answer<Picture>, Refusal> {
    let Place { plugin, .. } = shown_in(&core, asks.pane, asks.plugin, asks.account)?;
    let folder = (core.plugins.all.borrow().get(&plugin)).map(|plugin| plugin.folder.clone());
    let Some(folder) = folder else {
        return refuse(Reason::Plugin, format!("The plugin {plugin} is not here"));
    };
    let folder = PathBuf::from(OsString::from(folder));
    let read = aside(move || read_picture(&folder, &asks.name)).await;
    let bytes = read.or_else(|why| refuse(Reason::Plugin, harmless(&why)))?;
    let picture = BASE64_STANDARD.encode(bytes);
    Ok(Picture { picture }.into())
}

/// Nobody presses anything for it, so it is only for a command that changes nothing.
async fn answer(core: Arc<Core>, asks: Asked) -> Result<Answer<Did>, Refusal> {
    let place = shown_in(&core, asks.pane, asks.plugin, asks.account)?;
    let text = answer_of(&core, &place, &asks.command, &asks.args).await?;
    Ok(Did { text }.into())
}

async fn answer_of(
    core: &Core,
    place: &Place,
    command: &str,
    args: &str,
) -> Result<String, Refusal> {
    let plugin = &place.plugin;
    if (core.plugins.describe(&format!("{plugin}.{command}"))).is_some_and(|own| own.changes) {
        let why = format!(
            "'{plugin} {command}' changes something, so a view runs it only when somebody presses"
        );
        return refuse(Reason::InvalidParams, why);
    }
    run(core, place, command, args).await
}

async fn press(core: Arc<Core>, args: Press) -> Result<Answer<Did>, Refusal> {
    let place = shown_in(&core, args.pane, args.plugin, args.account)?;
    let text = run(&core, &place, &args.command, &args.args).await?;
    Ok(Did { text }.into())
}

/// The pane or the page says whose command it is, so a view reaches those of its own plugin only. The page says the
/// account too, so a view never acts with another one than the person sees.
async fn run(core: &Core, place: &Place, command: &str, args: &str) -> Result<String, Refusal> {
    let Place {
        pane,
        plugin,
        account,
    } = place;
    let Some(own) = core.plugins.describe(&format!("{plugin}.{command}")) else {
        let why = format!("{plugin} has no command '{command}'");
        return refuse(Reason::UnknownCommand, why);
    };
    let Ok(mut args) = serde_json::from_str::<Object>(args) else {
        return refuse(Reason::InvalidParams, "`args` is not a JSON object");
    };
    let named = args.get("pane").and_then(Value::as_u64);
    if named.is_some_and(|named| !Hears::caller_has_pane(core, named)) {
        return refuse(Reason::NoSuchPane, "there is no such pane");
    }
    if let Some(account) = account {
        if !own.args.iter().any(|arg| arg.name == ACCOUNT) {
            let why = format!(
                "'{plugin} {command}' takes no `{ACCOUNT}`, so it is not for a page that has some"
            );
            return refuse(Reason::InvalidParams, why);
        }
        args.insert(ACCOUNT.to_owned(), json!(account));
    }
    let mut answer = core.plugins.call(own, args, *pane).await?.result;
    Ok(match answer.remove("text") {
        Some(Value::String(text)) => Hears::caller_gets_less(core, &text).unwrap_or(text),
        _ => String::new(),
    })
}

/// The window does not wait for it: what is new comes with the state.
async fn fresh(core: Arc<Core>, args: Shows) -> Result<Answer<Nothing>, Refusal> {
    let place = shown_in(&core, args.pane, args.plugin, args.account)?;
    let asks = {
        let all = core.plugins.all.borrow();
        let version = all
            .get(&place.plugin)
            .and_then(|plugin| plugin.state.answers());
        version.and_then(|version| {
            let mut all = (version.refreshes.lock()).unwrap_or_else(PoisonError::into_inner);
            let runs = all.entry(place.account.clone()).or_default().clone();
            // Another window asked for it just before.
            let runs = runs.try_lock_owned().ok()?;
            Some((version.turn, version.fresh.clone()?.command, runs))
        })
    };
    if let Some((turn, command, runs)) = asks {
        tokio::spawn(async move {
            let ran = run(&core, &place, &command, "{}").await;
            drop(runs);
            if let Err(Refusal { why, .. }) = ran {
                (core.plugins).fails_by_itself(
                    &place.plugin,
                    turn,
                    harmless(&format!("{command}: {why}")),
                );
            }
        });
    }
    Ok(Nothing {}.into())
}

async fn shows(core: Arc<Core>, args: Showed) -> Result<Answer<Nothing>, Refusal> {
    let Place { pane, plugin, .. } = shown_in(&core, args.pane, args.plugin, args.account)?;
    let says = match (args.words, args.wrong) {
        (Some(words), None) if words.len() <= MOST_WORDS => Says::Words(words),
        (None, Some(why)) if why.len() <= MOST_WORDS => Says::Wrong(why),
        _ => {
            let why = "either `words` or `wrong`, of at most 256 KB";
            return refuse(Reason::InvalidParams, why);
        }
    };
    if let Says::Wrong(why) = &says {
        let why = match has_memory(&core, &plugin) {
            true => only_place(why),
            false => harmless(why),
        };
        core.plugins.fails_by_itself(&plugin, args.load, why);
    }
    // Only panes are captured. The words of a window on another computer are without the memory.
    let Some(pane) = pane.filter(|_| !hides_memory(&core, &plugin)) else {
        return Ok(Nothing {}.into());
    };
    let (load, kept) = (args.load, args.kept);
    let mut shown = (core.plugins.shown.lock()).unwrap_or_else(PoisonError::into_inner);
    shown.retain(|pane, _| core.look(|model| model.view_in(*pane).is_ok()));
    shown.insert(pane, Shown { load, kept, says });
    Ok(Nothing {}.into())
}

/// The words of the view in a pane, and what to say about them. A window that shows it said them. Else they are made
/// here, as if somebody just opened it.
pub async fn capture(core: &Core, pane: PaneId) -> Result<(Vec<String>, Vec<String>), Refusal> {
    let plugin = plugin_of(core, &PaneRef::Id(pane));
    let found = plugin.and_then(|(_, plugin)| Ok((found(core, &plugin)?, plugin)));
    let ((load, count, code), plugin) = match found {
        Ok(found) => found,
        // This is what the pane shows.
        Err(refusal) => return Ok((rows(&refusal.why), Vec::new())),
    };
    let shown = {
        let shown = (core.plugins.shown.lock()).unwrap_or_else(PoisonError::into_inner);
        let shown = shown.get(&pane);
        let shown = shown.filter(|shown| (shown.load, shown.kept) == (load, count));
        let shown = shown.filter(|_| !hides_memory(core, &plugin));
        shown.map(|shown| shown.says.clone())
    };
    match shown {
        Some(Says::Words(words)) => return Ok((rows(&words), Vec::new())),
        Some(Says::Wrong(why)) => {
            let says = format!("the view cannot be drawn: {}", harmless(&why));
            return Ok((Vec::new(), vec![says]));
        }
        None => {}
    }
    let state = now(core, &plugin).await;
    let state = state.or_else(|why| refuse(Reason::System, why))?;
    let memory = in_memory(core, &plugin);
    match check(core, &code, vec![state], memory, None).await {
        Checked::Words(words) => {
            let says = match hides_memory(core, &plugin) {
                true => {
                    "this is without what the plugin keeps in memory: that stays on its computer"
                }
                false => "no window showed this yet, so it is as when somebody opens it",
            };
            Ok((rows(&words), vec![says.to_owned()]))
        }
        Checked::Wrong(why) => {
            let says = format!("the view cannot be drawn: {why}");
            Ok((Vec::new(), vec![says]))
        }
        Checked::Not(why) => refuse(
            Reason::System,
            format!("no window shows this now, and {why}"),
        ),
    }
}

fn rows(words: &str) -> Vec<String> {
    words.lines().map(harmless).collect()
}

// ---- The check ----

/// Draws a view once with each of these states, in a process of its own. `memory`: what the plugin keeps in memory only,
/// for the last one. `folder`: its pictures must be there.
async fn check(
    core: &Core,
    code: &str,
    states: Vec<String>,
    memory: Option<Arc<str>>,
    folder: Option<&Path>,
) -> Checked {
    #[derive(Deserialize)]
    struct Ran {
        #[serde(flatten)]
        says: Says,
        #[serde(default)]
        pictures: Vec<String>,
    }
    let app = core.starter.binary.with_file_name(APP);
    if !app.is_file() {
        return Checked::Not(format!("'{APP}' is not beside 'kea'"));
    }
    let mut command = Command::new(app);
    command.arg("--check-view").env_clear().kill_on_drop(true);
    (command.stdin(Stdio::piped()).stdout(Stdio::piped())).stderr(Stdio::null());
    sys::leave_no_core(command.as_std_mut());
    let asks = json!({ "code": code, "states": states, "memory": memory.as_deref() }).to_string();
    let checks = async {
        let mut child = command.spawn()?;
        let mut to = child.stdin.take().expect("it is a pipe");
        // When it reads nothing, it says nothing that counts either.
        let _ = to.write_all(asks.as_bytes()).await;
        drop(to);
        child.wait_with_output().await
    };
    match timeout(CHECKED_IN, checks).await {
        // In the window, both of these would end or stop all of Kea.
        Err(_) => Checked::Wrong(
            "it gave no answer in 10 seconds. Look for a loop without an end, or a regular expression that takes very long, such as /(a+)+$/"
                .to_owned(),
        ),
        Ok(Err(e)) => Checked::Not(format!("'{APP}' does not run: {e}")),
        Ok(Ok(ran)) if ran.status.signal().is_some() => Checked::Wrong(
            "its code ended the program that checks it. Something in it can be too deep, such as thousands of brackets in each other"
                .to_owned(),
        ),
        Ok(Ok(ran)) => match serde_json::from_slice(&ran.stdout) {
            Ok(Ran {
                says: Says::Words(words),
                pictures,
            }) => {
                let folder = folder.map(Path::to_owned);
                let missing = aside(move || {
                    let folder = folder?;
                    let mut all = pictures.iter();
                    all.find_map(|name| read_picture(&folder, name).err())
                });
                match missing.await {
                    Some(why) => {
                        Checked::Wrong(harmless(&format!("a <picture> of the view: {why}")))
                    }
                    None => Checked::Words(words),
                }
            }
            Ok(Ran {
                says: Says::Wrong(why),
                ..
            }) => Checked::Wrong(harmless(&why)),
            Err(_) => Checked::Not(format!("'{APP}' is of an older Kea ({})", ran.status)),
        },
    }
}

/// For a load: with nothing, as a plugin begins, and with what it kept. The words are for nobody. Gives what the person
/// should know.
pub async fn check_new(
    core: &Core,
    name: &str,
    code: &str,
    folder: &Path,
) -> Result<Vec<String>, String> {
    let nothing = "null".to_owned();
    let memory = memory_of(core, name, None);
    let mut states = vec![nothing.clone()];
    let state = Some(now(core, name).await?);
    states.extend(state.filter(|state| *state != nothing || memory.is_some()));
    let is_private = has_memory(core, name);
    match check(core, code, states, memory, Some(folder)).await {
        Checked::Words(_) => Ok(Vec::new()),
        Checked::Wrong(why) if is_private => Err(only_place(&why)),
        Checked::Wrong(why) => Err(why),
        Checked::Not(why) => Ok(vec![format!("the view is not checked: {why}")]),
    }
}

// ---- The state ----

/// Gives the clients what can be shown, as part of the state.
pub(super) async fn tell(core: Weak<Core>, mut all: watch::Receiver<BTreeMap<String, Plugin>>) {
    /// Many changes in a moment are one.
    const EACH: Duration = Duration::from_millis(50);
    // An error: the server ends.
    while all.changed().await.is_ok() {
        let views = (all.borrow_and_update().iter())
            .filter_map(|(name, plugin)| {
                let version = plugin.state.answers()?;
                version.view.as_ref()?;
                Some(PluginView {
                    plugin: name.clone(),
                    load: version.turn,
                    kept: plugin.kept,
                    memory: !plugin.memory.is_empty(),
                    off: plugin.off.clone(),
                    page: version.page.clone(),
                    every: version.fresh.as_ref().map(|fresh| fresh.every),
                    accounts: plugin.accounts.clone(),
                })
            })
            .collect();
        let Some(core) = core.upgrade() else { return };
        core.learn(|model| model.views = views);
        drop(core);
        sleep(EACH).await;
    }
}
