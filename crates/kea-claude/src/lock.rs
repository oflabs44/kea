//! The lock file `~/.claude/ide/<port>.lock`, by which Claude Code finds the port and its token.
//!
//! Claude Code also looks there when `CLAUDE_CONFIG_DIR` names another folder, so one file is enough for several
//! accounts.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The field that says which Kea wrote a lock file: the folder of its profile. Claude Code does not read it.
const MARK: &str = "kea";

pub struct Lock {
    pub port: u16,
    pub token: String,
    path: PathBuf,
    /// The folder of the profile.
    folder: PathBuf,
}

impl Lock {
    /// Listens on the port of the last server when it is free, and else on another one.
    pub fn take(home: &Path, folder: &Path, token: String) -> io::Result<(TcpListener, Lock)> {
        let last = last_port(folder);
        let again = last.and_then(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok());
        let listener = match again {
            Some(listener) => listener,
            None => {
                tidy(home, folder);
                TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            }
        };
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        if last != Some(port) {
            write(&port_file(folder), port.to_string().as_bytes())?;
        }
        let lock = Lock {
            port,
            token,
            path: path(home, port),
            folder: folder.to_owned(),
        };
        lock.write()?;
        Ok((listener, lock))
    }

    pub fn keep(&self) {
        if !self.path.exists() {
            // Without the file, Claude Code runs without the link.
            let _ = self.write();
        }
    }

    fn write(&self) -> io::Result<()> {
        let ide = self.path.parent().unwrap_or(&self.path);
        if !ide.parent().is_some_and(Path::is_dir) {
            // Nobody used Claude Code here yet. Its folder is not Kea's to make.
            return Ok(());
        }
        match DirBuilder::new().mode(0o700).create(ide) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        if fs::metadata(ide)?.mode() & 0o022 != 0 {
            return Err(io::Error::other(format!(
                "other users may write in {}",
                ide.display()
            )));
        }
        let body = json!({
            "pid": std::process::id(),
            // None: a Claude Code outside of Kea must not take this for the editor of its folder. In a pane, the
            // variable leads to the port.
            "workspaceFolders": [],
            "ideName": "Kea",
            "transport": "ws",
            "authToken": self.token,
            MARK: self.folder,
        });
        write(&self.path, body.to_string().as_bytes())
    }

    /// Only its own: another server can have the port by now.
    pub fn remove(&self) {
        if read(&self.path).is_some_and(|lock| lock["authToken"] == self.token) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Removes the lock file of the last server of this profile. The caller is the only one now.
pub fn tidy(home: &Path, folder: &Path) {
    let Some(path) = last_port(folder).map(|port| path(home, port)) else {
        return;
    };
    // Another editor can have got the port.
    if read(&path).is_some_and(|lock| lock[MARK] == json!(folder)) {
        let _ = fs::remove_file(&path);
    }
}

fn path(home: &Path, port: u16) -> PathBuf {
    home.join(format!(".claude/ide/{port}.lock"))
}

fn port_file(folder: &Path) -> PathBuf {
    folder.join("claude-port")
}

fn last_port(folder: &Path) -> Option<u16> {
    let text = fs::read_to_string(port_file(folder)).ok()?;
    text.trim().parse().ok().filter(|port| *port >= 1024)
}

fn read(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Whole or not at all, and only for the person.
fn write(path: &Path, body: &[u8]) -> io::Result<()> {
    let new = path.with_extension(format!("{}.new", std::process::id()));
    let _ = fs::remove_file(&new);
    let mut options = OpenOptions::new();
    let written = (options.write(true).create_new(true).mode(0o600).open(&new))
        .and_then(|mut file: File| file.write_all(body))
        .and_then(|()| fs::rename(&new, path));
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}
