//! A PNG of the view in a pane, also when no window shows it. The program of the window draws it, as for the check.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use kea_protocol::rpc::Reason;
use kea_protocol::state::PaneId;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;

use super::{APP, CHECKED_IN, Place, answer_of, found, in_memory, now, plugin_of, until_decided};
use crate::core::Core;
use crate::messages::Caller;
use crate::model::{PaneRef, Refusal, refuse};
use crate::pick::harmless;
use crate::plugin::aside;
use crate::plugin::manifest::read_picture;
use crate::sys;

/// Of the PNG in base64. An answer has at most 4 MiB.
const MOST: usize = 3 << 20;
/// Of the pictures that one view gets, as the window keeps at most so many.
const MOST_PICTURES: usize = 100;

/// How the picture should be. Without a value, the program of the window takes its own.
pub struct Looks {
    pub theme: Option<String>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    /// In the place of all that the plugin keeps, as JSON. The memory is then `null`.
    pub state: Option<String>,
}

/// What the program says.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Says {
    Png(String),
    Need(Vec<String>),
    /// The command whose answer is the patch of its diff.
    Asks {
        command: String,
        args: String,
    },
    /// The view cannot be drawn.
    Wrong(String),
    /// There is no picture for another reason.
    Not(String),
}

/// The PNG of the view as it is now, in base64. Nothing is pressed.
pub async fn still(core: &Core, pane: PaneId, looks: Looks) -> Result<String, Refusal> {
    let (_, plugin) = plugin_of(core, &PaneRef::Id(pane))?;
    let place = Place {
        pane: Some(pane),
        plugin: plugin.clone(),
        account: None,
    };
    until_decided(core, &plugin).await;
    let (_, _, code) = found(core, &plugin)?;
    let (state, memory) = match looks.state {
        // An example has nothing real in it.
        Some(state) if serde_json::from_str::<Value>(&state).is_ok() => (state, None),
        Some(_) => return refuse(Reason::InvalidParams, "`state` is not JSON"),
        None => {
            let state = now(core, &plugin).await;
            let state = state.or_else(|why| refuse(Reason::System, why))?;
            (state, in_memory(core, &plugin))
        }
    };
    let folder = (core.plugins.all.borrow().get(&plugin)).map(|plugin| plugin.folder.clone());
    let Some(folder) = folder else {
        return refuse(Reason::Plugin, format!("The plugin {plugin} is not here"));
    };
    let folder = PathBuf::from(OsString::from(folder));
    let mut asks = json!({
        "profile": core.starter.profile,
        "code": &*code,
        "state": state,
        "memory": memory.as_deref(),
        "theme": looks.theme,
        "width": looks.width,
        "height": looks.height,
    });
    let app = core.starter.binary.with_file_name(APP);
    // A run says what the view needs, and the next one has it: its pictures, and its patch.
    for _ in 0..3 {
        let says = run(&app, &asks).await;
        match says.or_else(|why| refuse(Reason::System, why))? {
            Says::Png(png) if png.len() <= MOST => return Ok(png),
            Says::Png(_) => {
                let why = "the picture is too large: give a smaller `width` or `height`";
                return refuse(Reason::InvalidParams, why);
            }
            Says::Need(names) => asks["pictures"] = pictures(&folder, names).await,
            Says::Asks { command, args } => {
                // A picture is for all who may read, and a command of a plugin is not.
                let answer = match Caller::is_limited() {
                    true => refuse(
                        Reason::NotAllowed,
                        "a computer that may only read gets no patch",
                    ),
                    false => answer_of(core, &place, &command, &args).await,
                };
                asks["patch"] = match answer {
                    Ok(text) => json!({ "text": text }),
                    Err(refusal) => json!({ "not": harmless(&refusal.why) }),
                };
            }
            Says::Wrong(why) => {
                let why = format!("the view cannot be drawn: {}", harmless(&why));
                return refuse(Reason::Plugin, why);
            }
            Says::Not(why) => return refuse(Reason::InvalidParams, harmless(&why)),
        }
    }
    let why = format!("'{APP}' asks for the same again and again");
    refuse(Reason::System, why)
}

async fn pictures(folder: &Path, names: Vec<String>) -> Value {
    let folder = folder.to_owned();
    let read = aside(move || {
        let read = |(nth, name): (usize, String)| {
            let bytes = match nth < MOST_PICTURES {
                true => read_picture(&folder, &name),
                false => Err("a view shows at most 100 pictures".to_owned()),
            };
            let one = match bytes {
                Ok(bytes) => json!({ "picture": BASE64_STANDARD.encode(bytes) }),
                Err(why) => json!({ "not": harmless(&why) }),
            };
            (name, one)
        };
        let all: BTreeMap<_, _> = names.into_iter().enumerate().map(read).collect();
        json!(all)
    });
    read.await
}

async fn run(app: &Path, asks: &Value) -> Result<Says, String> {
    if !app.is_file() {
        return Err(format!("'{APP}' is not beside 'kea'"));
    }
    let mut command = Command::new(app);
    command.arg("--picture-view").env_clear().kill_on_drop(true);
    // Where the settings, the themes, and the fonts of the person are.
    for name in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    // Rune paints on the CPU then. So it needs no graphics card, and is the same on each machine.
    command.env("RUNE_CPU_FIRST", "only");
    (command.stdin(Stdio::piped()).stdout(Stdio::piped())).stderr(Stdio::null());
    sys::leave_no_core(command.as_std_mut());
    let asks = asks.to_string();
    let draws = async {
        let mut child = command.spawn()?;
        let mut to = child.stdin.take().expect("it is a pipe");
        // When it reads nothing, it says nothing that counts either.
        let _ = to.write_all(asks.as_bytes()).await;
        drop(to);
        child.wait_with_output().await
    };
    match timeout(CHECKED_IN, draws).await {
        Err(_) => Err(format!("'{APP}' gave no picture in 10 seconds")),
        Ok(Err(e)) => Err(format!("'{APP}' does not run: {e}")),
        Ok(Ok(ran)) => serde_json::from_slice(&ran.stdout).map_err(|_| {
            format!(
                "'{APP}' gave no picture: it failed, or is of an older Kea ({})",
                ran.status
            )
        }),
    }
}
