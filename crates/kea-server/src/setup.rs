//! The file with the person's setup for Kea's Neovim. `docs/editor-setup.md` is for them.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use kea_protocol::text::{Environment, Text};
use tokio::time::timeout;

/// What stands in the file at first: comments only.
const FIRST: &str = include_str!("init.lua");
/// A home on a network drive that is gone must not hold up an editor.
const PATIENCE: Duration = Duration::from_secs(1);

/// The file, in the folder that Neovim finds with this environment. Kea writes it once, when there is none, and never
/// changes it. When it cannot be written, the editor works all the same. `None`: there is no home, or it does not answer.
pub async fn file(env: &Environment) -> Option<PathBuf> {
    let variable = |name: &str| {
        let mut all = env.0.iter().rev();
        let found = all.find(|(key, _)| matches!(key, Text::Utf8(key) if key == name));
        let value = found.map(|(_, value)| OsString::from(value.clone()));
        value.filter(|value| !value.is_empty())
    };
    let config = match variable("XDG_CONFIG_HOME") {
        Some(config) => PathBuf::from(config),
        None => PathBuf::from(variable("HOME")?).join(".config"),
    };
    let folder = config.join(variable("NVIM_APPNAME")?);
    let found = tokio::task::spawn_blocking(move || {
        let old = folder.join("init.vim");
        if old.exists() {
            return old;
        }
        let file = folder.join("init.lua");
        let _ = fs::create_dir_all(&folder);
        // Never over a file that exists, also when two start at the same time.
        if let Ok(mut new) = OpenOptions::new().write(true).create_new(true).open(&file) {
            let _ = new.write_all(FIRST.as_bytes());
        }
        file
    });
    timeout(PATIENCE, found).await.ok()?.ok()
}
