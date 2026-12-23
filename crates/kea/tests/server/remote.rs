//! Another machine, without a network. The far one is the home of the test. The near one is a folder in
//! it, with its own settings and state, and with a script named `ssh` that takes the place of the real
//! one: it runs what it is given with a short PATH and nothing else of the environment.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::client::{Home, Way, eventually};
use crate::screens::home;
use crate::workers::tab;

/// `$2` is the address and `$3` the command, after the options. A file with the name of the address says
/// what happens on the way there.
const SSH: &str = r#"#!/bin/sh
near=${0%/bin/ssh}
echo "$*" >> "$near/calls"
while [ "$1" != -- ]; do shift; done
echo "$2" >> "$near/tried"
command=$3
far() { env -i HOME="$near/.." PATH=/usr/bin:/bin XDG_STATE_HOME="$near/../state" sh -c "$command"; }
if [ -e "$near/hosts/$2" ]; then . "$near/hosts/$2"; else far; fi
"#;

pub struct Near<'a> {
    far: &'a Home,
    pub path: PathBuf,
}

impl Near<'_> {
    /// It has one machine, `pc`, with these addresses.
    pub fn new<'a>(far: &'a Home, addresses: &[&str]) -> Near<'a> {
        let near = Near {
            path: far.path.join("near"),
            far,
        };
        for folder in ["bin", "hosts"] {
            fs::create_dir_all(near.path.join(folder)).unwrap();
        }
        let ssh = near.path.join("bin/ssh");
        fs::write(&ssh, SSH).unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
        // One of the places where it is looked for.
        let places = far.path.join(".local/bin");
        fs::create_dir_all(&places).unwrap();
        symlink(env!("CARGO_BIN_EXE_kea"), places.join("kea")).unwrap();
        near.settings(&format!(
            "[machines.pc]\naddresses = {addresses:?}\nprofile = {:?}\n",
            far.profile()
        ));
        near
    }

    pub fn settings(&self, text: &str) {
        let folder = self.path.join("config/kea-near");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("settings.toml"), text).unwrap();
    }

    /// What `ssh` does for this address: a piece of shell. `far` runs the command.
    pub fn host(&self, address: &str, script: &str) {
        fs::write(self.path.join("hosts").join(address), script).unwrap();
    }

    pub fn command(&self, program: &str) -> Command {
        let mut command = self.far.command(program);
        let path = std::env::var("PATH").unwrap();
        command
            .env("HOME", &self.path)
            .env(
                "PATH",
                format!("{}:{path}", self.path.join("bin").display()),
            )
            .env("XDG_STATE_HOME", self.path.join("state"))
            .env("XDG_CONFIG_HOME", self.path.join("config"))
            .env("KEA_PROFILE", "near");
        command
    }

    pub fn kea(&self, args: &[&str]) -> Output {
        let mut kea = self.command(env!("CARGO_BIN_EXE_kea"));
        kea.args(args).output().unwrap()
    }

    /// Runs a command on the far machine that works, and gives its result.
    pub fn run(&self, args: &[&str]) -> Value {
        let out = self.kea(&[&["--on", "pc", "--json"], args].concat());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {error}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// One that does not work: its exit code, and the reason and the text of its error.
    pub fn fails(&self, args: &[&str]) -> (i32, String, String) {
        let out = self.kea(&[&["--on", "pc", "--json"], args].concat());
        let error: Value = serde_json::from_slice(&out.stderr).expect("an error is JSON");
        let text = |name: &str| error["error"][name].as_str().unwrap().to_owned();
        (out.status.code().unwrap(), text("reason"), text("message"))
    }

    pub fn tried(&self) -> Vec<String> {
        let tried = fs::read_to_string(self.path.join("tried")).unwrap_or_default();
        let _ = fs::remove_file(self.path.join("tried"));
        tried.lines().map(str::to_owned).collect()
    }

    fn remembered(&self) -> Option<String> {
        fs::read_to_string(self.path.join("state/kea-near/machines/pc")).ok()
    }
}

#[test]
fn every_kind_of_command_works_on_another_machine() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let pane = near.run(&[
        "tab",
        "new",
        "shop",
        "--",
        "sh",
        "-c",
        "echo ready; read line; echo \"got $line\"; read line; exit 7",
        &far.mark(),
    ])["pane"]
        .to_string();
    let shown = |text: &str| {
        eventually(text, || {
            let screen = near.run(&["capture", &pane]);
            screen["screen"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row == text)
        });
    };
    shown("ready");
    near.run(&["pane", "send", &pane, "hello", "--enter"]);
    shown("got hello");
    let mut wait = near.command(env!("CARGO_BIN_EXE_kea"));
    let mut wait = wait.args(["wait", &pane, "--on=pc"]).spawn().unwrap();
    near.run(&["pane", "press", &pane, "enter"]);
    assert_eq!(wait.wait().unwrap().code(), Some(7));
    // The state is that of the far one, and there is no server here.
    let names = |all: Value| all["projects"][0]["name"].clone();
    assert_eq!(names(near.run(&["project", "list"])), "shop");
    assert_eq!(near.kea(&["project", "list"]).status.code(), Some(0));
    assert!(near.kea(&["--on", "pc", "--help"]).status.success());
    assert_eq!(near.fails(&["pane", "end", "99"]).1, "no_such_pane");
}

/// What another machine means by a pane or a path is not what it means here.
#[test]
fn a_pane_and_a_path_belong_to_the_other_machine() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let run = |args: &[&str]| {
        let mut kea = near.command(env!("CARGO_BIN_EXE_kea"));
        // A pane of this machine.
        kea.env("KEA_PANE", "3@00000000")
            .args(["--on", "pc"])
            .args(args);
        let out = kea.output().unwrap();
        let error = String::from_utf8(out.stderr).unwrap();
        (out.status.code().unwrap(), error)
    };
    let (code, why) = run(&["split"]);
    assert!(code == 2 && why.contains("<pane> is missing"), "{why}");
    for path in ["shop", "./shop", "/srv/../etc"] {
        let (code, why) = run(&["project", "new", "x", "--folder", path]);
        assert!(code == 2 && why.contains("whole path"), "{why}");
    }
    assert_eq!(run(&["project", "new", "x", "--folder", "/srv"]).0, 0);
    for own in ["serve", "connect", "machine"] {
        assert_eq!(run(&[own]).0, 2);
    }
}

#[test]
fn a_far_server_starts_only_for_a_good_command() {
    let far = Home::with_workers(Way::Session);
    let near = Near::new(&far, &["pc"]);
    let runs = || far.socket().exists();
    for args in [&["events"][..], &["server", "show"], &["server", "stop"]] {
        assert_eq!(near.fails(args).1, "no_server", "{args:?}");
    }
    assert_eq!(near.fails(&["nonsense"]).0, 2);
    assert!(!runs());
    near.run(&["project", "new", "shop"]);
    assert!(runs());
    assert_eq!(near.run(&["server", "start"]), json!({"started": false}));
    near.run(&["server", "stop"]);
    assert_eq!(near.run(&["server", "start"]), json!({"started": true}));
}

#[test]
fn what_a_far_shell_prints_first_is_skipped() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    // Also what looks a little like a frame, and a warning of ssh.
    near.host(
        "pc",
        r#"echo "** warning" >&2; printf 'Welcome!\n{"a":1}\n\000\000'; seq 5000; far"#,
    );
    near.run(&["project", "list"]);
    near.host("pc", "yes; far");
    let (code, _, why) = near.fails(&["project", "list"]);
    assert!(code == 3 && why.contains("startup files"), "{why}");
    near.host("pc", "echo This account is closed.; exit 1");
    let (code, _, why) = near.fails(&["project", "list"]);
    assert!(
        code == 3 && why.contains("This account is closed."),
        "{why}"
    );
}

#[test]
fn a_way_that_does_not_work_says_why() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.host(
        "pc",
        "echo 'me@pc: Permission denied (publickey).' >&2; exit 255",
    );
    let (code, reason, why) = near.fails(&["project", "list"]);
    assert_eq!((code, &*reason), (3, "unreachable"));
    assert!(why.contains("Permission denied"), "{why}");
    near.host("pc", "far");
    fs::remove_file(far.path.join(".local/bin/kea")).unwrap();
    let (code, _, why) = near.fails(&["project", "list"]);
    assert!(
        code == 3 && why.contains("Set 'kea' of this machine"),
        "{why}"
    );
    // The setting, in both forms.
    symlink(env!("CARGO_BIN_EXE_kea"), far.path.join("own-kea")).unwrap();
    for kea in ["~/own-kea", env!("CARGO_BIN_EXE_kea")] {
        near.settings(&format!(
            "[machines.pc]\naddresses = ['pc']\nprofile = {:?}\nkea = {kea:?}\n",
            far.profile()
        ));
        near.run(&["project", "list"]);
    }
    // One that is too old to know `connect`.
    near.host("pc", "echo \"kea: unknown argument 'connect'\" >&2; exit 2");
    assert!(
        near.fails(&["project", "list"])
            .2
            .contains("must be updated")
    );
    let out = near.kea(&["--on", "mac", "project", "list"]);
    let why = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.code() == Some(2) && why.contains("It has: pc"),
        "{why}"
    );
}

#[test]
fn a_server_of_another_version_is_named_with_both_versions() {
    let far = Home::new();
    let near = Near::new(&far, &["pc"]);
    let hello = r#"{"versions":{"version":9,"oldest":8},"role":"server","machine":"00000000000000000000000000000000","build":"7.7.7"}"#;
    let length = hello.len() + 1;
    near.host(
        "pc",
        &format!("printf '\\000\\000\\000\\{length:03o}\\001%s' '{hello}'; cat > /dev/null"),
    );
    let (code, _, why) = near.fails(&["project", "list"]);
    assert_eq!(code, 1);
    for part in ["too old", "7.7.7", "8 to 9", "1 to 1"] {
        assert!(why.contains(part), "{why}");
    }
}

/// This is what keeps typed text from the wrong machine.
#[test]
fn another_kea_in_the_place_of_the_known_one_gets_nothing() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc", "other"]);
    near.run(&["project", "list"]);
    let first = near.remembered().unwrap();
    let real = fs::read_to_string(far.folder().join("machine")).unwrap();
    assert_eq!(first, real);
    // As if this were another one from now on.
    let wrong = "0123456789abcdef".repeat(2);
    fs::write(near.path.join("state/kea-near/machines/pc"), &wrong).unwrap();
    near.tried();
    let (code, reason, why) = near.fails(&["project", "new", "secret"]);
    assert_eq!((code, &*reason), (3, "wrong_machine"));
    for part in [&*wrong, real.trim_end(), "kea machine forget pc"] {
        assert!(why.contains(part), "{why}");
    }
    assert_eq!(near.tried(), ["pc", "other"], "each address had its chance");
    assert_eq!(
        far.run(&["project", "list"])["projects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        near.remembered().unwrap(),
        wrong,
        "it is not learned by itself"
    );

    let listed = near.kea(&["machine", "list"]);
    assert!(String::from_utf8(listed.stdout).unwrap().contains(&wrong));
    let said = String::from_utf8(near.kea(&["machine", "forget", "pc"]).stdout).unwrap();
    assert!(
        said.contains(&wrong) && said.contains("next connection"),
        "{said}"
    );
    assert_eq!(near.remembered(), None);
    near.run(&["project", "list"]);
    assert_eq!(near.remembered().unwrap(), real);
}

#[test]
fn addresses_are_tried_in_their_order_and_a_dead_one_costs_little() {
    let (far, _server) = home();
    let near = Near::new(&far, &["home", "vpn", "pc"]);
    near.run(&["project", "list"]);
    assert_eq!(near.tried(), ["home"]);
    near.host("home", "exit 255");
    near.run(&["project", "list"]);
    assert_eq!(near.tried(), ["home", "vpn"]);
    // One that never answers does not end by itself. Nothing of it stays.
    near.host("home", r#"echo $$ > "$near/hangs"; exec sleep 1000"#);
    let begin = Instant::now();
    near.run(&["project", "list"]);
    assert!(
        begin.elapsed() < Duration::from_secs(8),
        "{:?}",
        begin.elapsed()
    );
    assert_eq!(near.tried(), ["home", "vpn"]);
    let hangs = fs::read_to_string(near.path.join("hangs")).unwrap();
    eventually("the dead way is ended", || {
        let alive = Command::new("kill").args(["-0", hangs.trim()]).output();
        !alive.unwrap().status.success()
    });
    near.host("vpn", "exit 255");
    near.host("home", "echo closed >&2; exit 255");
    near.host("pc", "echo broken >&2; exit 255");
    let (_, _, why) = near.fails(&["project", "list"]);
    for part in ["home: closed", "pc: broken"] {
        assert!(why.contains(part), "{why}");
    }
}

/// More than any socket or pipe holds, both ways at the same time.
#[test]
fn neither_direction_waits_for_the_other() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let pane = tab(&far, "exec sleep 1000").to_string();
    let text = "x".repeat(400 << 10);
    let args = json!({"pane": pane.parse::<u64>().unwrap(), "text": text});
    let mut ask = Vec::new();
    for id in 0..12 {
        let ask_one = json!({"jsonrpc": "2.0", "id": id, "method": "commands.call",
            "params": {"command": "pane.send", "args": args}});
        ask.push(ask_one.to_string());
        ask.push(json!({"jsonrpc": "2.0", "id": 100 + id, "method": "commands.list"}).to_string());
    }
    // Written whole before anything is read: only `kea connect` keeps it going.
    let mut bytes = Vec::new();
    let hello = r#"{"versions":{"version":1,"oldest":1},"role":"app","build":"test"}"#;
    for (kind, text) in
        std::iter::once((1, hello.to_owned())).chain(ask.into_iter().map(|a| (2, a)))
    {
        bytes.extend(u32::try_from(text.len() + 1).unwrap().to_be_bytes());
        bytes.push(kind);
        bytes.extend(text.into_bytes());
    }
    let asked = near.path.join("asked");
    fs::write(&asked, bytes).unwrap();
    let mut connect = far.command(env!("CARGO_BIN_EXE_kea"));
    connect
        .arg("connect")
        .stdin(fs::File::open(&asked).unwrap());
    let out = connect.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let answers = String::from_utf8_lossy(&out.stdout)
        .matches(r#""jsonrpc""#)
        .count();
    assert_eq!(answers, 24);
}
