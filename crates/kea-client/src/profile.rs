//! Where Kea keeps what belongs to a profile: the one place that knows.

use std::env;
use std::ffi::OsString;
use std::path::PathBuf;

/// The name of a Kea that shares nothing with another one of the same user.
pub struct Profile(String);

/// Until Kea is ready for daily work, at the end of milestone G.
const DEFAULT: &str = "dev";

impl Profile {
    /// `asked` is the one of `--profile`, which wins over `KEA_PROFILE`.
    pub fn choose(asked: Option<OsString>) -> Result<Profile, String> {
        let set = || env::var_os("KEA_PROFILE").filter(|name| !name.is_empty());
        let name = asked.or_else(set).unwrap_or_else(|| DEFAULT.into());
        // It becomes a part of a path.
        let is_fine = |name: &&str| {
            let fine = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-');
            !name.is_empty() && name.bytes().all(fine)
        };
        match name.to_str().filter(is_fine) {
            Some(name) => Ok(Profile(name.to_owned())),
            None => Err("a profile has only the letters a to z, digits, and '-'".to_owned()),
        }
    }

    pub fn name(&self) -> &str {
        &self.0
    }

    /// The folder with the state and the socket, the same on Linux and macOS. Keep it short: the
    /// path of a socket has at most 107 bytes on Linux and 103 on macOS, and the workers will have
    /// theirs in folders below this one. Name those by an ID and not by the project's name: on
    /// macOS, this folder already takes about 47 of the 103 bytes.
    ///
    /// Not in `XDG_RUNTIME_DIR`: macOS has none, and a command that comes over SSH may not.
    pub fn folder(&self) -> Result<PathBuf, String> {
        let state = env::var_os("XDG_STATE_HOME").map(PathBuf::from);
        let state = match state.filter(|path| path.is_absolute()) {
            Some(state) => state,
            None => home()?.join(".local/state"),
        };
        Ok(state.join(format!("kea-{}", self.0)))
    }

    pub fn socket(&self) -> Result<PathBuf, String> {
        Ok(self.folder()?.join("socket"))
    }
}

pub fn home() -> Result<PathBuf, String> {
    (env::home_dir().filter(|home| home.is_absolute()))
        .ok_or_else(|| "this user has no home folder".to_owned())
}
