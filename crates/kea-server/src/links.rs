//! Links to files. The computer that has the file says what it is, and opens a text there, in an editor. All else opens on
//! the computer where the person sits, so the window does that.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use kea_protocol::client::{self, IMAGE_PIECE, ImagePiece, LinkIs};
use kea_protocol::rpc::Reason;
use kea_protocol::state::{PaneId, TabId};
use kea_protocol::text::Text;
use tokio::task::spawn_blocking;

use crate::commands::edit_beside;
use crate::core::Core;
use crate::hears::{HeardFolders, not_here};
use crate::model::{PaneRef, Refusal, refuse};
use crate::pick::preview;
use crate::registry::{Answer, Files, Registry, choices, fields};

choices! {
    LinkIs { Text = "text", Image = "image", Folder = "folder", Other = "other" }
}

fields! {
    struct LinkOpen {
        /// An address with `https://`, `http://`, or `mailto:`, or the path of a file or a folder, also with `:20` or `:20:5` behind it for the line and the column
        target: String,
        /// A pane: a text opens beside it. In a pane of Kea, it is that one
        from: Option<PaneRef>,
        /// Where a path that is not whole can begin. The first one with such a file counts
        folders: Option<Files>,
        /// Open only a text, and say in the result what else it is. The window does this for a click, and opens it itself
        ask: Option<bool>,
    }

    struct Linked {
        /// The editor with the text
        pane: Option<PaneId>,
        /// Its tab
        tab: Option<TabId>,
        /// With `ask`, when nothing opened: what it is
        is: Option<LinkIs>,
        /// With `is`: its whole path
        file: Option<Text>,
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "link.open",
        "Open an address or a file for the person, as a click on it with Cmd or Ctrl does. A text opens in an editor, \
         as with `edit`, and an image large over the window. All else opens with the default app of the computer where \
         the person sits. Of a program, only its folder opens",
        link_open,
    );
}

/// A place in a file.
struct Spot {
    file: PathBuf,
    line: Option<u64>,
    column: Option<u64>,
}

async fn link_open(core: Arc<Core>, args: LinkOpen) -> Result<Answer<Linked>, Refusal> {
    let target = args.target;
    let wrong = |why: String| refuse(Reason::InvalidParams, why);
    if target.contains(char::is_control) {
        return wrong("`target` has characters that no link has".to_owned());
    }
    let nothing = Linked {
        pane: None,
        tab: None,
        is: None,
        file: None,
    };
    let start = target.split_once(':').map(|(start, _)| start);
    let start = start.unwrap_or_default().to_ascii_lowercase();
    if matches!(&start[..], "https" | "http" | "mailto") {
        core.tell_window(client::Event::Opens { target, is: None });
        return Ok(nothing.into());
    }
    let folders = args.folders.map_or(Vec::new(), |Files(folders)| folders);
    let folders = folders.into_iter().map(|one| OsString::from(one).into());
    let Some(paths) = whole(&target, &core.home, folders.collect()) else {
        let why = "`target` must be an address with https://, http://, or mailto:, or a whole path";
        return wrong(why.to_owned());
    };
    let heard_of = core.look(HeardFolders::for_caller);
    let looked = spawn_blocking(move || {
        // A hidden one is as one that is not there.
        let is_heard_of = |spot: &Spot| !heard_of.hide_on_disk(&spot.file);
        let mut spots = paths.iter().filter_map(|path| spot(path));
        let spot = spots.find(is_heard_of)?;
        let is = what(&spot.file);
        Some((spot, is))
    });
    let (spot, is) = match looked.await {
        Ok(Some((spot, Ok(is)))) => (spot, is),
        Ok(Some((spot, Err(e)))) => return wrong(format!("{}: {e}", spot.file.display())),
        Ok(None) => return wrong(format!("there is no {target}")),
        Err(_) => return refuse(Reason::System, "looking at the file failed"),
    };
    let file = Text::from(spot.file.clone().into_os_string());
    if let (LinkIs::Text, Some(pane)) = (is, args.from) {
        let at = (spot.line, spot.column);
        let (pane, tab) = edit_beside(core, pane, file, at).await?;
        let opened = Linked {
            pane: Some(pane),
            tab,
            ..nothing
        };
        return Ok(opened.into());
    }
    if args.ask == Some(true) {
        let is = Linked {
            is: Some(is),
            file: Some(file),
            ..nothing
        };
        return Ok(is.into());
    }
    let target = match is {
        // Nobody said beside which pane, so the window chooses one. It asks for the line too.
        LinkIs::Text => with_line(&spot),
        _ => spot.file.into_os_string().into_string().ok(),
    };
    let Some(target) = target else {
        return wrong("the path of this file is no text".to_owned());
    };
    let is = Some(is);
    core.tell_window(client::Event::Opens { target, is });
    Ok(nothing.into())
}

fn with_line(spot: &Spot) -> Option<String> {
    let mut target = spot.file.to_str()?.to_owned();
    for number in [spot.line, spot.column].into_iter().flatten() {
        target += &format!(":{number}");
    }
    Some(target)
}

/// All that this path can be. `None`: nothing says where it begins.
fn whole(target: &str, home: &Path, folders: Vec<PathBuf>) -> Option<Vec<PathBuf>> {
    if let Some(own) = target.strip_prefix("~/") {
        return Some(vec![home.join(own)]);
    }
    if target.starts_with('/') {
        return Some(vec![target.into()]);
    }
    let all: Vec<_> = folders.iter().map(|folder| folder.join(target)).collect();
    (!all.is_empty()).then_some(all)
}

/// The file with this name, or else without the line and the column behind it.
fn spot(path: &Path) -> Option<Spot> {
    let mut numbers = Vec::new();
    let mut path = path.to_owned();
    loop {
        if path.metadata().is_ok() {
            let mut numbers = numbers.into_iter().rev();
            let line = numbers.next();
            return Some(Spot {
                file: path,
                line,
                column: numbers.next(),
            });
        }
        let (before, number) = path.to_str()?.rsplit_once(':')?;
        let number = number.parse().ok().filter(|number| *number > 0)?;
        if numbers.len() == 2 {
            return None;
        }
        numbers.push(number);
        path = before.into();
    }
}

/// These say in their first bytes what they are, and one without a zero there looks like a text.
const DOCUMENTS: [&[u8]; 2] = [b"%PDF-", b"{\\rtf"];

fn what(file: &Path) -> io::Result<LinkIs> {
    let about = file.metadata()?;
    if about.is_dir() {
        return Ok(LinkIs::Folder);
    }
    if !about.is_file() {
        return Ok(LinkIs::Other);
    }
    let start = preview::start(file)?;
    let is_webp = start.starts_with(b"RIFF") && start.get(8..12) == Some(b"WEBP");
    let images: [&[u8]; 4] = [b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff", b"GIF87a", b"GIF89a"];
    Ok(match &start[..] {
        start if is_webp || images.iter().any(|with| start.starts_with(with)) => LinkIs::Image,
        start if DOCUMENTS.iter().any(|with| start.starts_with(with)) => LinkIs::Other,
        start if preview::is_text(start) => LinkIs::Text,
        _ => LinkIs::Other,
    })
}

/// The next bytes of a file, when it is not hidden.
pub async fn piece(heard_of: HeardFolders, file: Text, from: u64) -> Result<ImagePiece, Refusal> {
    let path = PathBuf::from(OsString::from(file));
    let read = move |path: &Path| {
        // To open a pipe would wait for its other end.
        if !path.metadata()?.is_file() {
            return Err(io::Error::other("it is not a file"));
        }
        let mut file = File::open(path)?;
        let all = file.metadata()?.len();
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(IMAGE_PIECE as u64).read_to_end(&mut bytes)?;
        let more = all.saturating_sub(from + bytes.len() as u64);
        Ok(ImagePiece {
            bytes: BASE64_STANDARD.encode(bytes),
            more,
        })
    };
    let read = spawn_blocking(move || match heard_of.hide_on_disk(&path) {
        true => not_here(),
        false => read(&path).or_else(|e| refuse(Reason::System, format!("cannot read it: {e}"))),
    });
    match read.await {
        Ok(read) => read,
        Err(_) => refuse(Reason::System, "reading the file failed"),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A folder of its own, which stays: the system clears it.
    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("kea-link-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn the_first_bytes_of_a_file_say_what_it_is() {
        let folder = folder("what");
        assert_eq!(what(&folder).unwrap(), LinkIs::Folder);
        for (name, bytes, is) in [
            ("main.rs", &b"fn main() {}\n"[..], LinkIs::Text),
            ("empty", b"", LinkIs::Text),
            // It is only read.
            ("run.sh", b"#!/bin/sh\n", LinkIs::Text),
            ("latin", b"caf\xe9\n", LinkIs::Text),
            // The name says nothing.
            ("notes.txt", b"\x89PNG\r\n\x1a\n\0\0", LinkIs::Image),
            ("a.webp", b"RIFF\x01\0\0\0WEBPVP8 ", LinkIs::Image),
            ("plan.pdf", b"%PDF-1.7\n", LinkIs::Other),
            ("program", b"\x7fELF\x02\x01\x01\0", LinkIs::Other),
        ] {
            let file = folder.join(name);
            fs::write(&file, bytes).unwrap();
            assert_eq!(what(&file).unwrap(), is, "{name}");
        }
        assert_eq!(what(Path::new("/dev/null")).unwrap(), LinkIs::Other);
    }

    #[test]
    fn a_line_and_a_column_can_stand_behind_a_path() {
        let folder = folder("spot");
        for name in ["a.rs", "b:7"] {
            fs::write(folder.join(name), "x").unwrap();
        }
        for (says, is) in [
            ("a.rs", Some(("a.rs", None, None))),
            ("a.rs:20", Some(("a.rs", Some(20), None))),
            ("a.rs:20:5", Some(("a.rs", Some(20), Some(5)))),
            ("b:7", Some(("b:7", None, None))),
            ("b:7:3", Some(("b:7", Some(3), None))),
            ("a.rs:0", None),
            ("a.rs:1:2:3", None),
            ("gone.rs:1", None),
        ] {
            let found = spot(&folder.join(says));
            let found = found.map(|spot| (spot.file, spot.line, spot.column));
            let is = is.map(|(name, line, column)| (folder.join(name), line, column));
            assert_eq!(found, is, "{says}");
        }
    }

    #[test]
    fn a_path_begins_at_home_or_in_the_first_folder_that_has_it() {
        let all = |target| {
            whole(
                target,
                Path::new("/home/me"),
                vec!["/a".into(), "/b".into()],
            )
        };
        assert_eq!(all("~/x"), Some(vec!["/home/me/x".into()]));
        assert_eq!(all("/x"), Some(vec!["/x".into()]));
        assert_eq!(all("x/y"), Some(vec!["/a/x/y".into(), "/b/x/y".into()]));
        assert_eq!(whole("x", Path::new("/home/me"), Vec::new()), None);
    }
}
