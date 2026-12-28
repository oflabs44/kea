//! Copies files of this machine to a server, for a terminal there: those of a person to another machine, and an image of
//! the clipboard, which has no file yet, also to this one. They go in small pieces, each after
//! the answer to the one before, so that what somebody types never waits behind a large file.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use kea_protocol::client::{Ask, DROP_PIECE, DropFile, DropId, MOST_DROPPED, PaneName};
use kea_protocol::rpc::Reason;
use kea_protocol::worker::{Done, ProgramId};
use tokio::task::spawn_blocking;

use crate::{Connection, Error};

/// What goes there.
pub enum What {
    Files(Vec<PathBuf>),
    /// It has no file here.
    Image {
        name: String,
        bytes: Vec<u8>,
    },
}

/// `program`: the one that the person meant. `there`: the name of the other machine. `percent` hears how much is
/// there. An error is for the person.
pub async fn copy(
    connection: &Connection,
    (pane, program): (PaneName, Option<ProgramId>),
    what: What,
    there: &str,
    percent: impl Fn(u64),
) -> Result<(), String> {
    let (files, bytes) = match what {
        What::Files(files) => {
            let read = spawn_blocking(move || read(&files)).await;
            read.map_err(|e| e.to_string())??
        }
        What::Image { name, bytes } => {
            let size = bytes.len() as u64;
            (vec![DropFile { name, size }], bytes)
        }
    };
    let failed = |error, is_last| match error {
        Error::Refused(refused) if refused.reason == Reason::UnknownMessage => {
            format!("Kea on {there} is too old to take files. Update it there. Nothing was pasted.")
        }
        Error::Refused(refused) => refused.why,
        _ if is_last => {
            format!("The connection to {there} ended. Look there if the files arrived.")
        }
        _ => format!("The connection to {there} ended, so nothing was pasted."),
    };
    let begin = Ask::BeginDrop {
        pane,
        program,
        files,
    };
    let DropId { drop } = connection
        .ask(begin)
        .await
        .map_err(|error| failed(error, false))?;
    let mut sent = 0;
    loop {
        let end = bytes.len().min(sent + DROP_PIECE);
        let is_last = end == bytes.len();
        let piece = Ask::SendDrop {
            drop,
            bytes: BASE64_STANDARD.encode(&bytes[sent..end]),
        };
        let Done {} = (connection.ask(piece).await).map_err(|error| failed(error, is_last))?;
        if is_last {
            return Ok(());
        }
        sent = end;
        percent((sent * 100 / bytes.len()) as u64);
    }
}

/// All of them, one after the other. Before the first piece goes, so that a disk that fails leaves nothing half there.
fn read(files: &[PathBuf]) -> Result<(Vec<DropFile>, Vec<u8>), String> {
    let too_large = || {
        let most = MOST_DROPPED >> 20;
        Err(format!(
            "Kea copies at most {most} MB at once to another machine."
        ))
    };
    // Before it reads the first one. One that cannot be read says why below.
    let sizes = files.iter().filter_map(|path| fs::metadata(path).ok());
    if sizes.map(|found| found.len()).sum::<u64>() > MOST_DROPPED {
        return too_large();
    }
    let mut names = Vec::new();
    let mut bytes = Vec::new();
    for path in files {
        let shown = path.file_name().unwrap_or(path.as_os_str()).display();
        let failed = |e| format!("{shown} cannot be read: {e}");
        let name = path.file_name().and_then(|name| name.to_str());
        let name = name.ok_or_else(|| format!("{shown} has a name that cannot be pasted"))?;
        let kind = fs::metadata(path).map_err(failed)?;
        if !kind.is_file() {
            return Err(format!(
                "{shown} is no file. To another machine, Kea copies only files."
            ));
        }
        let size = read_into(&mut bytes, path).map_err(failed)?;
        // It can have grown since.
        if bytes.len() as u64 > MOST_DROPPED {
            return too_large();
        }
        names.push(DropFile {
            name: name.to_owned(),
            size,
        });
    }
    Ok((names, bytes))
}

/// No more than one byte too many.
fn read_into(bytes: &mut Vec<u8>, path: &Path) -> std::io::Result<u64> {
    let room = MOST_DROPPED + 1 - bytes.len() as u64;
    Ok(File::open(path)?.take(room).read_to_end(bytes)? as u64)
}
