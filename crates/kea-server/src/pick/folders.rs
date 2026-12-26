//! The folders in a folder, for somebody who looks for one to open as a project.

use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kea_protocol::client::PickRow;
use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use tokio::sync::{Semaphore, SemaphorePermit, mpsc};
use tokio::time::{timeout, timeout_at};

use super::harmless;
use crate::model::{Refusal, refuse};

/// The most folders, and about the most bytes of them, far below what a message can have.
const MOST: usize = 5000;
const BYTES: usize = 1 << 20;
/// A folder with more in it than one can read in this time is cut.
const TIME: Duration = Duration::from_secs(1);
/// A disk that needs longer does not answer.
const ANSWERS: Duration = Duration::from_secs(2);
/// Links can lead to another disk. The folders beside them wait only so long for that one.
const LINKS: Duration = Duration::from_millis(500);

/// A thread waits for the disk, and one that does not answer keeps its thread. So there are not more than these.
static PLACES: Semaphore = Semaphore::const_new(64);
/// The same for the links. One dead link in the home folder keeps a thread at each look there, and must not take
/// the places of the folders that answer. Without a place here, links do not show.
static LINK_PLACES: Semaphore = Semaphore::const_new(64);

pub struct Folders {
    /// The whole path of the folder that they are in.
    pub folder: PathBuf,
    /// By their names.
    pub rows: Vec<PickRow>,
    /// There can be more.
    pub is_cut: bool,
}

/// `folder`: a whole path. `~` at its start is `home`. `all`: also those with a dot at the front.
pub async fn of(folder: PathBuf, home: &Path, all: bool) -> Result<Folders, Refusal> {
    let folder = match folder.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => folder,
    };
    if !folder.is_absolute() {
        return refuse(Reason::InvalidParams, "`folder` must be a whole path");
    }
    let Ok(place) = PLACES.try_acquire() else {
        let why = "too many folders do not answer. Try again later";
        return refuse(Reason::NoRoom, why);
    };
    let link_place = LINK_PLACES.try_acquire().ok();
    let (tell, mut told) = mpsc::unbounded_channel();
    // Not of the runtime: that would wait for it at the end of the server.
    let started = thread::Builder::new()
        .name("folders".to_owned())
        .spawn(move || {
            read(folder, all, (place, link_place), |found| {
                tell.send(found).is_ok()
            });
        });
    if let Err(e) = started {
        return refuse(Reason::System, format!("cannot start a thread: {e}"));
    }
    let mut found = match timeout(ANSWERS, told.recv()).await {
        Ok(Some(Found::Folders(folders))) => folders,
        Ok(Some(Found::Not(why))) => {
            return match why.kind() {
                ErrorKind::NotFound | ErrorKind::NotADirectory => {
                    refuse(Reason::Folder, "there is no such folder")
                }
                ErrorKind::PermissionDenied => {
                    refuse(Reason::Folder, "you may not read this folder")
                }
                _ => refuse(Reason::System, format!("cannot read this folder: {why}")),
            };
        }
        Ok(Some(Found::Link(_)) | None) => {
            return refuse(Reason::System, "cannot read this folder");
        }
        Err(_) => return refuse(Reason::NoAnswer, "the disk of this folder does not answer"),
    };
    let until = tokio::time::Instant::now() + LINKS;
    loop {
        match timeout_at(until, told.recv()).await {
            Ok(Some(Found::Link(row))) => found.rows.push(row),
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {
                found.is_cut = true;
                break;
            }
        }
    }
    (found.rows).sort_by_cached_key(|row| (row.text.to_lowercase(), row.text.clone()));
    Ok(found)
}

/// What the thread says: one of the first two, and then each link that leads to a folder.
enum Found {
    Not(io::Error),
    Folders(Folders),
    Link(PickRow),
}

/// `tell` gives whether somebody still listens.
fn read(
    folder: PathBuf,
    all: bool,
    (place, link_place): (SemaphorePermit, Option<SemaphorePermit>),
    tell: impl Fn(Found) -> bool,
) {
    let mut links = Vec::new();
    let found = match folders(folder, all, &mut links) {
        Ok(mut folders) => {
            if link_place.is_none() && !links.is_empty() {
                links.clear();
                folders.is_cut = true;
            }
            Found::Folders(folders)
        }
        Err(why) => Found::Not(why),
    };
    drop(place);
    if !tell(found) {
        return;
    }
    for link in links {
        // This can wait for ever.
        let is_folder = fs::metadata(&link).is_ok_and(|link| link.is_dir());
        if is_folder && !tell(Found::Link(row(link))) {
            return;
        }
    }
}

fn folders(folder: PathBuf, all: bool, links: &mut Vec<PathBuf>) -> io::Result<Folders> {
    // Behind a link, only the system can say what `..` is.
    let folder = match folder.components().any(|part| part == Component::ParentDir) {
        true => folder.canonicalize()?,
        false => folder.components().collect(),
    };
    let until = Instant::now() + TIME;
    let (mut rows, mut bytes, mut is_cut) = (Vec::new(), 0, false);
    for entry in fs::read_dir(&folder)? {
        if rows.len() + links.len() >= MOST || bytes >= BYTES || Instant::now() >= until {
            is_cut = true;
            break;
        }
        // One that went meanwhile.
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let is_hidden = entry.file_name().as_encoded_bytes().starts_with(b".");
        if (is_hidden && !all) || !(kind.is_dir() || kind.is_symlink()) {
            continue;
        }
        let path = entry.path();
        bytes += path.as_os_str().len() + entry.file_name().len();
        match kind.is_dir() {
            true => rows.push(row(path)),
            false => links.push(path),
        }
    }
    Ok(Folders {
        folder,
        rows,
        is_cut,
    })
}

fn row(folder: PathBuf) -> PickRow {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    PickRow {
        text: harmless(&name),
        marks: Vec::new(),
        detail: None,
        file: Text::from(OsString::from(folder)),
        line: None,
        column: None,
    }
}
