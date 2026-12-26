//! The sandbox around a plugin: no network, no files but its own folder, no other program, and no variable.
//! There is no way around it here: without one, no plugin runs. Adapted from trial 1 (decision 1).

use std::io::ErrorKind;
use std::path::Path;

use tokio::process::Command;

/// Where a plugin sees its folder.
#[cfg(target_os = "linux")]
pub fn seen(_: &Path) -> &Path {
    Path::new("/plugin")
}

#[cfg(target_os = "macos")]
pub fn seen(folder: &Path) -> &Path {
    folder
}

const PROGRAM: &str = match cfg!(target_os = "macos") {
    true => "/usr/bin/sandbox-exec",
    false => "/usr/bin/bwrap",
};

/// Node in the sandbox. Its arguments come after this.
pub async fn node(node: &Path, folder: &Path) -> Result<Command, String> {
    if let Err(e) = std::fs::metadata(PROGRAM) {
        let why = match e.kind() {
            ErrorKind::NotFound => "it is not on this machine".to_owned(),
            _ => e.to_string(),
        };
        return Err(format!(
            "a plugin runs only in a sandbox, and Kea makes it with {PROGRAM}: {why}"
        ));
    }
    let mut command = Command::new(PROGRAM);
    command.env_clear();
    fill(&mut command, node, folder).await?;
    // The second layer. It also gives an error that says what is not allowed.
    command.arg(node).args(["--permission", "--no-warnings"]);
    command.arg("--max-old-space-size=256");
    let mut read = std::ffi::OsString::from("--allow-fs-read=");
    read.push(seen(folder));
    command.arg(read);
    Ok(command)
}

#[cfg(target_os = "linux")]
async fn fill(command: &mut Command, node: &Path, folder: &Path) -> Result<(), String> {
    command.args(["--unshare-all", "--die-with-parent", "--new-session"]);
    command.args(["--clearenv", "--cap-drop", "ALL", "--dev", "/dev"]);
    // Only the libraries that Node loads, because their folders have programs too.
    let mut ldd = Command::new("/usr/bin/ldd");
    let ldd = ldd.arg(node).env_clear().env("LC_ALL", "C").output().await;
    let ldd = ldd.map_err(|e| format!("cannot run /usr/bin/ldd: {e}"))?;
    let libraries = String::from_utf8_lossy(&ldd.stdout).into_owned();
    for line in libraries.lines() {
        if let Some((name, _)) = line.split_once("=> not found") {
            return Err(format!("Node needs the library {}", name.trim()));
        }
        if let Some(path) = line.split_whitespace().find(|word| word.starts_with('/')) {
            command.args(["--ro-bind", path, path]);
        }
    }
    command.arg("--ro-bind").args([node, node]);
    command.arg("--ro-bind").args([folder, seen(folder)]);
    command.arg("--chdir").arg(seen(folder));
    // Both are in memory, which nothing else limits.
    command.args(["--remount-ro", "/dev", "--remount-ro", "/"]);
    Ok(())
}

/// Not tried on a Mac in this form. The same rules were, in trial 1.
#[cfg(target_os = "macos")]
async fn fill(command: &mut Command, node: &Path, folder: &Path) -> Result<(), String> {
    const RULES: &str = r#"(version 1)
(deny default)
(import "system.sb")
(allow process-exec (literal (param "NODE")))
(allow file-read-metadata)
(allow file-read* (literal (param "NODE")) (subpath (param "PLUGIN")))
(allow sysctl-read)
(allow signal (target self))"#;
    for (name, path) in [("NODE=", node), ("PLUGIN=", folder)] {
        let mut value = std::ffi::OsString::from(name);
        value.push(path);
        command.arg("-D").arg(value);
    }
    command.args(["-p", RULES]).current_dir(folder);
    command.env("HOME", "/var/empty");
    Ok(())
}
