//! The files that differ from the last commit of Git, for the picker, or from an earlier one, for a review. `git` says
//! it, and starts nothing that the repository names: whoever made that repository would else run programs here.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use kea_protocol::rpc::Reason;
use kea_protocol::state::{Content, PaneId};
use kea_protocol::text::{Environment, Text};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use super::preview;
use crate::core::Core;
use crate::editor::on_path;
use crate::model::{Model, Refusal, refuse};

const TIME: Duration = Duration::from_secs(10);
/// A disk that needs longer does not answer.
const DISK: Duration = Duration::from_secs(1);
/// In bytes. A larger text is not compared line by line.
const LONGEST: u64 = 1 << 20;
/// The same for all old texts together, which are in memory at once.
const ALL: u64 = 64 << 20;
/// With more files, nobody goes through them one by one.
const MOST: usize = 2000;

/// The repository around a path: its own folder, also when that is one of many worktrees.
pub fn root(path: &Path) -> Option<&Path> {
    path.ancestors().find(|root| root.join(".git").exists())
}

/// The repository where a pane works: that of its folder, or of the file that it shows.
pub async fn root_of(core: &Core, pane: PaneId) -> Result<Option<PathBuf>, Refusal> {
    let within = core.look(|model: &Model| {
        let pane = model.look(pane)?.0;
        Ok::<_, Refusal>(match &pane.content {
            Content::Editor(editor) if editor.file != Text::Utf8(String::new()) => {
                super::path(&editor.file)
            }
            _ => super::path(&pane.folder),
        })
    })?;
    Ok(on_disk(move || root(&within)?.canonicalize().ok()).await)
}

/// The same, when it is outside of these folders, and none of them is in it.
pub async fn root_outside(
    core: &Core,
    pane: PaneId,
    folders: Vec<Text>,
) -> Result<Option<PathBuf>, Refusal> {
    let Some(root) = root_of(core, pane).await? else {
        return Ok(None);
    };
    let look = move || {
        let mut folders = (folders.iter()).filter_map(|one| super::path(one).canonicalize().ok());
        let is_near = folders.any(|one| one.starts_with(&root) || root.starts_with(&one));
        (!is_near).then_some(root)
    };
    Ok(on_disk(look).await)
}

/// The worktree around a file, when it belongs to a repository in one of these folders. Language servers run code of
/// where they start, and the person trusts the folders of the project, so nothing else counts.
pub async fn worktree(folders: Vec<Text>, file: &Path) -> Option<Text> {
    let file = file.to_owned();
    let look = move || {
        let root = root(&file)?.canonicalize().ok()?;
        let is_of = |folder: &Text| is_worktree_of(&root, &super::path(folder)) == Some(true);
        let is_known = folders.iter().any(is_of);
        is_known.then(|| root.into_os_string().into())
    };
    on_disk(look).await
}

async fn on_disk<T: Send + 'static>(
    look: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    timeout(DISK, spawn_blocking(look)).await.ok()?.ok()?
}

/// Git writes down on both sides that a worktree belongs to a repository. What is in `root` alone does not count: whoever
/// made that folder can have written anything there. See `gitrepository-layout`.
fn is_worktree_of(root: &Path, folder: &Path) -> Option<bool> {
    // The path in a file of Git can begin at the folder of that file.
    let path_in = |file: &Path, before: &str| {
        let said = fs::read(file).ok()?;
        let said = said.strip_prefix(before.as_bytes())?.trim_ascii_end();
        let path = file.parent()?.join(OsStr::from_bytes(said));
        path.canonicalize().ok()
    };
    let own = |root: &Path| {
        let git = root.join(".git");
        match git.is_dir() {
            true => git.canonicalize().ok(),
            false => path_in(&git, "gitdir: "),
        }
    };
    let trusted = own(self::root(folder)?)?;
    let all = path_in(&trusted.join("commondir"), "").unwrap_or(trusted);
    let link = root.join(".git");
    if link == all {
        // The first checkout, and the project has only another one.
        return Some(true);
    }
    let own = own(root)?;
    let is_listed = own.parent()? == all.join("worktrees");
    Some(is_listed && path_in(&own.join("gitdir"), "")? == link)
}

/// With this Git: each file, and `new`, `changed`, `deleted`, or `conflict`.
pub async fn of(
    git: &Path,
    env: &Environment,
    folders: &[PathBuf],
) -> Result<BTreeMap<PathBuf, &'static str>, Refusal> {
    let all = async {
        let (mut found, mut is_any) = (BTreeMap::new(), false);
        for folder in folders {
            let of = folder.clone();
            let look = move || root(&of).map(Path::to_owned);
            if let Ok(Some(root)) = spawn_blocking(look).await {
                is_any = true;
                read(&status(git, env, folder).await?, &root, &mut found);
            }
        }
        match is_any {
            true => Ok(found),
            false => refuse(Reason::Folder, "this project is in no Git repository"),
        }
    };
    match timeout(TIME, all).await {
        Ok(found) => found,
        Err(_) => refuse(Reason::NoAnswer, "Git does not answer"),
    }
}

/// The branch of the repository in this folder, when Git says one.
pub async fn branch(env: &Environment, root: &Path) -> Option<String> {
    let git = on_path(env, "git")?;
    let words = ["symbolic-ref", "--short", "--quiet", "HEAD"];
    let said = timeout(TIME, run(&git, env, root, &words, &[], &[])).await;
    let said = said.ok()?.ok().filter(|said| said.status.success())?;
    Some(String::from_utf8_lossy(&said.stdout).trim().to_owned())
}

/// What is different since a commit.
pub struct Since {
    /// That commit.
    pub base: String,
    pub files: BTreeMap<PathBuf, Changed>,
}

pub struct Changed {
    /// `new`, `changed`, or `deleted`.
    pub kind: &'static str,
    /// Its text in that commit. `None`: it is no text, or too long to compare.
    pub old: Option<Vec<u8>>,
}

/// All that is different in this repository since a commit, with what is not committed and new files. Without `from`:
/// since the branch left the main one.
pub async fn since(
    git: &Path,
    env: &Environment,
    root: &Path,
    from: Option<&str>,
) -> Result<Since, Refusal> {
    let all = async {
        let off = off(git, env, root).await?;
        let asks = async |words: &[&str], input: &[u8]| {
            let out = run(git, env, root, words, &off, input).await?;
            Ok::<_, Refusal>(out.status.success().then_some(out.stdout))
        };
        let commit = async |name: &str| {
            let name = format!("{name}^{{commit}}");
            let words = ["rev-parse", "--verify", "--quiet", "--end-of-options"];
            let said = asks(&[&words[..], &[&name]].concat(), &[]).await?;
            Ok::<_, Refusal>(said.map(|said| line(&said)))
        };
        let base = match from {
            Some(from) => commit(from).await?.ok_or_else(|| {
                Refusal::new(Reason::InvalidParams, "Git knows no commit with this name")
            })?,
            None => {
                let mut main = None;
                for name in ["remotes/origin/HEAD", "heads/main", "heads/master"] {
                    if main.is_none() {
                        main = commit(&format!("refs/{name}")).await?;
                    }
                }
                let main = main.unwrap_or_else(|| "HEAD".to_owned());
                let said = asks(&["merge-base", "HEAD", &main], &[]).await?;
                said.map(|said| line(&said)).ok_or_else(|| {
                    let why = "Git finds no commit where this branch began. '--since' can name one";
                    Refusal::new(Reason::Folder, why)
                })?
            }
        };
        let words = [
            "diff",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--ignore-submodules=dirty",
            &base,
            "--",
        ];
        let others = ["ls-files", "--others", "--exclude-standard", "-z"];
        let (Some(said), Some(others)) = (asks(&words, &[]).await?, asks(&others, &[]).await?)
        else {
            return refuse(Reason::System, "Git does not say what changed");
        };
        let (mut files, ids) = differ(&said, &others, root);
        if files.len() > MOST {
            let why = format!(
                "{} files are different, and a review has at most {MOST}. '--since' can name a later commit",
                files.len()
            );
            return refuse(Reason::NoRoom, why);
        }
        // By their IDs, so that no name of a file is a part of what Git is asked. Their sizes first: one can be larger
        // than the memory.
        let input: String = ids.iter().map(|(_, id)| format!("{id}\n")).collect();
        let sizes = asks(&["cat-file", "--batch-check"], input.as_bytes()).await?;
        let sizes = String::from_utf8(sizes.unwrap_or_default()).unwrap_or_default();
        let (mut short, mut all, mut input) = (Vec::new(), 0_u64, String::new());
        for ((file, id), about) in ids.iter().zip(sizes.lines()) {
            let size = about.split(' ').nth(2);
            let size = size.and_then(|size| size.parse::<u64>().ok());
            if let Some(size) = size.filter(|size| *size <= LONGEST && all + size <= ALL) {
                all += size;
                short.push(file);
                input += &format!("{id}\n");
            }
        }
        let Some(said) = asks(&["cat-file", "--batch"], input.as_bytes()).await? else {
            return refuse(Reason::System, "Git does not give the old texts");
        };
        let mut rest = &said[..];
        for file in short {
            let old = object(&mut rest).filter(|old| preview::is_text(old));
            if let Some(one) = files.get_mut(file) {
                one.old = old.map(<[u8]>::to_owned);
            }
        }
        let look = move || {
            for (file, one) in &mut files {
                if !can_compare(file) {
                    one.old = None;
                }
            }
            files
        };
        match spawn_blocking(look).await {
            Ok(files) => Ok(Since { base, files }),
            Err(_) => refuse(Reason::System, "looking at the files failed"),
        }
    };
    match timeout(TIME, all).await {
        Ok(found) => found,
        Err(_) => refuse(Reason::NoAnswer, "Git does not answer"),
    }
}

fn line(said: &[u8]) -> String {
    String::from_utf8_lossy(said).trim().to_owned()
}

/// `said`: of each file `:100644 100644 <ID> <ID> M`, and its name. `others`: the names of those that Git does not know.
/// Gives also the ID of each old text.
fn differ(
    said: &[u8],
    others: &[u8],
    root: &Path,
) -> (BTreeMap<PathBuf, Changed>, Vec<(PathBuf, String)>) {
    let place = |name: &[u8]| root.join(OsStr::from_bytes(name));
    let (mut files, mut ids) = (BTreeMap::new(), Vec::new());
    let said: Vec<_> = said.split(|byte| *byte == 0).collect();
    for [about, name] in said.as_chunks::<2>().0 {
        let about = String::from_utf8_lossy(about);
        let about: Vec<_> = about.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, id, _, letter] = about[..] else {
            continue;
        };
        // Another repository in this one: it has no text.
        if [old_mode, new_mode].contains(&"160000") {
            continue;
        }
        let kind = match letter {
            "A" => "new",
            "D" => "deleted",
            _ => "changed",
        };
        if kind != "new" {
            ids.push((place(name), id.to_owned()));
        }
        let old = (kind == "new").then(Vec::new);
        files.insert(place(name), Changed { kind, old });
    }
    for name in others.split(|byte| *byte == 0) {
        // One with a `/` at its end is another repository too.
        if !name.is_empty() && !name.ends_with(b"/") {
            let old = Some(Vec::new());
            files
                .entry(place(name))
                .or_insert(Changed { kind: "new", old });
        }
    }
    (files, ids)
}

/// The next one of `cat-file --batch`: `<ID> blob <size>`, its bytes, and a line end. `None`: Git does not have it.
fn object<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let end = rest.iter().position(|byte| *byte == b'\n')?;
    let (head, more) = rest.split_at(end);
    *rest = &more[1..];
    let head = std::str::from_utf8(head).ok()?;
    let size = head.split(' ').nth(2)?.parse().ok()?;
    let (text, more) = rest.split_at_checked(size)?;
    *rest = more.get(1..)?;
    Some(text)
}

/// Whether a file is a text of today that is short enough, or is gone.
fn can_compare(file: &Path) -> bool {
    match fs::metadata(file) {
        Ok(about) => {
            about.len() <= LONGEST
                && preview::start(file).is_ok_and(|start| preview::is_text(&start))
        }
        Err(_) => true,
    }
}

/// Settings with which Git starts no program that the repository names.
async fn off(
    git: &Path,
    env: &Environment,
    folder: &Path,
) -> Result<Vec<(OsString, &'static str)>, Refusal> {
    // A file system monitor and a hook are programs, and so is a filter. Also one of the person's own setup: that of
    // Git LFS runs what the repository names. Without it, a file of LFS can count as changed when only its time is new.
    let mut off: Vec<(OsString, &'static str)> = vec![
        ("core.fsmonitor".into(), "false"),
        ("core.hooksPath".into(), "/dev/null"),
    ];
    let named = r"^(filter\.|core\.hookspath$)";
    let words = ["config", "-z", "--name-only", "--get-regexp", named];
    let said = run(git, env, folder, &words, &off, &[]).await?.stdout;
    let names: Vec<_> = said.split(|byte| *byte == 0).collect();
    // It always finds this one, unless it is too old to hear of `off`.
    if !names.contains(&&b"core.hookspath"[..]) {
        return refuse(
            Reason::System,
            "Kea cannot ask this Git safely. It needs 2.31 or newer",
        );
    }
    for name in names.iter().filter(|name| name.starts_with(b"filter.")) {
        let is = match name.ends_with(b".required") {
            true => "false",
            false => "",
        };
        off.push((OsStr::from_bytes(name).to_owned(), is));
    }
    Ok(off)
}

async fn status(git: &Path, env: &Environment, folder: &Path) -> Result<Vec<u8>, Refusal> {
    let off = off(git, env, folder).await?;
    let words = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--no-renames",
        "--ignore-submodules=dirty",
        "--",
        ".",
    ];
    let out = run(git, env, folder, &words, &off, &[]).await?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        let why = super::harmless(why.lines().next().unwrap_or("it gave no reason"));
        return refuse(Reason::System, format!("Git says: {why}"));
    }
    Ok(out.stdout)
}

async fn run(
    git: &Path,
    env: &Environment,
    folder: &Path,
    words: &[&str],
    settings: &[(OsString, &str)],
    input: &[u8],
) -> Result<std::process::Output, Refusal> {
    let mut command = Command::new(git);
    command
        .args(words)
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command.env_clear().envs(
        env.0
            .iter()
            .cloned()
            .map(|(name, value)| (OsString::from(name), OsString::from(value))),
    );
    // It writes nothing, and fetches nothing: that would start what the repository names for it.
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "none");
    // Not as `-c name=value`: a name can have a `=`.
    command.env("GIT_CONFIG_COUNT", settings.len().to_string());
    for (at, (name, value)) in settings.iter().enumerate() {
        command.env(format!("GIT_CONFIG_KEY_{at}"), name);
        command.env(format!("GIT_CONFIG_VALUE_{at}"), value);
    }
    let out = async {
        let mut git = command.spawn()?;
        let stdin = git.stdin.take();
        // At the same time: Git answers before it has read all.
        let write = async {
            if let Some(mut stdin) = stdin {
                // One that ended says why itself.
                let _ = stdin.write_all(input).await;
            }
        };
        tokio::join!(write, git.wait_with_output()).1
    };
    out.await
        .or_else(|e| refuse(Reason::System, format!("cannot start Git: {e}")))
}

/// Two letters, a blank, and the name from the root on, with a zero byte after it.
fn read(said: &[u8], root: &Path, found: &mut BTreeMap<PathBuf, &'static str>) {
    for one in said.split(|byte| *byte == 0).filter(|one| one.len() > 3) {
        let kind = match &one[..2] {
            b"??" | b"A " | b"AM" | b" A" => "new",
            b"DD" | b"AA" => "conflict",
            letters if letters.contains(&b'U') => "conflict",
            letters if letters.contains(&b'D') => "deleted",
            _ => "changed",
        };
        found.insert(root.join(OsStr::from_bytes(&one[3..])), kind);
    }
}
