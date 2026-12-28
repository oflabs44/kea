//! Files that a person drops on a terminal. Its program gets their paths as a paste, as from any terminal: a shell has
//! them as words, and Claude Code takes the path of an image as the image.
//!
//! Adapted from Kea v1 (`src/term.rs`, `quoted_paths`).

mod copied;

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::commands::{encoded, terminal};
use crate::core::Core;
use crate::engine::{Terminal, Typed};
use crate::link::Trouble;
use crate::model::{PaneRef, Refusal, refuse};
use crate::registry::{Answer, Files, Registry, fields};

pub use copied::{Copying, begin, clear_parts, piece, tidy};

/// A disk of another machine that does not answer must not hold up the person.
const PATIENCE: Duration = Duration::from_secs(5);

fields! {
    struct Nothing {}

    struct Drops {
        /// The pane. It can be hidden
        pane: PaneRef,
        /// The files or folders. When one of them cannot be read, nothing is pasted
        files: Files,
        /// The files are on the machine where 'kea' runs, and not on that of '--on'. Kea copies them there first. Only on the command line
        from_here: Option<bool>,
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "pane.drop",
        "Drop files on a terminal, as with the mouse: it pastes their paths, with a backslash before each character \
         that is special in a shell. Claude Code takes the path of an image as the image",
        drop_files,
    );
}

async fn drop_files(core: Arc<Core>, args: Drops) -> Result<Answer<Nothing>, Refusal> {
    // The command line copies them itself. Whoever sends this here has paths that mean something else.
    if args.from_here == Some(true) {
        let why =
            "only the command line can do this, with '--on' or for a server of the same machine";
        return refuse(Reason::InvalidParams, why);
    }
    let meant = core.look(|model| terminal(model, &args.pane))?;
    let Files(files) = args.files;
    paste(&core, &args.pane, meant, files, || ()).await?;
    Ok(Nothing {}.into())
}

fn ended<T>() -> Result<T, Refusal> {
    refuse(
        Reason::Ended,
        "the program that the files were for has ended",
    )
}

/// Pastes the paths, when the pane still has this program. `arrives`: the program has them, or nobody knows.
async fn paste(
    core: &Core,
    pane: &PaneRef,
    meant: Terminal,
    files: Vec<Text>,
    arrives: impl FnOnce(),
) -> Result<(), Refusal> {
    let words = spawn_blocking(move || words(files));
    let text = match timeout(PATIENCE, words).await {
        Ok(Ok(words)) => words.or_else(|why| refuse(Reason::InvalidParams, why))?,
        Ok(Err(_)) => return refuse(Reason::System, "looking at the files failed"),
        Err(_) => return refuse(Reason::NoAnswer, "the disk with the files does not answer"),
    };
    let enter = false;
    let (now, bytes) = encoded(core, pane, Typed::Text { text, enter }).await?;
    if now != meant {
        return ended();
    }
    let link = core.link(&now.0).ok_or(Trouble::Gone)?;
    let sent = link.send(now.1, bytes).await;
    if !matches!(sent, Err(Trouble::Refused(_) | Trouble::NoWorker(_))) {
        arrives();
    }
    Ok(sent?)
}

/// The paths as words of a shell, or why one of them cannot be.
fn words(files: Vec<Text>) -> Result<String, String> {
    let words = files.into_iter().map(|file| {
        let path = PathBuf::from(OsString::from(file));
        let name = path.file_name().unwrap_or(path.as_os_str());
        // For a person, so without what could move their cursor.
        let name = kea_term::harmless(&name.to_string_lossy());
        look(&path).map_err(|why| format!("{name} {why}"))?;
        let text = path
            .to_str()
            .filter(|text| !text.contains(char::is_control));
        let text = text.ok_or(format!(
            "{name} has a character in its path that cannot be pasted"
        ))?;
        Ok(quoted(text))
    });
    Ok(words.collect::<Result<Vec<_>, String>>()?.join(" "))
}

fn look(path: &Path) -> Result<(), String> {
    let read = || -> io::Result<()> {
        let kind = fs::metadata(path)?;
        if kind.is_dir() {
            fs::read_dir(path)?;
        } else if kind.is_file() {
            // To open a pipe would wait for its other end.
            File::open(path)?;
        }
        Ok(())
    };
    match read() {
        _ if !path.is_absolute() => Err("is no whole path".to_owned()),
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err("is not there".to_owned()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            Err("cannot be read: you have no right to it".to_owned())
        }
        Err(e) => Err(format!("cannot be read: {e}")),
    }
}

/// With a backslash before all that a shell takes as more than a letter.
fn quoted(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let is_plain = match c.is_ascii() {
            true => c.is_ascii_alphanumeric() || "/._-+,:@%=".contains(c),
            // Such as the narrow space in the name of a screenshot of macOS.
            false => !c.is_whitespace(),
        };
        if !is_plain {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::quoted;

    #[test]
    fn a_shell_reads_each_path_as_one_word() {
        for path in [
            "/tmp/a.png",
            "/Users/o/Screenshot 2026-12-22 at 10.01.02\u{202f}AM.png",
            "/x/it's (1) \"new\" [a] {b,c}",
            "/a$HOME;*&|`b`<c>#!?~^\\",
            "/ü/u\u{308}/日本.txt",
        ] {
            let script = format!("printf '%s\\n' {}", quoted(path));
            let out = Command::new("sh").args(["-c", &script]).output().unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("{path}\n"));
        }
        assert_eq!(quoted("/a b/it's.png"), "/a\\ b/it\\'s.png");
    }
}
