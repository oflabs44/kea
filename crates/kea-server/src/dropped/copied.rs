//! Files that come from the machine of the person to this one, for a terminal here. They come in pieces, and only when
//! all are there, their paths are pasted. Each has a folder of its own in `dropped`, in the folder of this server, so
//! that none is ever written over another.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_protocol::client::{DropFile, MOST_DROPPED, MOST_DROPPED_FILES};
use kea_protocol::rpc::Reason;
use kea_protocol::state::PaneId;
use kea_protocol::text::Text;
use kea_protocol::worker::ProgramId;
use tokio::task::spawn_blocking;

use super::paste;
use crate::commands::terminal;
use crate::core::Core;
use crate::engine::Terminal;
use crate::model::{PaneRef, Refusal, refuse};

/// Nobody needs them after this time. Until then, a program can open them again.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const EVERY: Duration = Duration::from_secs(60 * 60);
/// After the number of a folder whose file is not whole yet.
const PART: &str = ".part";

/// It is on its way. When this goes before the end, all of it goes from the disk.
pub struct Copying {
    pane: PaneRef,
    meant: Terminal,
    /// The first ones are whole.
    files: Vec<Landing>,
}

impl Copying {
    pub fn pane(&self) -> PaneId {
        let (PaneRef::Id(pane) | PaneRef::Own(pane, _)) = self.pane;
        pane
    }
}

struct Landing {
    folder: PathBuf,
    name: String,
    file: File,
    /// So many bytes are still to come.
    left: u64,
    stays: bool,
}

impl Drop for Landing {
    fn drop(&mut self) {
        if !self.stays {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }
}

/// `program`: the one that the person meant. Without it, the one that the pane has now.
pub async fn begin(
    core: Arc<Core>,
    pane: PaneRef,
    program: Option<ProgramId>,
    files: Vec<DropFile>,
) -> Result<Copying, Refusal> {
    let meant = core.look(|model| terminal(model, &pane))?;
    if program.is_some_and(|program| program != meant.1) {
        return super::ended();
    }
    if files.is_empty() || files.len() > MOST_DROPPED_FILES {
        let why = format!("at most {MOST_DROPPED_FILES} files can come at once");
        return refuse(Reason::InvalidParams, why);
    }
    let whole = files
        .iter()
        .try_fold(0u64, |sum, file| sum.checked_add(file.size));
    if whole.is_none_or(|whole| whole > MOST_DROPPED) {
        let why = format!(
            "the files have more than {} MB together",
            MOST_DROPPED >> 20
        );
        return refuse(Reason::NoRoom, why);
    }
    if files.iter().any(|file| !is_name(&file.name)) {
        let why = "a file has a name that Kea does not take: it is empty, a part of a path, or has a control character";
        return refuse(Reason::InvalidParams, why);
    }
    let around = core.starter.folder.join("dropped");
    let made = spawn_blocking(move || {
        crate::private_folder(&around)?;
        files.into_iter().map(|file| land(&around, file)).collect()
    });
    let files = on_disk(made.await)?;
    Ok(Copying { pane, meant, files })
}

/// The next bytes of the files, one after the other. Gives it back while something is still to come.
pub async fn piece(
    core: Arc<Core>,
    mut copying: Copying,
    bytes: Vec<u8>,
) -> Result<Option<Copying>, Refusal> {
    let wrote = spawn_blocking(move || {
        let mut bytes = &bytes[..];
        for one in &mut copying.files {
            let own = bytes
                .len()
                .min(usize::try_from(one.left).unwrap_or(usize::MAX));
            one.file.write_all(&bytes[..own])?;
            one.left -= own as u64;
            bytes = &bytes[own..];
        }
        if !bytes.is_empty() {
            return Err(io::Error::other("more came than was said"));
        }
        if copying.files.iter().any(|one| one.left > 0) {
            return Ok((copying, None));
        }
        let paths = copying.files.iter_mut().map(Landing::arrives);
        let paths = paths.collect::<io::Result<Vec<_>>>()?;
        Ok((copying, Some(paths)))
    });
    let (mut copying, paths) = on_disk(wrote.await)?;
    let Some(paths) = paths else {
        return Ok(Some(copying));
    };
    let stays = || copying.files.iter_mut().for_each(|one| one.stays = true);
    paste(&core, &copying.pane, copying.meant.clone(), paths, stays).await?;
    Ok(None)
}

fn on_disk<T>(did: Result<io::Result<T>, tokio::task::JoinError>) -> Result<T, Refusal> {
    let did = did.unwrap_or_else(|e| Err(io::Error::other(e)));
    did.or_else(|e| refuse(Reason::System, format!("cannot keep the files here: {e}")))
}

/// Whether it is the name of a file, and leads nowhere else.
fn is_name(name: &str) -> bool {
    !["", ".", ".."].contains(&name) && !name.contains(|c: char| c == '/' || c.is_control())
}

/// Makes a folder that nobody has, with an empty file.
fn land(around: &Path, file: DropFile) -> io::Result<Landing> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let mut number = now.as_millis();
    let folder = loop {
        let folder = around.join(format!("{number}{PART}"));
        match DirBuilder::new().mode(0o700).create(&folder) {
            Ok(()) if !around.join(number.to_string()).exists() => break folder,
            Ok(()) => fs::remove_dir(&folder)?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        number += 1;
    };
    let path = folder.join(&file.name);
    let made = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path);
    match made {
        Ok(made) => Ok(Landing {
            folder,
            name: file.name,
            file: made,
            left: file.size,
            stays: false,
        }),
        Err(e) => {
            let _ = fs::remove_dir(&folder);
            Err(e)
        }
    }
}

impl Landing {
    /// It is whole. Gives its path.
    fn arrives(&mut self) -> io::Result<Text> {
        let whole = self.folder.with_extension("");
        fs::rename(&self.folder, &whole)?;
        self.folder = whole;
        Ok(self.folder.join(&self.name).into_os_string().into())
    }
}

/// What a server that ended left half. Before the first client can send something.
pub fn clear_parts(folder: &Path) {
    clear(folder, |name, _| name.ends_with(PART));
}

/// Takes the old ones away, for as long as the server runs.
pub async fn tidy(core: Arc<Core>) {
    loop {
        let folder = core.starter.folder.clone();
        let _ = spawn_blocking(move || clear_old(&folder)).await;
        tokio::time::sleep(EVERY).await;
    }
}

fn clear_old(folder: &Path) {
    clear(folder, |name, age| !name.ends_with(PART) && age > KEPT);
}

/// Only folders that Kea made in `dropped`, and never what a link leads to.
fn clear(folder: &Path, goes: impl Fn(&str, Duration) -> bool) {
    let around = folder.join("dropped");
    if !fs::symlink_metadata(&around).is_ok_and(|found| found.is_dir()) {
        return;
    }
    for one in fs::read_dir(around).into_iter().flatten().flatten() {
        let name = one.file_name();
        let Some(name) = name.to_str() else { continue };
        let number = name.strip_suffix(PART).unwrap_or(name);
        let is_ours = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
        // Of the entry itself.
        let Ok(found) = one.metadata() else { continue };
        let age = found.modified().ok().and_then(|time| time.elapsed().ok());
        if is_ours && found.is_dir() && goes(name, age.unwrap_or_default()) {
            let _ = fs::remove_dir_all(one.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_folders_of_kea_go_and_no_link_is_followed() {
        let folder = std::env::temp_dir().join(format!("kea-dropped-{}", std::process::id()));
        let around = folder.join("dropped");
        let other = folder.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("mine"), "x").unwrap();
        let old = SystemTime::now() - KEPT - EVERY;
        for (name, time) in [
            ("1", old),
            ("2", SystemTime::now()),
            ("3.part", old),
            ("notes", old),
        ] {
            fs::create_dir_all(around.join(name)).unwrap();
            fs::write(around.join(name).join("a.png"), "x").unwrap();
            File::open(around.join(name))
                .unwrap()
                .set_modified(time)
                .unwrap();
        }
        std::os::unix::fs::symlink(&other, around.join("4")).unwrap();
        std::os::unix::fs::symlink(&other, around.join("2/link")).unwrap();
        File::open(&other).unwrap().set_modified(old).unwrap();
        File::open(around.join("2"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let has = || {
            let all = fs::read_dir(&around).unwrap();
            let mut all: Vec<_> = all.map(|one| one.unwrap().file_name()).collect();
            all.sort();
            all
        };
        clear_old(&folder);
        assert_eq!(has(), ["3.part", "4", "notes"]);
        clear_parts(&folder);
        assert_eq!(has(), ["4", "notes"]);
        assert!(other.join("mine").exists());
        // The folder itself can be a link too.
        fs::rename(&around, folder.join("elsewhere")).unwrap();
        fs::create_dir(folder.join("elsewhere/5.part")).unwrap();
        std::os::unix::fs::symlink(folder.join("elsewhere"), &around).unwrap();
        clear_parts(&folder);
        assert!(folder.join("elsewhere/5.part").exists());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_name_leads_nowhere() {
        for name in ["", ".", "..", "/", "a/b", "../a", "a\nb", "a\u{9b}b"] {
            assert!(!is_name(name), "{name:?}");
        }
        assert!(is_name("it's (1) ..png"));
    }
}
