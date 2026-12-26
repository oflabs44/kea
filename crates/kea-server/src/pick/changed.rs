//! The files that differ from the last commit of Git, for the picker. `git` says it, and starts nothing that the
//! repository names: whoever made that repository would else run programs here.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use kea_protocol::rpc::Reason;
use kea_protocol::text::Environment;
use tokio::process::Command;
use tokio::time::timeout;

use crate::editor::on_path;
use crate::model::{Refusal, refuse};

const TIME: Duration = Duration::from_secs(10);

/// Each file, and `new`, `changed`, `deleted`, or `conflict`.
pub async fn of(
    env: &Environment,
    folders: &[PathBuf],
) -> Result<BTreeMap<PathBuf, &'static str>, Refusal> {
    let Some(git) = on_path(env, "git") else {
        return refuse(
            Reason::Command,
            "there is no 'git' on the PATH of your login shell",
        );
    };
    let all = async {
        let (mut found, mut is_any) = (BTreeMap::new(), false);
        for folder in folders {
            let of = folder.clone();
            let look = move || {
                of.ancestors()
                    .find(|root| root.join(".git").exists())
                    .map(Path::to_owned)
            };
            if let Ok(Some(root)) = tokio::task::spawn_blocking(look).await {
                is_any = true;
                read(&status(&git, env, folder).await?, &root, &mut found);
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
    let said = timeout(TIME, run(&git, env, root, &words, &[])).await;
    let said = said.ok()?.ok().filter(|said| said.status.success())?;
    Some(String::from_utf8_lossy(&said.stdout).trim().to_owned())
}

async fn status(git: &Path, env: &Environment, folder: &Path) -> Result<Vec<u8>, Refusal> {
    // A file system monitor and a hook are programs, and so is a filter. Also one of the person's own setup: that of
    // Git LFS runs what the repository names. Without it, a file of LFS can count as changed when only its time is new.
    let mut off: Vec<(OsString, &str)> = vec![
        ("core.fsmonitor".into(), "false"),
        ("core.hooksPath".into(), "/dev/null"),
    ];
    let named = r"^(filter\.|core\.hookspath$)";
    let words = ["config", "-z", "--name-only", "--get-regexp", named];
    let said = run(git, env, folder, &words, &off).await?.stdout;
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
    let out = run(git, env, folder, &words, &off).await?;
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
) -> Result<std::process::Output, Refusal> {
    let mut command = Command::new(git);
    command
        .args(words)
        .current_dir(folder)
        .stdin(Stdio::null())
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
    let out = command.output().await;
    out.or_else(|e| refuse(Reason::System, format!("cannot start Git: {e}")))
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
