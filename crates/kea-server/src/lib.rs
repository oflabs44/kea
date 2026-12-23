//! The server: it keeps the projects, tabs, and panes, and does every command.
//!
//! - One [`core::Core`] owns the state. Every change is a command, and goes through one function.
//! - Each connection has a task of its own, which only waits for its own client.
//! - One thread writes the state to disk.

mod commands;
mod connection;
mod core;
mod file;
mod model;
mod registry;
#[expect(
    unsafe_code,
    reason = "the system's calls: all of them are in this file"
)]
mod sys;

use std::fs::{self, DirBuilder, File, Permissions, TryLockError};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::core::Core;

pub struct Config {
    /// The folder of this profile, which nothing else uses. The server makes it, listens on
    /// `socket` in it, and keeps the state there. A lock on it keeps a second server away.
    pub folder: PathBuf,
    /// The folder of a pane when nothing else says one.
    pub home: PathBuf,
}

/// Is the server of a profile, until the process ends.
pub fn run(config: Config) -> io::Result<()> {
    let Config { folder, home } = config;
    // First, while this process has one thread and no file of its own.
    sys::keep_descriptors_from_children()?;
    private_folder(&folder)?;
    let lock = File::open(&folder)?;
    lock.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => io::Error::other("this profile already has a server"),
        TryLockError::Error(e) => e,
    })?;
    let state = file::load(&folder)?;
    let core = Arc::new(Core::new(state, &folder, home)?);
    let socket = folder.join("socket");
    let listener = listen(&socket)?;
    // Whoever started it can have closed the output.
    let _ = writeln!(io::stdout(), "Kea listens on {}", socket.display());

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let listener = tokio::net::UnixListener::from_std(listener)?;
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    tokio::spawn(connection::serve(core.clone(), stream));
                }
                // Out of descriptors, most likely: not again at once.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    })
}

/// Makes the folder, or checks that no other user can look into the one that is there. Adapted
/// from Kea v1 (`src/control.rs`, see `NOTICE.md`).
fn private_folder(folder: &Path) -> io::Result<()> {
    if let Some(parent) = folder.parent() {
        fs::create_dir_all(parent)?;
    }
    match DirBuilder::new().mode(0o700).create(folder) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        made => return made,
    }
    let found = fs::symlink_metadata(folder)?;
    if found.is_dir() && found.permissions().mode() & 0o077 == 0 {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{} must be a folder that only you can open (mode 0700)",
        folder.display()
    )))
}

fn listen(socket: &Path) -> io::Result<UnixListener> {
    let address = SocketAddr::from_pathname(socket).map_err(|_| {
        io::Error::other(format!(
            "the path is too long for a socket: {}",
            socket.display()
        ))
    })?;
    // The lock says for sure that no server lives, so its socket can go. Nothing else can.
    if fs::symlink_metadata(socket).is_ok_and(|file| file.file_type().is_socket()) {
        fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind_addr(&address)?;
    // The folder already keeps other users out.
    fs::set_permissions(socket, Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}
