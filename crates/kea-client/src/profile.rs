//! Where Kea keeps what belongs to a profile: the one place that knows.

use std::env;
use std::ffi::OsString;
use std::path::PathBuf;

/// The name of a Kea that shares nothing with another one of the same user.
#[derive(Clone)]
pub struct Profile(String);

/// The Kea of the person is `main`. A debug build is one that somebody works on, so it stays away from that.
const DEFAULT: &str = if cfg!(debug_assertions) {
    "dev"
} else {
    "main"
};

impl Profile {
    /// `asked` is the one of `--profile`, which wins over `KEA_PROFILE`.
    pub fn choose(asked: Option<OsString>) -> Result<Profile, String> {
        let set = || env::var_os("KEA_PROFILE").filter(|name| !name.is_empty());
        let name = asked.or_else(set).unwrap_or_else(|| DEFAULT.into());
        Profile::named(&name.to_string_lossy())
    }

    pub(crate) fn named(name: &str) -> Result<Profile, String> {
        // It becomes a part of a path.
        let fine = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-');
        match !name.is_empty() && name.bytes().all(fine) {
            true => Ok(Profile(name.to_owned())),
            false => Err("a profile has only the letters a to z, digits, and '-'".to_owned()),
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
        self.in_folder("XDG_STATE_HOME", ".local/state")
    }

    /// The settings that the person writes. The file need not be there.
    pub fn settings(&self) -> Result<PathBuf, String> {
        self.of_the_person("settings.toml")
    }

    /// What the person tells each orchestrator, at its start. The file need not be there.
    pub fn orchestrator_rules(&self) -> Result<PathBuf, String> {
        self.of_the_person("orchestrator.md")
    }

    /// The keys of the window. The app writes the file once, and then it is the person's.
    pub fn keys(&self) -> Result<PathBuf, String> {
        self.of_the_person("keys.toml")
    }

    /// The folder with the themes that the person has. It need not be there.
    pub fn themes(&self) -> Result<PathBuf, String> {
        self.of_the_person("themes")
    }

    /// The folder with the logos that the person has for agents. It need not be there.
    pub fn logos(&self) -> Result<PathBuf, String> {
        self.of_the_person("logos")
    }

    fn of_the_person(&self, name: &str) -> Result<PathBuf, String> {
        let folder = self.in_folder("XDG_CONFIG_HOME", ".config")?;
        Ok(folder.join(name))
    }

    fn in_folder(&self, variable: &str, or: &str) -> Result<PathBuf, String> {
        let set = env::var_os(variable).map(PathBuf::from);
        let around = match set.filter(|path| path.is_absolute()) {
            Some(folder) => folder,
            None => home()?.join(or),
        };
        Ok(around.join(format!("kea-{}", self.0)))
    }

    /// The `kea` that belongs to the server of this machine: a link that the server makes when it starts.
    pub fn kea(&self) -> Result<PathBuf, String> {
        Ok(self.folder()?.join("bin/kea"))
    }

    pub fn socket(&self) -> Result<PathBuf, String> {
        Ok(self.folder()?.join("socket"))
    }
}

pub fn home() -> Result<PathBuf, String> {
    (env::home_dir().filter(|home| home.is_absolute()))
        .ok_or_else(|| "this user has no home folder".to_owned())
}
