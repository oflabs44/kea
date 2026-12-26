//! Gets the parsers for the finer colours of a language, after a yes of the person. `colours.lua` asks and uses them.

use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use kea_nvim::Value;
use tokio::process::Command;
use tokio::time::timeout;

use crate::core::Core;
use crate::nvim::{self, Nvim};
use crate::{editor, environment};

const GET: &str = include_str!("colours_get.lua");
/// For a slow network and a slow machine. Mostly it takes less than one.
const LONGEST: Duration = Duration::from_secs(15 * 60);

/// Gets them, and tells every editor. `name`: of the language, for a person.
pub async fn get(core: Arc<Core>, nvim: Nvim, name: String, parsers: Vec<String>) {
    let why = {
        // One after the other: they use the same folders.
        let _turn = core.colours.lock().await;
        run(&core, &parsers).await.err()
    };
    if why.is_none() {
        for editor in core.editors() {
            editor.tells("colours_there", vec![]);
        }
    }
    let why = why.map_or(Value::Nil, Value::from);
    nvim.tell(
        "nvim_exec_lua",
        nvim::lua("colours_done", vec![name.into(), why]),
    );
}

/// In a Neovim of its own, so that an error or a compiler that hangs is not in the one of the person.
async fn run(core: &Core, parsers: &[String]) -> Result<(), String> {
    let (login, _) = core.login.get().await;
    let env = environment::for_editor(&login, &core.starter);
    let program = editor::find(&env, Path::new("/")).await;
    let program = program.map_err(|refusal| refusal.why)?;
    let script = core.starter.folder.join("colours.lua");
    std::fs::write(&script, GET).map_err(|e| e.to_string())?;
    let mut command = Command::new(OsString::from(program));
    command.args(["--clean", "--headless", "-l"]).arg(&script);
    command.args(parsers).env_clear();
    let env = env.0.into_iter();
    command.envs(env.map(|(name, value)| (OsString::from(name), OsString::from(value))));
    // It ends its whole group when the other end of its input closes: after the time here, or with this server.
    command.process_group(0).stdin(Stdio::piped());
    command.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let _holds = child.stdin.take();
    let Ok(out) = timeout(LONGEST, child.wait_with_output()).await else {
        return Err("it took too long.".to_owned());
    };
    let out = out.map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let why = said.lines().find_map(|line| line.strip_prefix("KEA "));
    Err(why.unwrap_or("it ended in the middle.").to_owned())
}
