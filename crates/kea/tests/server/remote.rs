//! Another machine, without a network. The far one is the home of the test. The near one is a folder in
//! it, with its own settings and state, and with a script named `ssh` that takes the place of the real
//! one: it runs what it is given with a short PATH and nothing else of the environment.

use std::cell::Cell;
use std::fs;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use kea_client::{Connection, Role};
use kea_protocol::client::{Ask, DropFile, PaneName};
use kea_protocol::rpc::Reason;
use kea_protocol::state::PaneId;
use kea_protocol::worker::ProgramId;
use serde_json::{Value, json};

use crate::client::{Client, Home, LIMIT, NO_AGENT, Server, Way, copy_program, eventually};
use crate::screens::{capture, home, shows, signal};
use crate::streams::{View, block_on, earlier, numbers, open, size};
use crate::workers::tab;

/// `$2` is the address and `$3` the command, after the options. A file with the name of the address says
/// what happens on the way there.
const SSH: &str = r#"#!/bin/sh
near=${0%/bin/ssh}
said="$*"
echo "$said" >> "$near/calls"
# No try: it ends a login that connections share.
case "$said" in *"-O stop"*) rm -f "$near/dead"; exit;; esac
while [ "$1" != -- ]; do shift; done
echo "$2" >> "$near/tried"
command=$3
# As one process, so that its end is the end of the connection.
echo $$ > "$near/ssh"
echo $$ >> "$near/pids"
far() { exec env -i HOME="$near/.." PATH=/usr/bin:/bin XDG_STATE_HOME="$near/../state" sh -c "$command"; }
if [ -e "$near/hosts/$2" ]; then . "$near/hosts/$2"; else far; fi
"#;

/// The same, and what this machine asks there is in a file.
const ASKED: &str = r#"
mkfifo "$near/in.$$"
exec 3<&0
tee "$near/asked" <&3 > "$near/in.$$" 2> /dev/null &
far < "$near/in.$$"
"#;

pub struct Near<'a> {
    far: &'a Home,
    pub path: PathBuf,
    /// So many bytes of the tries were looked at.
    seen: Cell<usize>,
}

impl Near<'_> {
    /// It has one machine, `pc`, with these addresses.
    pub fn new<'a>(far: &'a Home, addresses: &[&str]) -> Near<'a> {
        let near = Near {
            path: far.path.join("near"),
            seen: Cell::new(0),
            far,
        };
        for folder in ["bin", "hosts"] {
            fs::create_dir_all(near.path.join(folder)).unwrap();
        }
        // It has a home of its own.
        fs::write(near.path.join(NO_AGENT), "").unwrap();
        let ssh = near.path.join("bin/ssh");
        // By a process of its own. Another test can fork while this one has the file open to write, and then
        // nobody can run it for a moment: "Text file busy".
        let text = near.path.join("ssh.sh");
        fs::write(&text, SSH).unwrap();
        assert!(
            Command::new("cp")
                .args([&text, &ssh])
                .status()
                .unwrap()
                .success()
        );
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
        // One of the places where it is looked for.
        let places = far.path.join(".local/bin");
        fs::create_dir_all(&places).unwrap();
        symlink(env!("CARGO_BIN_EXE_kea"), places.join("kea")).unwrap();
        near.settings(&format!(
            // Its server would connect on its own, and these tests count what `ssh` is asked.
            "[machines.pc]\naddresses = {addresses:?}\nprofile = {:?}\nconnect = false\n",
            far.profile()
        ));
        near
    }

    /// The way from the far machine back to this one: an `ssh` for a pane there. Gives the folder of it.
    pub fn back(&self) -> PathBuf {
        let back = self.path.join("back");
        for folder in ["bin", "hosts"] {
            fs::create_dir_all(back.join(folder)).unwrap();
        }
        copy_program(self.path.join("bin/ssh"), &back.join("bin/ssh"));
        let places = self.path.join(".local/bin");
        fs::create_dir_all(&places).unwrap();
        symlink(env!("CARGO_BIN_EXE_kea"), places.join("kea")).unwrap();
        back.join("bin")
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

    /// `kea wait` for a pane of the far machine, which was asked there already. A connection that is lost before that is
    /// an error, and the command does not go on.
    fn wait(&self, args: &[&str]) -> Child {
        let asked = self.path.join("asked");
        let _ = fs::remove_file(&asked);
        self.host("pc", ASKED);
        let mut wait = self.command(env!("CARGO_BIN_EXE_kea"));
        let wait = wait.args(["--on", "pc", "wait"]).args(args).spawn();
        eventually("it is asked there", || {
            fs::read(&asked)
                .is_ok_and(|asked| String::from_utf8_lossy(&asked).contains("pane.wait"))
        });
        wait.unwrap()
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
        // The line of the first contact can be before it.
        let said = String::from_utf8(out.stderr).unwrap();
        let error = said.lines().last().expect("it says why");
        let error: Value = serde_json::from_str(error).expect("an error is JSON");
        let text = |name: &str| error["error"][name].as_str().unwrap().to_owned();
        (out.status.code().unwrap(), text("reason"), text("message"))
    }

    /// This address leads to another Kea, which has this home.
    pub fn leads_to(&self, address: &str, other: &Home) {
        let places = other.path.join(".local/bin");
        fs::create_dir_all(&places).unwrap();
        symlink(env!("CARGO_BIN_EXE_kea"), places.join("kea")).unwrap();
        let (home, theirs) = (other.path.display(), other.profile());
        let script = format!(
            r#"command=$(echo "$command" | sed 's/--profile [^ ]*/--profile {theirs}/')
            exec env -i HOME="{home}" PATH=/usr/bin:/bin XDG_STATE_HOME="{home}/state" sh -c "$command""#
        );
        self.host(address, &script);
    }

    /// The addresses since the last look. The file stays: a line that comes between a look and a removal would be lost.
    pub fn tried(&self) -> Vec<String> {
        let tried = fs::read_to_string(self.path.join("tried")).unwrap_or_default();
        let whole = tried.rfind('\n').map_or(0, |end| end + 1);
        let new = &tried[self.seen.replace(whole)..whole];
        new.lines().map(str::to_owned).collect()
    }

    fn known(&self) -> PathBuf {
        self.path.join("state/kea-near/machines/pc")
    }

    /// From now on, no new connection works, and the one of now ends.
    fn cut(&self) {
        self.host("pc", "exit 255");
        self.signal_ssh("-KILL");
    }

    pub fn signal_ssh(&self, name: &str) {
        let ssh = fs::read_to_string(self.path.join("ssh")).unwrap();
        signal(ssh.trim(), name);
    }

    /// Ends every `ssh` that was started and still runs.
    pub fn end_every_ssh(&self) {
        self.signal_every_ssh("-KILL");
    }

    pub fn signal_every_ssh(&self, name: &str) {
        let pids = fs::read_to_string(self.path.join("pids")).unwrap_or_default();
        for pid in pids.lines() {
            // Most of them ended long ago.
            let _ = Command::new("kill").args([name, pid]).output();
        }
    }

    /// A server here, whose panes are the terminals of a person at this machine.
    pub fn serve(&self) -> Server {
        let server = self.serve_again();
        let new = self.kea(&["project", "new", "--local", "here", "--folder", "/"]);
        assert!(new.status.success(), "{new:?}");
        server
    }

    /// With what it had before.
    pub fn serve_again(&self) -> Server {
        let mut kea = self.command(env!("CARGO_BIN_EXE_kea"));
        kea.arg("serve");
        Server::start(kea, self.path.join("state/kea-near/socket"))
    }

    /// A pane of this machine is no person for the far one. This gives it all there. After [`Near::serve`].
    fn trusted(&self) {
        let id = fs::read_to_string(self.path.join("state/kea-near/machine")).unwrap();
        let folder = self
            .far
            .path
            .join(format!(".config/kea-{}", self.far.profile()));
        fs::create_dir_all(&folder).unwrap();
        let settings = format!("[allow]\n\"{}\" = \"control\"\n", id.trim());
        fs::write(folder.join("settings.toml"), settings).unwrap();
    }

    /// `kea attach` for a far pane in a new terminal here, as the person sees it. It has a view of its own
    /// size, and `attach` in the folder has its process.
    async fn person(&self, server: &Server, pane: impl std::fmt::Display) -> View {
        self.trusted();
        let near = self.path.display();
        let script = format!(
            r#"export PATH="{near}/bin:$PATH" XDG_CONFIG_HOME="{near}/config"
            before=$(stty -g); sh -c 'echo $$ > "{near}/attach"; exec "$0" attach {pane} --on pc' "{}"
            code=$?; [ "$before" = "$(stty -g)" ] || echo changed; echo "code $code"; exec sleep 1000"#,
            env!("CARGO_BIN_EXE_kea")
        );
        let mark = format!("{near}/");
        let tab = [
            "--json", "tab", "new", "here", "--", "sh", "-c", &script, &mark,
        ];
        let out = self.kea(&tab);
        assert!(out.status.success(), "{out:?}");
        let tab: Value = serde_json::from_slice(&out.stdout).unwrap();
        let connection = Connection::open(&server.socket, Role::App).await.unwrap();
        View::attach(&connection, tab["pane"].as_u64().unwrap(), None).await
    }

    fn remembered(&self) -> Option<String> {
        fs::read_to_string(self.known()).ok()
    }
}

/// A piece of shell that prints the hello of a server that speaks the versions from `oldest` on.
fn says_hello(machine: &str, version: u32, oldest: u32) -> String {
    let hello = format!(
        r#"{{"versions":{{"version":{version},"oldest":{oldest}}},"role":"server","machine":"{}","build":"7.7.7"}}"#,
        machine.trim()
    );
    let length = hello.len() + 1;
    format!("printf '\\000\\000\\000\\{length:03o}\\001%s' '{hello}'")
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
    // One that starts none, because the guard would not find it.
    assert_eq!(near.kea(&["server", "show"]).status.code(), Some(3));
    assert!(near.kea(&["--on", "pc", "--help"]).status.success());
    assert_eq!(near.fails(&["pane", "end", "99"]).1, "no_such_pane");
}

/// What another machine means by a pane or a path is not what it means here.
#[test]
fn a_pane_and_a_path_belong_to_the_other_machine() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    // It has `KEA_PANE`, so the server here is asked which pane that is.
    let _here = near.serve();
    near.trusted();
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
        let (code, why) = run(&["project", "new", "--local", "x", "--folder", path]);
        assert!(code == 2 && why.contains("whole path"), "{why}");
    }
    let new = [
        "project",
        "new",
        "--local",
        "x",
        "--goal",
        "Far away.",
        "--folder",
        "/usr",
    ];
    assert_eq!(run(&new).0, 0);
    // The other machine has its small folder, and reads its goal from there.
    let readme = far.path.join("kea/x/README.md");
    assert!(fs::read_to_string(readme).unwrap().contains("Far away."));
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
    near.run(&["project", "new", "--local", "shop"]);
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
    // A name that is not in the settings goes to `ssh` as it is.
    near.host("other", "echo 'no way to other' >&2; exit 255");
    let out = near.kea(&["--on", "other", "project", "list"]);
    let why = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.code() == Some(3)
            && why.contains("no way to other")
            && why.contains("'other' is in no settings file"),
        "{why}"
    );
    let out = near.kea(&["--on", "-oProxyCommand=x", "project", "list"]);
    let why = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.code() == Some(2) && why.contains("no name that ssh takes"),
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

/// Two addresses are normal, and an update of one side is a normal day.
#[test]
fn a_version_that_does_not_fit_is_the_answer_also_with_two_addresses() {
    let (far, _server) = home();
    let near = Near::new(&far, &["home", "pc"]);
    let real = fs::read_to_string(far.folder().join("machine")).unwrap();
    let is_named = |why: &str| {
        for part in ["too old", "7.7.7", "8 to 9", "1 to 1"] {
            assert!(why.contains(part), "{why}");
        }
    };
    near.host("home", "echo closed >&2; exit 255");
    near.host("pc", &says_hello(&real, 9, 8));
    // First when nobody knows yet which one is right.
    let (code, reason, why) = near.fails(&["project", "list"]);
    assert_eq!((code, &*reason), (1, "failed"));
    is_named(&why);
    near.host("pc", "far");
    let mut follow = near.command(env!("CARGO_BIN_EXE_kea"));
    follow.args(["events", "--on", "pc"]);
    follow.stdout(fs::File::create(near.path.join("events")).unwrap());
    let mut follow = follow.stderr(Stdio::piped()).spawn().unwrap();
    eventually("it follows", || {
        !fs::read(near.path.join("events")).unwrap().is_empty()
    });
    near.host("pc", &says_hello(&real, 9, 8));
    near.signal_ssh("-KILL");
    eventually("it ends by itself", || follow.try_wait().unwrap().is_some());
    let out = follow.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    is_named(&String::from_utf8(out.stderr).unwrap());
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
    fs::write(near.known(), &wrong).unwrap();
    near.tried();
    let (code, reason, why) = near.fails(&["project", "new", "--local", "secret"]);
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

/// As the window has it: a stream over `ssh`, and the rows of before in parts.
#[test]
fn the_rows_from_before_a_picture_come_from_another_machine() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let pane = tab(&far, "seq 3000; exec sleep 1000");
    shows(&far, pane, "3000");
    let path = far.path.join("bridge");
    let listener = UnixListener::bind(&path).unwrap();
    let mut ssh = near.command("ssh");
    let connect = format!(
        "exec ~/.local/bin/kea connect --profile {} --no-start",
        far.profile()
    );
    ssh.args(["--", "pc", &connect]);
    let bridge = std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        ssh.stdin(OwnedFd::from(socket.try_clone().unwrap()));
        ssh.stdout(OwnedFd::from(socket));
        ssh.spawn().unwrap().wait().unwrap()
    });
    block_on(async {
        let connection = Connection::open(&path, Role::App).await.unwrap();
        let mut view = View::attach(&connection, pane, None).await;
        view.shows("3000").await;
        assert!(earlier(&view).await == numbers(1..=2977));
    });
    bridge.join().unwrap();
}

// ---- A connection that is lost ----

/// A far program that writes down each byte that it gets.
const TYPED: &str = r#"stty raw -echo; echo ready; exec cat > "$0typed""#;

const AWAY: &str = "Not connected to pc. The program goes on there.";

/// It lets the client work meanwhile.
async fn typed(far: &Home, is: &str) {
    let path = far.path.join("typed");
    let until = Instant::now() + LIMIT;
    loop {
        let typed = fs::read_to_string(&path).unwrap_or_default();
        if typed == is {
            return;
        }
        assert!(Instant::now() < until, "{typed:?} and not {is:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The ways to lose it: `ssh` ends, everything hangs, and the far server ends.
#[test]
fn an_attached_pane_comes_back_and_gets_no_key_from_between() {
    let (far, server) = home();
    let near = Near::new(&far, &["pc"]);
    let here = near.serve();
    let pane = tab(&far, TYPED);
    block_on(async {
        let mut person = near.person(&here, pane).await;
        person.shows("ready").await;
        person.input.send(b"a").await;
        typed(&far, "a").await;

        near.cut();
        person.shows(AWAY).await;
        person.input.send(b"lost").await;
        // The keys are read before the way is free again.
        tokio::time::sleep(Duration::from_millis(100)).await;
        near.host("pc", "far");
        person.until(|rows| rows == ["ready"]).await;
        person.input.send(b"b").await;
        typed(&far, "ab").await;

        // No byte and no end, as when the network is gone.
        near.host("pc", "exit 255");
        near.signal_ssh("-STOP");
        let begin = Instant::now();
        person.shows(AWAY).await;
        assert!(
            begin.elapsed() < Duration::from_secs(15),
            "{:?}",
            begin.elapsed()
        );
        near.host("pc", "far");
        person.until(|rows| rows == ["ready"]).await;
        person.input.send(b"c").await;
        typed(&far, "abc").await;

        server.kill();
        person.shows(AWAY).await;
        // A try finds none, and starts none.
        let says = |rows: &[String]| rows.iter().any(|row| row.contains("no Kea server runs"));
        person.until(says).await;
        assert!(!far.folder().join("server.log").exists());
        let server = far.serve();
        person.until(|rows| rows == ["ready"]).await;
        person.input.send(b"d").await;
        typed(&far, "abcd").await;

        // Also when it is stopped in good order. Then the person has enough.
        far.run(&["server", "stop"]);
        person.shows(AWAY).await;
        person.input.send(b"\x11\x11").await;
        person.shows("code 0").await;
        assert!(!person.rows().contains(&"changed".to_owned()));
        drop(server);
    });
}

/// Also when somebody forgets the machine in the middle: then any Kea is right for a new connection.
#[test]
fn a_pane_comes_back_only_from_the_same_kea() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let here = near.serve();
    let pane = tab(&far, TYPED);
    let (other, _other_server) = home();
    assert_eq!(tab(&other, TYPED), pane);
    eventually("it is ready", || other.path.join("typed").exists());
    block_on(async {
        let mut person = near.person(&here, pane).await;
        person.shows("ready").await;
        near.cut();
        person.shows(AWAY).await;
        let forgot = near.kea(&["machine", "forget", "pc"]);
        assert!(forgot.status.success());
        near.leads_to("pc", &other);
        let ended = |rows: &[String]| rows.contains(&"code 125".to_owned());
        person.until(|rows| ended(rows) || rows == ["ready"]).await;
        person.input.send(b"secret").await;
        person.until(ended).await;
        let rows = person.rows().join("");
        assert!(rows.contains("another Kea answered"), "{rows}");
    });
    assert_eq!(fs::read_to_string(other.path.join("typed")).unwrap(), "");
    assert_eq!(near.remembered(), None, "it is not learned by itself");
}

/// `ssh` works each time, so nothing but the short life of its connection says that something is wrong.
#[test]
fn a_far_side_that_ends_after_its_hello_is_asked_with_growing_pauses() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.run(&["project", "list"]);
    near.tried();
    let real = near.remembered().unwrap();
    near.host("pc", &format!("{}; exit 255", says_hello(&real, 1, 1)));
    let mut follow = near.command(env!("CARGO_BIN_EXE_kea"));
    follow.args(["events", "--on", "pc"]);
    let follow = follow.stdout(Stdio::null()).stderr(Stdio::null());
    let mut follow = follow.spawn().unwrap();
    std::thread::sleep(Duration::from_secs(6));
    follow.kill().unwrap();
    follow.wait().unwrap();
    // At 0, 0, 0.5, 1.5, and 3.5 seconds.
    let tried = near.tried().len();
    assert!((3..=5).contains(&tried), "{tried}");
}

/// The near machine sleeps, so nothing tells the far server that its client is gone.
#[test]
fn a_client_that_sleeps_gives_the_pane_back() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let here = near.serve();
    let pane = tab(&far, "echo ready; exec sleep 1000");
    block_on(async {
        let connection = open(&far).await;
        let _other = View::attach(&connection, pane, Some(size(120, 40))).await;
        let mut person = near.person(&here, pane).await;
        person.shows("ready").await;
        assert_eq!(capture(&far, pane, &[])["cols"], 80);
        let attach = fs::read_to_string(near.path.join("attach")).unwrap();
        // Longer than it takes to be found dead, when nothing is wrong.
        tokio::time::sleep(Duration::from_secs(7)).await;
        assert_eq!(capture(&far, pane, &[])["cols"], 80);
        signal(attach.trim(), "-STOP");
        eventually("the other client has it", || {
            capture(&far, pane, &[])["cols"] == 120
        });
        signal(attach.trim(), "-CONT");
        person.shows("ready").await;
        eventually("it is back", || capture(&far, pane, &[])["cols"] == 80);
    });
}

#[test]
fn events_go_on_without_a_hole() {
    let (far, server) = home();
    let near = Near::new(&far, &["pc"]);
    let output = near.path.join("events");
    let errors = near.path.join("errors");
    let mut follow = near.command(env!("CARGO_BIN_EXE_kea"));
    follow.args(["events", "--on", "pc"]);
    follow.stdout(fs::File::create(&output).unwrap());
    let mut follow = follow
        .stderr(fs::File::create(&errors).unwrap())
        .spawn()
        .unwrap();
    let has = |path: &PathBuf, text: &str| {
        eventually(text, || fs::read_to_string(path).unwrap().contains(text));
    };
    has(&output, "projects now: 1");
    near.cut();
    has(&errors, "not connected to pc");
    far.run(&["project", "new", "--local", "between"]);
    near.host("pc", "far");
    has(&errors, "connected to pc again");
    has(&output, "between: new project");
    // A new server knows nothing of what this client saw.
    server.kill();
    let _server = far.serve();
    far.run(&["project", "new", "--local", "later"]);
    has(&output, "later: new project");
    let output = fs::read_to_string(&output).unwrap();
    assert_eq!(
        output.matches("between").count(),
        1,
        "nothing comes twice: {output}"
    );
    assert_eq!(output.matches("projects now").count(), 1);
    follow.kill().unwrap();
    follow.wait().unwrap();
}

#[test]
fn a_wait_goes_on_and_its_time_too() {
    let (far, server) = home();
    let near = Near::new(&far, &["pc"]);
    let pane = tab(&far, r#"until [ -e "$0go" ]; do sleep 0.02; done; exit 7"#).to_string();
    let mut limited = near.wait(&[&pane, "--timeout", "2s"]);
    near.cut();
    assert_eq!(limited.wait().unwrap().code(), Some(124));
    // The end comes while nobody is connected, and with another server.
    let mut wait = near.wait(&[&pane]);
    near.cut();
    server.kill();
    let _server = far.serve();
    fs::write(far.path.join("go"), "").unwrap();
    near.host("pc", "far");
    assert_eq!(wait.wait().unwrap().code(), Some(7));
}

/// The connection comes back to the pane that it had, also when its name went to another one meanwhile.
#[test]
fn a_name_that_moved_while_nobody_was_connected_leads_to_the_same_pane() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let here = near.serve();
    let first = tab(&far, TYPED).to_string();
    let second = tab(&far, "echo other; read -r line; exit 9").to_string();
    let moves = |from: &str, to: &str| {
        far.run(&["pane", "rename", from, ""]);
        far.run(&["pane", "rename", to, "server"]);
    };
    far.run(&["pane", "rename", &first, "server"]);
    block_on(async {
        let mut person = near.person(&here, "server").await;
        person.shows("ready").await;
        near.cut();
        person.shows(AWAY).await;
        moves(&first, &second);
        near.host("pc", "far");
        person.until(|rows| rows == ["ready"]).await;
        person.input.send(b"a").await;
        typed(&far, "a").await;
        person.input.send(b"\x11\x11").await;
        person.shows("code 0").await;
    });

    // The same for one that waits: it has the name of the second pane now.
    let mut wait = near.wait(&["server"]);
    near.cut();
    moves(&second, &first);
    near.host("pc", "far");
    far.run(&["pane", "send", &second, "", "--enter"]);
    eventually("it ends with the second pane", || {
        wait.try_wait().unwrap().is_some()
    });
    assert_eq!(wait.wait().unwrap().code(), Some(9));
}

/// On this machine, a socket that closed with the request unread says that nothing was done, and the
/// command asks again. `ssh` can have passed it on, so here that would type a text twice.
#[test]
fn a_command_that_was_lost_on_the_way_is_not_done_again() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let pane = tab(&far, TYPED).to_string();
    near.run(&["project", "list"]);
    near.tried();
    let mut send = near.command(env!("CARGO_BIN_EXE_kea"));
    let _ = fs::remove_file(near.path.join("ssh"));
    send.args(["--on", "pc", "pane", "send", &pane, "-"]);
    send.stdin(Stdio::piped()).stderr(Stdio::piped());
    let mut send = send.spawn().unwrap();
    // It is connected when it asks for the text.
    eventually("it is connected", || near.path.join("ssh").exists());
    std::thread::sleep(Duration::from_millis(500));
    near.signal_ssh("-STOP");
    let mut text = send.stdin.take().unwrap();
    text.write_all(b"once").unwrap();
    drop(text);
    std::thread::sleep(Duration::from_millis(500));
    near.signal_ssh("-KILL");
    let out = send.wait_with_output().unwrap();
    let why = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.code() == Some(1) && why.contains("lost"),
        "{why}"
    );
    assert_eq!(near.tried().len(), 1);
}

/// What is in `dropped` on the far machine, without the numbers.
fn dropped(far: &Home) -> Vec<PathBuf> {
    let around = far.folder().join("dropped");
    let all = fs::read_dir(around).into_iter().flatten();
    all.map(|one| one.unwrap().path()).collect()
}

#[test]
fn files_of_this_machine_come_to_a_pane_of_another_one_whole_or_not_at_all() {
    let (far, server) = home();
    let near = Near::new(&far, &["pc"]);
    let script = r#"stty raw -echo; echo ready; exec cat > "$0heard""#;
    let pane = tab(&far, script);
    shows(&far, pane, "ready");
    let to = pane.to_string();
    let file = |name: &str, bytes: &[u8]| {
        let path = near.path.join(name);
        fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    };
    // Of more than one piece, and one of none.
    let content: Vec<u8> = (0..200_000u32).map(|n| (n % 251) as u8).collect();
    let (image, empty) = (file("it's an image.png", &content), file("empty", b""));
    fn drops<'a>(to: &'a str, files: &[&'a str]) -> Vec<&'a str> {
        [&["pane", "drop", to, "--from-here"], files].concat()
    }
    let heard = || fs::read_to_string(far.path.join("heard")).unwrap_or_default();

    let large = file("large", b"");
    let whole = fs::File::options().write(true).open(&large).unwrap();
    whole.set_len((100 << 20) + 1).unwrap();
    let folder = near.path.to_str().unwrap();
    let gone = format!("{image}.gone");
    for (bad, says) in [
        (&large[..], "at most 100 MB"),
        (folder, "is no file"),
        (&gone, "cannot be read"),
    ] {
        let (_, _, why) = near.fails(&drops(&to, &[&image, bad]));
        assert!(why.contains(says), "{why}");
    }
    // Without `--from-here`, the path is one of the other machine.
    assert_eq!(near.fails(&["pane", "drop", &to, "image.png"]).1, "usage");

    // The server does not believe the names and sizes of a client.
    let mut client = server.connect().greeted(kea_protocol::client::VERSIONS);
    let begin = |client: &mut Client, program: Option<u64>, name: &str, size: u64| {
        client.ask(&Ask::BeginDrop {
            pane: PaneName::Id(PaneId(pane)),
            program: program.map(ProgramId),
            files: vec![DropFile {
                name: name.to_owned(),
                size,
            }],
        })
    };
    for name in ["..", "../a", "/etc/a", "", "a\nb"] {
        assert_eq!(
            begin(&mut client, None, name, 1),
            Err(Reason::InvalidParams),
            "{name:?}"
        );
    }
    assert_eq!(begin(&mut client, None, "a", u64::MAX), Err(Reason::NoRoom));
    assert_eq!(
        begin(&mut client, Some(1 << 40), "a", 1),
        Err(Reason::Ended)
    );
    assert_eq!(dropped(&far), [] as [PathBuf; 0]);
    // Nor does one whose program ends meanwhile.
    let ends = tab(&far, "echo ready; read line; exit 3");
    shows(&far, ends, "ready");
    let begun = client.ask(&Ask::BeginDrop {
        pane: PaneName::Id(PaneId(ends)),
        program: None,
        files: vec![DropFile {
            name: "a".to_owned(),
            size: 3,
        }],
    });
    let drop = begun.unwrap()["drop"].as_u64().unwrap();
    far.run(&["pane", "send", &ends.to_string(), "", "--enter"]);
    far.kea(&["wait", &ends.to_string()]);
    let bytes = "YWJj".to_owned();
    assert!(client.ask(&Ask::SendDrop { drop, bytes }).is_err());
    assert_eq!(dropped(&far), [] as [PathBuf; 0]);
    // One that breaks off leaves nothing.
    let drop = begin(&mut client, None, "a", 9).unwrap()["drop"]
        .as_u64()
        .unwrap();
    let bytes = "YWJj".to_owned();
    client.ask(&Ask::SendDrop { drop, bytes }).unwrap();
    let half = dropped(&far);
    assert!(half.len() == 1 && half[0].extension().is_some(), "{half:?}");
    std::mem::drop(client);
    eventually("the half file is gone", || dropped(&far).is_empty());
    assert_eq!(heard(), "");

    // The same names twice, and nothing is written over.
    for _ in 0..2 {
        near.run(&drops(&to, &[&image, &empty]));
    }
    let all = dropped(&far);
    assert_eq!(all.len(), 4, "{all:?}");
    for folder in &all {
        let image = folder.join("it's an image.png");
        match image.exists() {
            true => assert!(fs::read(image).unwrap() == content),
            false => assert_eq!(fs::read(folder.join("empty")).unwrap(), b""),
        }
    }
    eventually("the paths", || heard().matches("/empty").count() == 2);
    let heard = heard();
    let first = heard.split("/it\\'s\\ an\\ image.png ").next().unwrap();
    assert!(all.contains(&PathBuf::from(first)), "{heard}");
}
