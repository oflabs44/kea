//! The sandbox around a plugin: no files but its own folder, no other program, no variable but the time zone, and
//! the network only for one that asks for it.
//! There is no way around it here: without one, no plugin runs. Adapted from trial 1 (decision 1).
//!
//! Two gaps on Linux: a socket in the folder of a plugin can be reached, and only Node's own switch refuses it. With
//! the network, that switch is open, and sockets with abstract names can be reached too, such as that of X11.

use std::path::Path;

use tokio::process::Command;

use crate::sys;

/// Where a plugin sees its folder.
pub fn seen(folder: &Path) -> &Path {
    match cfg!(target_os = "macos") {
        true => folder,
        false => Path::new("/plugin"),
    }
}

pub const PROGRAM: &str = match cfg!(target_os = "macos") {
    true => "/usr/bin/sandbox-exec",
    false => "/usr/bin/bwrap",
};

/// Node in the sandbox. Its arguments come after this.
pub async fn node(node: &Path, folder: &Path, network: bool) -> Result<Command, String> {
    let mut command = Command::new(PROGRAM);
    command.env_clear();
    fill(&mut command, node, folder, network).await?;
    // The second layer. It also gives an error that says what is not allowed.
    command.arg(node).args(["--permission", "--no-warnings"]);
    command.arg("--max-old-space-size=256");
    let mut read = std::ffi::OsString::from("--allow-fs-read=");
    read.push(seen(folder));
    command.arg(read);
    if network {
        command.arg("--allow-net");
    }
    Ok(command)
}

#[cfg(target_os = "linux")]
async fn fill(
    command: &mut Command,
    node: &Path,
    folder: &Path,
    network: bool,
) -> Result<(), String> {
    command.args(["--unshare-all", "--die-with-parent", "--new-session"]);
    command.args(["--clearenv", "--cap-drop", "ALL", "--dev", "/dev"]);
    // Only the libraries that Node loads, because their folders have programs too.
    let mut ldd = Command::new("/usr/bin/ldd");
    let ldd = ldd.arg(node).env_clear().kill_on_drop(true).output().await;
    let ldd = ldd.map_err(|e| format!("cannot run /usr/bin/ldd: {e}"))?;
    let libraries = String::from_utf8_lossy(&ldd.stdout).into_owned();
    for line in libraries.lines() {
        if let Some(path) = line.split_whitespace().find(|word| word.starts_with('/')) {
            command.args(["--ro-bind", path, path]);
        }
    }
    command.arg("--ro-bind").args([node, node]);
    command.arg("--ro-bind").args([folder, seen(folder)]);
    command.arg("--chdir").arg(seen(folder));
    if let Some(zone) = sys::time_zone() {
        command.args(["--setenv", "TZ", &zone]);
    }
    if network {
        command.arg("--share-net");
        // How the system finds the address of a name. Node has its own certificates.
        for file in ["/etc/resolv.conf", "/etc/hosts", "/etc/nsswitch.conf"] {
            command.args(["--ro-bind-try", file, file]);
        }
    }
    // Both are in memory, which nothing else limits.
    command.args(["--remount-ro", "/dev", "--remount-ro", "/"]);
    Ok(())
}

/// Node asks about the folders above what it opens. `system.sb` lets a program read some files that no plugin needs. What
/// is left are the names in `/`, and the names of the user, the machine, and its network cards.
#[cfg(target_os = "macos")]
async fn fill(
    command: &mut Command,
    node: &Path,
    folder: &Path,
    network: bool,
) -> Result<(), String> {
    const RULES: &str = r#"(version 1)
(deny default)
(import "system.sb")
(deny file-read* (literal "/private/etc/passwd") (literal "/private/etc/master.passwd") (subpath "/System/Library/Keychains"))
(allow process-exec (literal (param "NODE")))
(allow file-read-metadata (path-ancestors (param "NODE")) (path-ancestors (param "PLUGIN")))
(allow file-read* (literal (param "NODE")) (subpath (param "PLUGIN")))
(allow signal (target self))"#;
    for (name, path) in [("NODE=", node), ("PLUGIN=", folder)] {
        let mut value = std::ffi::OsString::from(name);
        value.push(path);
        command.arg("-D").arg(value);
    }
    // Not every socket: that of Kea is one too.
    const NETWORK: &str = r#"
(system-network)
(allow network-outbound (remote ip) (literal "/private/var/run/mDNSResponder"))
(allow network-bind network-inbound (local ip))"#;
    let rules = [RULES, if network { NETWORK } else { "" }].concat();
    command.arg("-p").arg(rules).current_dir(folder);
    command.env("HOME", "/var/empty");
    if let Some(zone) = sys::time_zone() {
        command.env("TZ", zone);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Node's own switch refuses it too, and would hide a hole here.
    #[test]
    fn without_the_switch_of_node_a_file_outside_is_not_even_seen() {
        const ASKS: &str = "for (const file of process.argv.slice(1)) \
             try { console.log(require('fs').statSync(file).size) } catch (e) { console.log('no') }";
        let Some(found) = std::env::var_os("KEA_TEST_NODE") else {
            panic!("KEA_TEST_NODE is the folder of the Node for the tests");
        };
        let node = Path::new(&found).join("bin/node").canonicalize().unwrap();
        let folder = std::env::temp_dir().join(format!("kea-cage-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("plugin")).unwrap();
        let folder = folder.canonicalize().unwrap();
        let plugin = folder.join("plugin");
        std::fs::write(plugin.join("own"), "1234").unwrap();
        std::fs::write(folder.join("other"), "1234").unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let out = runtime.block_on(async {
            let mut command = Command::new(PROGRAM);
            command.env_clear();
            fill(&mut command, &node, &plugin, true).await.unwrap();
            command.arg(&node).args(["-e", ASKS]);
            command.arg(seen(&plugin).join("own"));
            command.args([&folder.join("other"), Path::new("/etc/passwd")]);
            command.output().await.unwrap()
        });
        let _ = std::fs::remove_dir_all(&folder);
        let said = String::from_utf8_lossy(&out.stdout);
        assert_eq!(said, "4\nno\nno\n", "{out:?}");
    }
}
