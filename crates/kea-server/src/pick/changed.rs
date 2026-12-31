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
use kea_protocol::state::{ComparedWith, Content, Editor, PaneId};
use kea_protocol::text::{Environment, Text};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use super::preview;
use crate::core::Core;
use crate::disk;
use crate::editor::on_path;
use crate::model::{Model, Refusal, refuse};

const TIME: Duration = Duration::from_secs(10);
/// In bytes. A larger text is not compared line by line.
const LONGEST: u64 = 1 << 20;
/// The same for all old texts together, which are in memory at once.
const ALL: u64 = 64 << 20;
/// With more files, nobody goes through them one by one.
const MOST: usize = 2000;

/// The repository around a path: its own folder, also when that is one of many worktrees, or inside of another one. So
/// two paths belong together when they have the same one, and not when one is below the other.
pub fn root(path: &Path) -> Option<PathBuf> {
    named_root(path)?.canonicalize().ok()
}

/// The same with the name that the path has for it, which can lead through a link.
fn named_root(path: &Path) -> Option<&Path> {
    path.ancestors().find(|root| root.join(".git").exists())
}

/// The repository where a pane works: that of its folder, or of the file that it shows.
pub async fn root_of(core: &Core, pane: PaneId) -> Result<Option<PathBuf>, Refusal> {
    let within = core.look(|model: &Model| {
        let pane = model.look(pane)?.0;
        Ok::<_, Refusal>(match &pane.content {
            // It can show a file from elsewhere meanwhile, such as one of a library.
            Content::Editor(Editor {
                reviews: Some(reviews),
                ..
            }) => super::path(&reviews.root),
            Content::Editor(editor) if editor.file != Text::Utf8(String::new()) => {
                super::path(&editor.file)
            }
            _ => super::path(&pane.folder),
        })
    })?;
    match disk::look(move || root(&within)).await {
        Some(root) => Ok(root),
        None => refuse(Reason::NoAnswer, "the disk of this pane does not answer"),
    }
}

/// The same, when none of these folders is in that repository.
pub async fn root_apart(
    core: &Core,
    pane: PaneId,
    folders: Vec<Text>,
) -> Result<Option<PathBuf>, Refusal> {
    let Some(own) = root_of(core, pane).await? else {
        return Ok(None);
    };
    let look = move || {
        let mut roots = folders.iter().filter_map(|one| root(&super::path(one)));
        (!roots.any(|one| one == own)).then_some(own)
    };
    Ok(disk::look(look).await.flatten())
}

/// The worktree around a file, when it belongs to a repository in one of these folders. Language servers run code of
/// where they start, and the person trusts the folders of the project, so nothing else counts.
pub async fn worktree(folders: Vec<Text>, file: &Path) -> Option<Text> {
    let file = file.to_owned();
    let look = move || {
        let root = root(&file)?;
        let is_of = |folder: &Text| is_worktree_of(&root, &super::path(folder)) == Some(true);
        let is_known = folders.iter().any(is_of);
        is_known.then(|| root.into_os_string().into())
    };
    disk::look(look).await.flatten()
}

/// The path that a file of Git names. It can begin at the folder of that file.
fn path_in(file: &Path, before: &str) -> Option<PathBuf> {
    let said = fs::read(file).ok()?;
    let said = said.strip_prefix(before.as_bytes())?.trim_ascii_end();
    let path = file.parent()?.join(OsStr::from_bytes(said));
    path.canonicalize().ok()
}

/// Where Git keeps what is only of this worktree, such as its index.
pub fn git_folder(root: &Path) -> Option<PathBuf> {
    let git = root.join(".git");
    match git.is_dir() {
        true => git.canonicalize().ok(),
        false => path_in(&git, "gitdir: "),
    }
}

/// Git writes down on both sides that a worktree belongs to a repository. What is in `root` alone does not count: whoever
/// made that folder can have written anything there. See `gitrepository-layout`.
fn is_worktree_of(root: &Path, folder: &Path) -> Option<bool> {
    let trusted = git_folder(&self::root(folder)?)?;
    let all = path_in(&trusted.join("commondir"), "").unwrap_or(trusted);
    let link = root.join(".git");
    if link == all {
        // The first checkout, and the project has only another one.
        return Some(true);
    }
    let own = git_folder(root)?;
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
            let look = move || named_root(&of).map(Path::to_owned);
            if let Ok(Some(root)) = spawn_blocking(look).await {
                is_any = true;
                let off = off(git, env, folder).await?;
                let said = status(git, env, folder, &off, &["--porcelain=v1"]).await?;
                read(&said, &root, &mut found);
            }
        }
        match is_any {
            true => Ok(found),
            false => refuse(Reason::Folder, "this project is in no Git repository"),
        }
    };
    in_time(all).await
}

/// The branch of the repository in this folder, when Git says one.
pub async fn branch(env: &Environment, root: &Path) -> Option<String> {
    let git = on_path(env, "git")?;
    let words = ["symbolic-ref", "--short", "--quiet", "HEAD"];
    let said = timeout(TIME, run(&git, env, root, &words, &[], &[])).await;
    let said = said.ok()?.ok().filter(|said| said.status.success())?;
    Some(String::from_utf8_lossy(&said.stdout).trim().to_owned())
}

/// Which files are different in a repository, without their texts.
pub struct Differs {
    asks: Asks,
    /// The commit that they are compared with.
    pub base: String,
    files: BTreeMap<PathBuf, Sides>,
}

pub struct Changed {
    /// `new`, `changed`, or `deleted`.
    pub kind: &'static str,
    /// The ID of its text in that commit. Empty: it had none.
    pub id: String,
    /// That text. `None`: it is no text, or too long to compare.
    pub old: Option<Vec<u8>>,
}

impl Differs {
    /// Whether these are the same files with the same old texts. What is in them now does not count.
    pub fn is_like(&self, other: &Differs) -> bool {
        let all = |differs: &Differs| {
            let files = differs.files.iter();
            let of = |(file, sides): (&PathBuf, &Sides)| {
                let old = sides.old.as_ref().map(|old| old.id.clone());
                (file.clone(), old, sides.now.is_some())
            };
            files.map(of).collect::<Vec<_>>()
        };
        all(self) == all(other)
    }
}

/// How Git is asked about one repository.
struct Asks {
    git: PathBuf,
    env: Environment,
    root: PathBuf,
    off: Vec<(OsString, &'static str)>,
}

impl Asks {
    /// `None`: Git says no.
    async fn git(&self, words: &[&str], input: &[u8]) -> Result<Option<Vec<u8>>, Refusal> {
        let out = run(&self.git, &self.env, &self.root, words, &self.off, input).await?;
        Ok(out.status.success().then_some(out.stdout))
    }

    async fn commit(&self, name: &str) -> Result<Option<String>, Refusal> {
        let name = format!("{name}^{{commit}}");
        let words = ["rev-parse", "--verify", "--quiet", "--end-of-options"];
        let said = self.git(&[&words[..], &[&name]].concat(), &[]).await?;
        Ok(said.map(|said| line(&said)))
    }

    async fn base(&self, with: &ComparedWith) -> Result<String, Refusal> {
        if let ComparedWith::Since(name) = with {
            return self.commit(name).await?.ok_or_else(|| {
                Refusal::new(Reason::InvalidParams, "Git knows no commit with this name")
            });
        }
        let mut main = None;
        for name in ["remotes/origin/HEAD", "heads/main", "heads/master"] {
            if main.is_none() {
                main = self.commit(&format!("refs/{name}")).await?;
            }
        }
        let main = main.unwrap_or_else(|| "HEAD".to_owned());
        let said = self.git(&["merge-base", "HEAD", &main], &[]).await?;
        said.map(|said| line(&said)).ok_or_else(|| {
            let why = "Git finds no commit where this branch began. '--since' can name one";
            Refusal::new(Reason::Folder, why)
        })
    }
}

/// Which files are different in this repository, with what is not committed and new files.
pub async fn differs(core: &Core, root: &Path, with: &ComparedWith) -> Result<Differs, Refusal> {
    let look = |env: &Environment| on_path(env, "git").map(|git| (git, env.clone()));
    let found = core.login.find("git", look).await;
    let ((git, env), _) = found.or_else(|why| refuse(Reason::Command, why))?;
    let all = async {
        let off = off(&git, &env, root).await?;
        let root = root.to_owned();
        let asks = Asks {
            git,
            env,
            root,
            off,
        };
        let base = asks.base(with).await?;
        // Not `git diff`: when only the time of a file is new, that writes the index, and an agent can need it now. This
        // one says for which commit it looked, so that an agent can commit meanwhile.
        let words = ["--porcelain=v2", "--branch", "--no-ahead-behind"];
        let now = status(&asks.git, &asks.env, &asks.root, &asks.off, &words).await?;
        let head = now.strip_prefix(b"# branch.oid ").and_then(|now| {
            let end = now.iter().position(|byte| *byte == 0)?;
            Some(line(&now[..end]))
        });
        let words = [
            "diff-tree",
            "-r",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
        ];
        let words = [
            &words[..],
            &[&base, head.as_deref().unwrap_or("HEAD"), "--"],
        ]
        .concat();
        let Some(committed) = asks.git(&words, &[]).await? else {
            return refuse(Reason::System, "Git does not say what changed");
        };
        let files = differ(&committed, &now, &asks.root);
        if files.len() > MOST {
            let why = format!(
                "{} files are different, and a review has at most {MOST}. '--since' can name a later commit",
                files.len()
            );
            return refuse(Reason::NoRoom, why);
        }
        Ok(Differs { asks, base, files })
    };
    in_time(all).await
}

/// The same files with their old texts. One that is as it was then is not there any more.
pub async fn texts(differs: &Differs) -> Result<BTreeMap<PathBuf, Changed>, Refusal> {
    let Differs { asks, files, .. } = differs;
    let all = async {
        // By their IDs, so that no name of a file is a part of what Git is asked. Their sizes first: one can be larger
        // than the memory.
        let known = files
            .iter()
            .filter_map(|(file, sides)| Some((file, &sides.old.as_ref()?.id)));
        let known: Vec<_> = known.collect();
        let input: String = known.iter().map(|(_, id)| format!("{id}\n")).collect();
        let sizes = asks.git(&["cat-file", "--batch-check"], input.as_bytes());
        let sizes = String::from_utf8(sizes.await?.unwrap_or_default()).unwrap_or_default();
        let (mut short, mut all, mut input) = (Vec::new(), 0_u64, String::new());
        for ((file, id), about) in known.iter().zip(sizes.lines()) {
            let size = about.split(' ').nth(2);
            let size = size.and_then(|size| size.parse::<u64>().ok());
            if let Some(size) = size.filter(|size| *size <= LONGEST && all + size <= ALL) {
                all += size;
                short.push((*file).clone());
                input += &format!("{id}\n");
            }
        }
        let said = asks.git(&["cat-file", "--batch"], input.as_bytes());
        let Some(said) = said.await? else {
            return refuse(Reason::System, "Git does not give the old texts");
        };
        let mut rest = &said[..];
        let texts = short.into_iter().map(|file| (file, object(&mut rest)));
        let is_text = |old: &&[u8]| preview::is_text(old);
        let mut texts: BTreeMap<_, _> = texts
            .filter_map(|(file, old)| Some((file, old.filter(is_text)?.to_owned())))
            .collect();
        let files = files.clone();
        let look = move || {
            let compared = files.into_iter().filter_map(|(file, sides)| {
                let kind = match &sides {
                    Sides { old: None, .. } => "new",
                    Sides { now: None, .. } => "deleted",
                    _ => "changed",
                };
                let old = match kind {
                    "new" => Some(Vec::new()),
                    _ => texts.remove(&file),
                };
                let old = old.filter(|_| can_compare(&file));
                // Such as a change that was committed, and is taken back since then.
                let has_mode =
                    (sides.old.as_ref()).is_some_and(|old| Some(&old.mode) == sides.now.as_ref());
                let is_same = has_mode && old.is_some() && fs::read(&file).ok() == old;
                let id = sides.old.map_or(String::new(), |old| old.id);
                (!is_same).then_some((file, Changed { kind, id, old }))
            });
            compared.collect()
        };
        let looked = spawn_blocking(look).await;
        looked.or_else(|_| refuse(Reason::System, "looking at the files failed"))
    };
    in_time(all).await
}

async fn in_time<T>(all: impl Future<Output = Result<T, Refusal>>) -> Result<T, Refusal> {
    match timeout(TIME, all).await {
        Ok(found) => found,
        Err(_) => refuse(Reason::NoAnswer, "Git does not answer"),
    }
}

fn line(said: &[u8]) -> String {
    String::from_utf8_lossy(said).trim().to_owned()
}

/// A file in the commit to compare with, and the kind of the one on the disk now, such as `100644`. `None`: none is there.
#[derive(Clone)]
struct Sides {
    old: Option<Was>,
    now: Option<String>,
}

#[derive(Clone)]
struct Was {
    mode: String,
    id: String,
}

/// `committed`: of each file `:100644 100644 <ID> <ID> M`, and its name. `now`: what `status` says since then.
fn differ(committed: &[u8], now: &[u8], root: &Path) -> BTreeMap<PathBuf, Sides> {
    let place = |name: &[u8]| root.join(OsStr::from_bytes(name));
    let text = |part: &[u8]| String::from_utf8_lossy(part).into_owned();
    let there = |mode: &[u8]| (mode != b"000000").then(|| text(mode));
    let was = |mode: &[u8], id: &[u8]| there(mode).map(|mode| Was { mode, id: text(id) });
    let mut files = BTreeMap::new();
    let said: Vec<_> = committed.split(|byte| *byte == 0).collect();
    for [about, name] in said.as_chunks::<2>().0 {
        let about = about.strip_prefix(b":").unwrap_or(about);
        let about: Vec<_> = about.split(|byte| *byte == b' ').collect();
        if let [old_mode, new_mode, id, ..] = about[..] {
            let (old, now) = (was(old_mode, id), there(new_mode));
            files.insert(place(name), Sides { old, now });
        }
    }
    for one in now.split(|byte| *byte == 0) {
        // The name is the last part, and can have blanks.
        let part = |count| one.splitn(count, |byte| *byte == b' ').collect::<Vec<_>>();
        let (name, old, now) = match one.first() {
            Some(b'1') => match part(9)[..] {
                [_, _, _, head, _, now, id, _, name] => (name, was(head, id), there(now)),
                _ => continue,
            },
            // Two branches changed it. Ours is the commit here.
            Some(b'u') => match part(11)[..] {
                [_, _, _, _, ours, _, now, _, id, _, name] => (name, was(ours, id), there(now)),
                _ => continue,
            },
            // It says nothing of the mode.
            Some(b'?') => (&one[2..], None, Some(String::new())),
            _ => continue,
        };
        files
            .entry(place(name))
            .or_insert(Sides { old, now: None })
            .now = now;
    }
    // Another repository in this one has no text. One that Git does not know has a `/` at its end.
    let is_other = |mode: Option<&String>| mode.is_some_and(|mode| mode == "160000");
    files.retain(|file, Sides { old, now }| {
        !(old.is_none() && now.is_none())
            && !is_other(old.as_ref().map(|old| &old.mode))
            && !is_other(now.as_ref())
            && !file.as_os_str().as_bytes().ends_with(b"/")
    });
    files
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

/// What is not committed, in this folder. It never writes the index.
async fn status(
    git: &Path,
    env: &Environment,
    folder: &Path,
    off: &[(OsString, &str)],
    how: &[&str],
) -> Result<Vec<u8>, Refusal> {
    let words = [
        "-z",
        "--untracked-files=all",
        "--no-renames",
        "--ignore-submodules=dirty",
        "--",
        ".",
    ];
    let words = [&["status"], how, &words].concat();
    let out = run(git, env, folder, &words, off, &[]).await?;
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
    // Git goes to the folder itself. For `current_dir`, this thread would wait until it is there, and a disk that does not
    // answer would stop the server.
    command
        .arg("-C")
        .arg(folder)
        .args(words)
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
        // Another repository in this one, such as a worktree.
        if one.ends_with(b"/") {
            continue;
        }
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

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[tokio::test]
    async fn only_git_goes_to_the_folder() {
        let folder = std::env::temp_dir().join(format!("kea-changed-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let git = folder.join("git");
        fs::write(&git, "#!/bin/sh\n/bin/pwd\necho \"$@\"\n").unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
        let env = Environment(Vec::new());
        let said = run(&git, &env, &folder, &["status"], &[], &[]).await;
        let said = String::from_utf8(said.unwrap().stdout).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        let here = std::env::current_dir().unwrap();
        let wanted = format!("{}\n-C {} status\n", here.display(), folder.display());
        assert_eq!(said, wanted);
    }
}
