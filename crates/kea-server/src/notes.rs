//! The small folder of a project: one README.md with its goal, its decisions, and its notes. No code goes there.

use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

pub const README: &str = "README.md";
/// The most bytes of a goal.
pub const LONGEST_GOAL: usize = 10_000;
/// More than a README for notes has in front of them. The goal is near its start.
const MOST_READ: u64 = 64 * 1024;
/// With room for a number, below the 255 bytes of a file name.
const LONGEST_FOLDER: usize = 80;

/// A name of a project as the name of a folder: it cannot leave the place, and is not hidden.
fn safe(name: &str) -> String {
    let kept = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let parts = name.split(|c| !kept(c)).filter(|part| !part.is_empty());
    let joined = parts.collect::<Vec<_>>().join("-");
    let cut = &joined[..joined.floor_char_boundary(LONGEST_FOLDER)];
    match cut.trim_matches(['.', '-']) {
        "" => "project".to_owned(),
        safe => safe.to_owned(),
    }
}

/// Makes `<place>/<name>`, or `<name>-2` and so on: nothing that is there is changed.
pub fn folder(place: &Path, name: &str) -> io::Result<PathBuf> {
    DirBuilder::new().recursive(true).create(place)?;
    let safe = safe(name);
    let mut number = 1;
    loop {
        let folder = match number {
            1 => place.join(&safe),
            _ => place.join(format!("{safe}-{number}")),
        };
        match fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && number < 1000 => number += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Makes the folder with its README.
pub fn make(place: &Path, name: &str, goal: &str) -> io::Result<PathBuf> {
    let folder = folder(place, name)?;
    // A line of the goal must not be one of the headings.
    let goal: String = goal
        .trim()
        .lines()
        .map(|line| match line.starts_with('#') {
            true => format!("\\{line}\n"),
            false => format!("{line}\n"),
        })
        .collect();
    let gap = if goal.is_empty() { "" } else { "\n" };
    let text = format!("# {name}\n\n## Goal\n\n{goal}{gap}## Decisions\n\n## Notes\n");
    let written = File::create_new(folder.join(README))
        .and_then(|mut readme| readme.write_all(text.as_bytes()));
    if written.is_err() {
        unmake(&folder);
    }
    written.map(|()| folder)
}

/// Takes back what [`make`] just made, for a project that was refused after it.
pub fn unmake(folder: &Path) {
    let _ = fs::remove_file(folder.join(README));
    let _ = fs::remove_dir(folder);
}

/// The goal as the README has it now. `None`: there is none, or the file cannot be read.
pub fn goal(folder: &Path) -> Option<String> {
    let path = folder.join(README);
    // A pipe would hold the reader for ever.
    if !fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut text = Vec::new();
    File::open(&path)
        .ok()?
        .take(MOST_READ)
        .read_to_end(&mut text)
        .ok()?;
    let text = String::from_utf8_lossy(&text);
    let below = text.lines().skip_while(|line| line.trim_end() != "## Goal");
    let goal: Vec<_> = below
        .skip(1)
        .take_while(|line| !line.starts_with("# ") && !line.starts_with("## "))
        .map(|line| match line.strip_prefix('\\') {
            Some(rest) if rest.starts_with('#') => rest,
            _ => line,
        })
        .collect();
    let goal = goal.join("\n").trim().to_owned();
    (!goal.is_empty()).then_some(goal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_leave_the_place_or_hide_the_folder() {
        for (name, folder) in [
            ("New checkout", "New-checkout"),
            ("../../etc", "etc"),
            ("a/b", "a-b"),
            (".env", "env"),
            ("..", "project"),
            ("?! /", "project"),
            ("Straße 2", "Straße-2"),
        ] {
            assert_eq!(safe(name), folder, "{name}");
        }
        assert!(safe(&"ü".repeat(100)).len() <= LONGEST_FOLDER);
    }
}
