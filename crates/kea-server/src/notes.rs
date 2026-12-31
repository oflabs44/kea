//! The small folder of a project: one README.md with its goal, its decisions, and its notes. No code goes there.

use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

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

/// What becomes of the small folder of a project that goes.
#[derive(Debug, PartialEq)]
pub enum Fate {
    /// Nothing of it is there.
    Gone,
    /// It is more than the notes of this project, so Kea does not touch it. Why, in words that go on after its path.
    Stays(String),
}

/// What must not go with a small folder.
#[derive(Debug, Default)]
pub struct Beside {
    /// The home folder of the person.
    pub home: PathBuf,
    /// The folders with code of all projects, and the name of the project.
    pub code: Vec<(PathBuf, String)>,
    /// The small folders of the other projects.
    pub notes: Vec<(PathBuf, String)>,
}

/// Whether the small folder of a project may go with it. `folder` is from the state, which has only what Kea made
/// itself. But since then, anybody can have put something else there. It changes nothing. `git`: none is installed.
pub fn fate(folder: &Path, beside: &Beside, git: Option<&Path>) -> io::Result<Option<Fate>> {
    let stays = |why: &str| Ok(Some(Fate::Stays(why.to_owned())));
    let about = match fs::symlink_metadata(folder) {
        Ok(about) => about,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Some(Fate::Gone)),
        Err(e) => return Err(e),
    };
    if about.is_symlink() {
        return stays("is a link to another place");
    }
    if !about.is_dir() {
        return stays("is no folder");
    }
    let real = folder.canonicalize()?;
    // One that is not there has nothing to lose, but its place still counts.
    let is_near = |other: &Path| {
        let other = other.canonicalize().unwrap_or_else(|_| other.to_owned());
        other.starts_with(&real) || real.starts_with(&other)
    };
    if beside.home.canonicalize()?.starts_with(&real) {
        return stays("has your home folder in it");
    }
    for (all, what) in [(&beside.code, "code"), (&beside.notes, "notes")] {
        if let Some((other, name)) = all.iter().find(|(other, _)| is_near(other)) {
            let other = other.display();
            return stays(&format!(
                "is, has in it, or is in a folder with {what} of the project {name}: {other}"
            ));
        }
    }
    if let Some(why) = of_another_repository(&real, git)? {
        return stays(&why);
    }
    Ok(more_in(&real, about.dev(), true)?.map(Fate::Stays))
}

/// Deletes the small folder of a project that goes, unless something in it or around it is more than that. It follows no
/// link. After an error, a part of it can be gone, and the next time goes on.
pub fn delete(folder: &Path, beside: &Beside, git: Option<&Path>) -> io::Result<Fate> {
    if let Some(fate) = fate(folder, beside, git)? {
        return Ok(fate);
    }
    fs::remove_dir_all(folder)?;
    Ok(Fate::Gone)
}

/// For an own repository of the folder that is not the one of Kea: why it stays.
fn of_another_repository(folder: &Path, git: Option<&Path>) -> io::Result<Option<String>> {
    let own = folder.join(".git");
    match fs::symlink_metadata(&own) {
        Ok(about) if about.is_dir() => {}
        // A worktree, or a part of another repository.
        Ok(_) => return Ok(Some("belongs to a repository in another place".to_owned())),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let has_worktrees = match fs::read_dir(own.join("worktrees")) {
        Ok(mut all) => all.next().is_some(),
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    if has_worktrees {
        return Ok(Some("has worktrees in other places".to_owned()));
    }
    let Some(git) = git else {
        return Ok(Some(
            "is a repository, and there is no 'git' to look where it is from".to_owned(),
        ));
    };
    // First all, and then what Kea wrote there itself: see `cloud/files.rs`. It can write that just now, and the other way
    // around its own address would look like one of somebody else.
    let all = remotes(git, &own.join("config"))?;
    let of_kea = remotes(git, &own.join("kea"))?;
    if all.iter().any(|one| !of_kea.contains(one)) {
        return Ok(Some("is a repository with another origin".to_owned()));
    }
    let is_of_kea = own.join("kea").exists();
    Ok((!is_of_kea).then(|| "is a repository that Kea did not make".to_owned()))
}

/// The addresses of the other repositories in a file with settings of Git.
fn remotes(git: &Path, file: &Path) -> io::Result<Vec<Vec<u8>>> {
    if !file.exists() {
        return Ok(Vec::new());
    }
    let mut asks = Command::new(git);
    asks.args(["config", "--includes", "-z", "--file"])
        .arg(file);
    let out = (asks.args(["--get-regexp", r"^remote\..*\.(url|pushurl)$"])).output()?;
    match out.status.code() {
        Some(0) => {}
        // It has none.
        Some(1) if out.stderr.is_empty() => {}
        _ => {
            let why = String::from_utf8_lossy(&out.stderr);
            return Err(io::Error::other(format!("'git config': {}", why.trim())));
        }
    }
    let lines = out.stdout.split(|byte| *byte == 0);
    let address = |line: &[u8]| {
        let at = line.iter().position(|byte| *byte == b'\n')?;
        Some(line[at + 1..].to_vec())
    };
    Ok(lines.filter_map(address).collect())
}

/// What is in a folder and is no note: another repository, or another disk. It follows no link.
fn more_in(folder: &Path, disk: u64, is_top: bool) -> io::Result<Option<String>> {
    let mut folders = Vec::new();
    let mut names = Vec::new();
    for one in fs::read_dir(folder)? {
        let one = one?;
        if is_top && one.file_name() == ".git" {
            continue;
        }
        if one.file_type()?.is_dir() {
            folders.push(one.path());
        }
        names.push(one.file_name());
    }
    let has = |name: &str| names.iter().any(|one| one == name);
    // The second one is a repository without files beside it.
    if has(".git") || has("HEAD") && has("objects") && has("refs") {
        let why = format!("has another repository in it: {}", folder.display());
        return Ok(Some(why));
    }
    for folder in folders {
        if fs::symlink_metadata(&folder)?.dev() != disk {
            return Ok(Some(format!(
                "has another disk in it: {}",
                folder.display()
            )));
        }
        if let Some(why) = more_in(&folder, disk, false)? {
            return Ok(Some(why));
        }
    }
    Ok(None)
}

/// How many files of a small folder are no Markdown, without those of Git. It follows no link, and leaves out what it cannot
/// read: that cannot be deleted either.
pub fn others(folder: &Path) -> usize {
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    let count = |one: fs::DirEntry| {
        let path = one.path();
        match one.file_type() {
            Ok(kind) if kind.is_dir() && one.file_name() != ".git" => others(&path),
            Ok(kind) if kind.is_file() => {
                let is_note = path
                    .extension()
                    .is_some_and(|end| end.eq_ignore_ascii_case("md"));
                usize::from(!is_note)
            }
            _ => 0,
        }
    };
    all.map(count).sum()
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

    /// A folder for one test, with a home and a small folder that Kea made.
    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Place {
            let folder = std::env::temp_dir().join(format!("kea-{name}-{}", std::process::id()));
            fs::create_dir(&folder).unwrap();
            Place(folder.canonicalize().unwrap())
        }

        fn notes(&self) -> PathBuf {
            make(&self.0.join("kea"), "shop", "Sell socks.").unwrap()
        }

        fn beside(&self) -> Beside {
            Beside {
                home: self.0.clone(),
                ..Beside::default()
            }
        }

        fn deletes(&self, folder: &Path) -> Fate {
            delete(folder, &self.beside(), Some(Path::new("git"))).unwrap()
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn git(folder: &Path, words: &[&str]) {
        let mut git = Command::new("git");
        let who = ["-c", "user.name=a", "-c", "user.email=a@localhost"];
        let out = git.args(who).args(words).current_dir(folder).output();
        let out = out.unwrap();
        assert!(out.status.success(), "{words:?}: {out:?}");
    }

    fn stays(fate: &Fate, why: &str) -> bool {
        matches!(fate, Fate::Stays(says) if says.contains(why))
    }

    #[test]
    fn a_small_folder_goes_with_its_repository_and_no_link_is_followed() {
        let place = Place::new("goes");
        let code = place.0.join("code");
        fs::create_dir(&code).unwrap();
        fs::write(code.join("main.rs"), "x").unwrap();
        let notes = place.notes();
        fs::create_dir(notes.join("plans")).unwrap();
        std::os::unix::fs::symlink(&code, notes.join("plans/code")).unwrap();
        std::os::unix::fs::symlink(code.join("main.rs"), notes.join("main.rs")).unwrap();
        git(&notes, &["init", "-q"]);
        // As `cloud/files.rs` writes it.
        fs::write(
            notes.join(".git/kea"),
            "[remote \"origin\"]\n\turl = \"/a\"\n",
        )
        .unwrap();
        git(&notes, &["config", "include.path", "kea"]);
        assert_eq!(place.deletes(&notes), Fate::Gone);
        assert!(!notes.exists() && code.join("main.rs").exists());
        // Such as after a crash.
        assert_eq!(place.deletes(&notes), Fate::Gone);
    }

    #[test]
    fn a_small_folder_with_more_than_notes_stays() {
        let place = Place::new("stays");
        let code = place.0.join("code");
        fs::create_dir(&code).unwrap();
        git(&code, &["init", "-q"]);
        git(&code, &["commit", "-q", "--allow-empty", "-m", "x"]);
        let all = |notes: &Path| fs::read(notes.join(README)).is_ok();
        type Does<'a> = &'a dyn Fn(&Path);
        let cases: [(&str, Does); 8] = [
            ("that Kea did not make", &|notes| {
                git(notes, &["init", "-q"]);
            }),
            ("has another repository in it", &|notes| {
                fs::create_dir_all(notes.join("a/api")).unwrap();
                git(&notes.join("a/api"), &["init", "-q"]);
            }),
            ("has another repository in it", &|notes| {
                git(notes, &["init", "-q", "--bare", "api"]);
            }),
            ("has another repository in it", &|notes| {
                let to = notes.join("tree");
                git(&code, &["worktree", "add", "-q", to.to_str().unwrap()]);
            }),
            ("with another origin", &|notes| {
                git(notes, &["init", "-q"]);
                git(notes, &["remote", "add", "origin", "/other"]);
            }),
            ("with another origin", &|notes| {
                git(notes, &["init", "-q"]);
                let kea = "[remote \"kea\"]\n\turl = \"/a\"\n";
                fs::write(notes.join(".git/kea"), kea).unwrap();
                git(notes, &["config", "include.path", "kea"]);
                git(notes, &["remote", "add", "origin", "/other"]);
            }),
            ("has worktrees in other places", &|notes| {
                git(notes, &["init", "-q"]);
                git(notes, &["commit", "-q", "--allow-empty", "-m", "x"]);
                let to = place.0.join("beside");
                git(notes, &["worktree", "add", "-q", to.to_str().unwrap()]);
            }),
            ("a repository in another place", &|notes| {
                fs::write(notes.join(".git"), "gitdir: /other\n").unwrap();
            }),
        ];
        for (why, does) in cases {
            let notes = place.notes();
            does(&notes);
            let fate = place.deletes(&notes);
            assert!(stays(&fate, why) && all(&notes), "{why}: {fate:?}");
        }

        // A link in its place, and what that leads to.
        let (notes, link) = (place.notes(), place.0.join("link"));
        std::os::unix::fs::symlink(&notes, &link).unwrap();
        assert!(stays(&place.deletes(&link), "is a link"));
        assert!(all(&notes));
        // Without Git, nobody knows whose it is.
        git(&notes, &["init", "-q"]);
        let fate = delete(&notes, &place.beside(), None).unwrap();
        assert!(stays(&fate, "no 'git'") && all(&notes));
    }

    #[test]
    fn a_small_folder_near_code_or_other_notes_stays() {
        let place = Place::new("near");
        let notes = place.notes();
        fs::create_dir(notes.join("api")).unwrap();
        let link = place.0.join("link");
        std::os::unix::fs::symlink(&notes, &link).unwrap();
        let near = [
            notes.clone(),
            notes.join("api"),
            place.0.join("kea"),
            // Another way to the same place, and one that is not there now.
            link,
            notes.join("gone"),
        ];
        for other in near {
            let all = vec![(other.clone(), "web".to_owned())];
            for beside in [
                Beside {
                    code: all.clone(),
                    ..place.beside()
                },
                Beside {
                    notes: all,
                    ..place.beside()
                },
            ] {
                let fate = delete(&notes, &beside, None).unwrap();
                assert!(stays(&fate, "of the project web"), "{other:?}: {fate:?}");
                assert!(notes.join(README).exists());
            }
        }
        let home = Beside {
            home: notes.join("api"),
            ..Beside::default()
        };
        assert!(stays(&delete(&notes, &home, None).unwrap(), "your home"));
        // Only the beginning of the name is the same.
        let beside = Beside {
            code: vec![(place.0.join("kea/shop-2"), "web".to_owned())],
            ..place.beside()
        };
        assert_eq!(delete(&notes, &beside, None).unwrap(), Fate::Gone);
    }
}
