//! Keeps the folder of a project the same as its repository in the account: it commits, fetches, merges, and pushes.
//! Agents use the folder as any clone at the same time. So it never forces, it leaves alone what somebody is in the
//! middle of, and a merge changes the files in one step or not at all.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::text::Environment;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::task::spawn_blocking;
use tokio::time::{Instant, sleep, timeout};

use super::{FromAccount, Link};
use crate::core::Core;
use crate::editor::on_path;
use crate::file;

/// Nobody wrote to a file for so long, so it is whole.
const QUIET: Duration = Duration::from_secs(2);
/// Many changes at once are one.
const TOGETHER: Duration = Duration::from_millis(300);
/// The next look when something was in the way.
const AGAIN: Duration = Duration::from_secs(5);
/// The next look at a folder that the system does not watch for Kea.
const UNWATCHED: Duration = Duration::from_secs(30);
/// A slow network with a large file.
const LONGEST: Duration = Duration::from_secs(600);
/// Where Kea keeps the `main` of the account.
const THEIRS: &str = "refs/kea/cloud";

/// How a look at the files went.
enum Done {
    Same,
    /// Only for a moment, such as a file that somebody writes to.
    Soon(Duration),
    Waits(String),
}

/// One keeper for each project that is not local.
pub async fn keep_all(core: Arc<Core>) {
    let mut revisions = core.revisions();
    loop {
        revisions.borrow_and_update();
        let all: Vec<_> = core.look(|model| {
            let all = model.projects.iter();
            let all = all.filter(|project| !project.stage.goes());
            all.filter_map(|p| Some((p.place.id()?.to_owned(), path(p.notes_folder.as_ref()?))))
                .collect()
        });
        for (id, folder) in all {
            let mut inner = core.cloud.lock();
            if !inner.keepers.contains_key(&id) {
                let wake = inner.keepers.entry(id.clone()).or_default().wake.clone();
                drop(inner);
                tokio::spawn(keep(core.clone(), id, folder, wake));
            }
        }
        // The sender is in `core`.
        let _ = revisions.changed().await;
    }
}

fn path(folder: &kea_protocol::text::Text) -> PathBuf {
    PathBuf::from(std::ffi::OsString::from(folder.clone()))
}

/// Until the project is local, or goes.
async fn keep(core: Arc<Core>, id: String, folder: PathBuf, wake: Arc<Notify>) {
    let mut keeper = Keeper {
        core: core.clone(),
        id: id.clone(),
        folder,
        access: None,
    };
    let mut watcher = None;
    let is_kept = |core: &Core| {
        core.look(|model| {
            let mut all = model.projects.iter();
            all.any(|p| p.place.id() == Some(&id) && !p.stage.goes())
        })
    };
    while is_kept(&core) {
        if watcher.is_none() {
            watcher = watch(&keeper.folder, wake.clone()).await;
        }
        let (waits, next) = match keeper.look().await {
            Ok(Done::Same) => (None, None),
            Ok(Done::Soon(next)) => (None, Some(next)),
            Ok(Done::Waits(why)) | Err(why) => (Some(why), Some(AGAIN)),
        };
        if let Some(own) = core.cloud.lock().keepers.get_mut(&id) {
            own.waits = waits;
        }
        let next = next.or(watcher.is_none().then_some(UNWATCHED));
        let mut revisions = core.revisions();
        let ends = async {
            while is_kept(&core) {
                let _ = revisions.changed().await;
            }
        };
        tokio::select! {
            () = wake.notified() => sleep(TOGETHER).await,
            () = async { sleep(next.unwrap_or_default()).await }, if next.is_some() => {}
            () = ends => {}
        }
    }
    core.cloud.lock().keepers.remove(&id);
}

/// `None`: the system cannot, such as when it watches too many folders already.
async fn watch(folder: &Path, wake: Arc<Notify>) -> Option<RecommendedWatcher> {
    let folder = folder.to_owned();
    let watched = spawn_blocking(move || {
        let changed = move |event: notify::Result<notify::Event>| {
            // Of its own folder, Git's work on a commit or a status is no change, but a new commit is.
            let counts = |path: &PathBuf| {
                let mut below = path
                    .components()
                    .skip_while(|part| part.as_os_str() != ".git");
                match (below.next(), below.next()) {
                    (Some(_), Some(part)) => {
                        ["refs", "HEAD"].iter().any(|own| part.as_os_str() == *own)
                    }
                    _ => true,
                }
            };
            match event {
                Ok(event) if matches!(event.kind, EventKind::Access(_)) => {}
                Ok(event) if !event.paths.iter().any(counts) => {}
                _ => wake.notify_one(),
            }
        };
        let mut watcher = notify::recommended_watcher(changed).ok()?;
        watcher.watch(&folder, RecursiveMode::Recursive).ok()?;
        Some(watcher)
    });
    watched.await.ok()?
}

struct Keeper {
    core: Arc<Core>,
    id: String,
    folder: PathBuf,
    access: Option<Access>,
}

/// What the folder has to reach the repository.
struct Access {
    /// The address of the account that gave it.
    from: String,
    /// The name of the remote: `origin`, or `kea` in a folder that had an `origin` before.
    remote: &'static str,
    until: Instant,
}

impl Keeper {
    /// Runs Git as the person would, without their hooks: those are for commits of their own.
    async fn run(&self, words: &[&str], input: &[u8]) -> Result<Output, String> {
        let (env, _) = self.core.login.get().await;
        let git =
            on_path(&env, "git").ok_or("there is no 'git' on the PATH of your login shell")?;
        let mut command = Command::new(git);
        command
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(words)
            .current_dir(&self.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let Environment(env) = env;
        let env = env.into_iter();
        command.env_clear().envs(env.map(|(name, value)| {
            (
                std::ffi::OsString::from(name),
                std::ffi::OsString::from(value),
            )
        }));
        for who in ["AUTHOR", "COMMITTER"] {
            command.env(format!("GIT_{who}_NAME"), "Kea");
            command.env(format!("GIT_{who}_EMAIL"), "kea@localhost");
        }
        // Without the second one, a `*` in the name of a file would mean many.
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("LC_ALL", "C");
        let ran = async {
            let mut child = command.spawn()?;
            let mut to = child.stdin.take().expect("it is a pipe");
            // One that ends early says why itself.
            let wrote = async {
                let _ = to.write_all(input).await;
                drop(to);
            };
            tokio::join!(wrote, child.wait_with_output()).1
        };
        let ran = timeout(LONGEST, ran).await;
        ran.map_err(|_| format!("'git {}' took too long", words[0]))?
            .map_err(|e| format!("cannot run Git in {}: {e}", self.folder.display()))
    }

    async fn git(&self, words: &[&str]) -> Result<String, String> {
        self.git_with(words, b"").await
    }

    async fn git_with(&self, words: &[&str], input: &[u8]) -> Result<String, String> {
        let out = self.run(words, input).await?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            return Err(format!("'git {}' failed: {}", words[0], said.trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
    }

    /// The commit that a name has now.
    async fn at(&self, name: &str) -> Result<Option<String>, String> {
        let out = self
            .run(&["rev-parse", "-q", "--verify", name], b"")
            .await?;
        let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        Ok((out.status.success() && !id.is_empty()).then_some(id))
    }

    async fn look(&mut self) -> Result<Done, String> {
        if !self.folder.is_dir() {
            return Err(format!("the folder {} is gone", self.folder.display()));
        }
        if !self.folder.join(".git").exists() {
            self.git(&["init", "-q", "-b", "main"]).await?;
            // It says from the start that Kea made the repository: see `notes::fate`. `renew` fills it.
            std::fs::write(self.folder.join(".git/kea"), "").map_err(|e| e.to_string())?;
        }
        if let Some(why) = self.in_the_middle().await? {
            return Ok(Done::Waits(why));
        }
        let is_all = self.commit_quiet().await?;
        let is_connected = matches!(self.core.cloud.lock().link, Link::Connected(_));
        if !is_connected {
            return Ok(Done::Waits(
                "your Cloudflare account is not connected".to_owned(),
            ));
        }
        // The list has it only after the account heard of it.
        let Some(head) = self.core.cloud.lock().heads.get(&self.id).cloned() else {
            return Ok(Done::Soon(AGAIN));
        };
        let remote = self.renew().await?;
        self.same(remote, head).await?;
        Ok(match is_all {
            true => Done::Same,
            false => Done::Soon(QUIET),
        })
    }

    /// Why an agent or the person must finish something first.
    async fn in_the_middle(&self) -> Result<Option<String>, String> {
        let own = self.folder.join(".git");
        for name in [
            "MERGE_HEAD",
            "rebase-merge",
            "rebase-apply",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "index.lock",
        ] {
            if own.join(name).exists() {
                return Ok(Some(format!("Git is in the middle of something ({name})")));
            }
        }
        let on = self.run(&["symbolic-ref", "-q", "HEAD"], b"").await?;
        let is_main = on.stdout.trim_ascii() == b"refs/heads/main";
        Ok((!is_main).then(|| "the folder is not on the branch 'main'".to_owned()))
    }

    /// Commits the files that nobody writes to now. `false`: some are left for the next time.
    async fn commit_quiet(&self) -> Result<bool, String> {
        let words = [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ];
        let said = self.run(&words, b"").await?;
        if !said.status.success() {
            let why = String::from_utf8_lossy(&said.stderr);
            return Err(format!("'git status' failed: {}", why.trim()));
        }
        let (mut add, mut ready, mut is_all) = (Vec::new(), Vec::new(), true);
        for one in said
            .stdout
            .split(|byte| *byte == 0)
            .filter(|one| one.len() > 3)
        {
            let name = &one[3..];
            // A repository inside this one is somebody's own.
            if name.ends_with(b"/") {
                continue;
            }
            let file = self.folder.join(OsStr::from_bytes(name));
            let changed = std::fs::symlink_metadata(file).and_then(|file| file.modified());
            // A time in the future says nothing.
            if changed.is_ok_and(|at| at.elapsed().is_ok_and(|age| age < QUIET)) {
                is_all = false;
                continue;
            }
            for list in [Some(&mut ready), (one[1] != b' ').then_some(&mut add)] {
                list.into_iter().for_each(|list| {
                    list.extend_from_slice(name);
                    list.push(0);
                });
            }
        }
        let from = ["--pathspec-from-file=-", "--pathspec-file-nul"];
        if !add.is_empty() {
            self.git_with(&["add", "-A", from[0], from[1]], &add)
                .await?;
        }
        if !ready.is_empty() {
            // `--only`: what an agent has staged for a commit of its own stays staged.
            let words = [
                "commit",
                "-q",
                "--no-verify",
                "--only",
                "-m",
                "Saved",
                from[0],
                from[1],
            ];
            let out = self.run(&words, &ready).await?;
            // One ends with 1 and no error when there is nothing to commit any more.
            if !out.status.success() && !out.stderr.is_empty() {
                let why = String::from_utf8_lossy(&out.stderr);
                return Err(format!("'git commit' failed: {}", why.trim()));
            }
        }
        Ok(is_all)
    }

    /// Gives the folder its remote and a token, so that Git works there for everybody as in any clone.
    async fn renew(&mut self) -> Result<&'static str, String> {
        let account = self.core.cloud.lock().account.clone();
        let from = account.map(|account| account.address).unwrap_or_default();
        if let Some(access) = &self.access
            && access.from == from
            && Instant::now() < access.until
        {
            return Ok(access.remote);
        }
        let asked = self
            .core
            .cloud
            .ask(&self.id, json!({ "t": "git", "id": self.id }));
        let (remote, token, lives) = match asked.await {
            Some(FromAccount::Git {
                remote,
                token,
                lives,
                ..
            }) => (remote, token, lives),
            Some(FromAccount::Failed { why, .. }) => {
                return Err(format!(
                    "your Cloudflare account gave no access to the repository: {why}"
                ));
            }
            _ => {
                let why =
                    "your Cloudflare account did not answer when Kea asked for the repository";
                return Err(why.to_owned());
            }
        };
        // They become lines of a file that tells Git what to run.
        let is_plain =
            |text: &str| !text.contains(|c: char| c.is_control() || c == '"' || c == '\\');
        if !is_plain(&remote) || !is_plain(&token) {
            return Err("the answer of your Cloudflare account makes no sense".to_owned());
        }
        // The token is in the file.
        let own = self.folder.join(".git");
        let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&own, private).map_err(|e| e.to_string())?;
        let words = ["config", "--local", "--no-includes", "remote.origin.url"];
        let name = match self.run(&words, b"").await?.status.success() {
            true => "kea",
            false => "origin",
        };
        // Not as an argument, where each program of this computer could read it.
        let mut config = format!(
            "[http \"{remote}\"]\n\textraHeader = \"Authorization: Bearer {token}\"\n\
             [remote \"{name}\"]\n\turl = \"{remote}\"\n\tfetch = +refs/heads/*:refs/remotes/{name}/*\n"
        );
        if name == "origin" {
            config += "[branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/main\n";
        }
        let before = std::fs::read_to_string(own.join("kea")).unwrap_or_default();
        if !before.contains(&format!("url = \"{remote}\"\n")) {
            // What Kea knows is of another repository, such as of an account before.
            self.git(&["update-ref", "-d", THEIRS]).await?;
        }
        // In one step: `notes::fate` and each Git of an agent can read it now.
        let written = spawn_blocking(move || file::swap(&own, "kea", config.as_bytes())).await;
        (written.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        self.git(&["config", "include.path", "kea"]).await?;
        let until = Instant::now() + Duration::from_secs(lives / 2);
        self.access = Some(Access {
            from,
            remote: name,
            until,
        });
        Ok(name)
    }

    /// `head`: the newest commit there, as the account says.
    async fn same(&self, remote: &str, head: Option<String>) -> Result<(), String> {
        let mut fetches = head.is_some() && head != self.at(THEIRS).await?;
        for _ in 0..5 {
            if fetches {
                let from = format!("+refs/heads/main:{THEIRS}");
                self.git(&["fetch", "-q", "--no-write-fetch-head", remote, &from])
                    .await?;
            }
            self.take_in().await?;
            let (mine, theirs) = (self.at("refs/heads/main").await?, self.at(THEIRS).await?);
            if mine != theirs
                && let Some(mine) = &mine
            {
                let to = format!("{mine}:refs/heads/main");
                let out = self
                    .run(&["push", "-q", "--porcelain", remote, &to], b"")
                    .await?;
                if !out.status.success() {
                    // Another computer was first.
                    if String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .any(|line| line.starts_with('!'))
                    {
                        fetches = true;
                        continue;
                    }
                    let why = String::from_utf8_lossy(&out.stderr);
                    return Err(format!("'git push' failed: {}", why.trim()));
                }
                self.git(&["update-ref", THEIRS, mine]).await?;
            }
            // Also when only this message was lost the last time.
            if mine.is_some() && mine != head {
                self.core
                    .cloud
                    .tell(&json!({ "t": "pushed", "id": self.id, "head": mine }));
            }
            return Ok(());
        }
        Err("another computer pushes all the time".to_owned())
    }

    /// Puts what the account has into the files. It fails, and changes nothing, when that would touch a file with
    /// changes that nobody committed yet.
    async fn take_in(&self) -> Result<(), String> {
        let Some(theirs) = self.at(THEIRS).await? else {
            return Ok(());
        };
        let Some(mine) = self.at("refs/heads/main").await? else {
            self.git(&["merge", "-q", "--ff-only", THEIRS]).await?;
            return Ok(());
        };
        let has = async |old: &str, new: &str| {
            let out = self
                .run(&["merge-base", "--is-ancestor", old, new], b"")
                .await?;
            Ok::<_, String>(out.status.success())
        };
        if has(&theirs, &mine).await? {
            return Ok(());
        }
        if has(&mine, &theirs).await? {
            self.git(&["merge", "-q", "--ff-only", THEIRS]).await?;
            return Ok(());
        }
        // Where both changed the same lines, the file gets both, with the marks of Git between them.
        self.git(&["update-ref", "refs/kea/this-computer", &mine])
            .await?;
        let words = [
            "merge-tree",
            "--write-tree",
            "--allow-unrelated-histories",
            "--name-only",
            "--no-messages",
            "kea/this-computer",
            "kea/cloud",
        ];
        let out = self.run(&words, b"").await?;
        let said = String::from_utf8_lossy(&out.stdout);
        let Some(tree) = said
            .lines()
            .next()
            .filter(|_| matches!(out.status.code(), Some(0 | 1)))
        else {
            let why = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "'git merge-tree' failed: {}. It needs Git 2.38 or newer",
                why.trim()
            ));
        };
        let words = [
            "commit-tree",
            tree,
            "-p",
            &mine,
            "-p",
            &theirs,
            "-m",
            "From two computers",
        ];
        let both = self.git(&words).await?;
        self.git(&["merge", "-q", "--ff-only", &both]).await?;
        Ok(())
    }
}
