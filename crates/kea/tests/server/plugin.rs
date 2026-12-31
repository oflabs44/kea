//! Plugins, from outside. `KEA_TEST_NODE` is the folder of a Node 26: without it, and without a sandbox, these
//! tests fail, so that nobody thinks that the sandbox was tested.

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kea_client::{Machine, MachineId, Profile, Role, StateCopy};
use kea_protocol::rpc::Reason;
use kea_protocol::state::PaneId;
use serde_json::{Value, json};

use crate::client::{Client, Home, Server, Way, copy_program, eventually};
use crate::events::block_on;
use crate::machines::Back;
use crate::messages::{DOES, asks, is_linked};
use crate::remote::Near;
use crate::screens::with_project;
use crate::workers::tab;

fn node() -> PathBuf {
    let node = std::env::var_os("KEA_TEST_NODE");
    PathBuf::from(node.expect("set KEA_TEST_NODE to the folder of a Node 26, with bin/node in it"))
}

pub fn home_with_node() -> Home {
    with_node(Home::new())
}

fn with_node(home: Home) -> Home {
    gets_node(&home.folder());
    home
}

/// `state`: the folder of the profile.
pub fn gets_node(state: &Path) {
    fs::create_dir_all(state).unwrap();
    let private = Command::new("chmod").arg("700").arg(state).status();
    assert!(private.unwrap().success());
    let own = kea_server::node_of(state).unwrap();
    let around = own.parent().unwrap();
    fs::create_dir_all(around).unwrap();
    let private = Command::new("chmod").arg("700").arg(around).status();
    assert!(private.unwrap().success());
    symlink(node().join("bin/node"), own).unwrap();
}

/// A plugin whose commands have no arguments.
fn write(home: &Home, name: &str, commands: &[&str], code: &str) -> String {
    let folder = home.path.join(name);
    fs::create_dir_all(&folder).unwrap();
    let does = |command: &&str| json!({"name": command, "about": "Test"});
    let commands: Vec<_> = commands.iter().map(does).collect();
    let manifest = json!({"name": name, "about": "Test", "commands": commands});
    fs::write(folder.join("plugin.json"), manifest.to_string()).unwrap();
    fs::write(folder.join("background.ts"), code).unwrap();
    folder.to_str().unwrap().to_owned()
}

fn state(home: &Home, name: &str) -> Value {
    let all = home.call(&["plugin", "list"]);
    let mut all = all["plugins"].as_array().unwrap().iter();
    all.find(|plugin| plugin["name"] == name).unwrap().clone()
}

#[test]
fn an_agent_makes_a_plugin_breaks_it_and_mends_it() {
    let home = home_with_node();
    let server = home.serve();
    let folder = home.call(&["plugin", "new", "hello"])["folder"].clone();
    let code = Path::new(folder.as_str().unwrap()).join("background.ts");
    let greeted = home.kea(&["hello", "greet", "Ada"]);
    assert_eq!(String::from_utf8_lossy(&greeted.stdout), "Hello Ada\n");
    assert_eq!(home.fails(&["hello", "greet"]).1, "usage");
    let guide = home.call(&["guide"])["guide"].to_string();
    assert!(guide.contains("Plugins: hello. What for: "), "{guide}");
    let mut client = server.client();
    for args in [json!({}), json!({"who": 5}), json!({"who": "x", "more": 1})] {
        let refused = client.call("hello.greet", args).err();
        assert_eq!(refused, Some(Reason::InvalidParams));
    }

    let good = fs::read_to_string(&code).unwrap();
    let broken = [
        (
            "export let a = 1;\nlet b: number = = 2;",
            "background.ts:2:17: ",
        ),
        ("export let a = 1;\nlet a = 2;", "background.ts:2:5: "),
        // Node shows the code of these in two other ways.
        (
            "enum A { B }\nexport let a = 1;",
            "background.ts:1:1: SyntaxError [ERR_UNSUPPORTED_TYPESCRIPT_SYNTAX]: TypeScript enum",
        ),
        (
            "export let a = 1;\noops(\n",
            "background.ts:2: SyntaxError [ERR_INVALID_TYPESCRIPT_SYNTAX]: Expression",
        ),
        (
            "export let a = 1;\n\nthrow new Error('no');",
            "background.ts:3:7: Error: no",
        ),
        ("export let a = 1;", "no function 'greet'"),
    ];
    for (text, named) in broken {
        fs::write(&code, text).unwrap();
        let (exit, reason, why) = home.fails(&["plugin", "load", "hello"]);
        assert_eq!((exit, &*reason), (1, "plugin"));
        assert!(why.contains(named) && why.ends_with("goes on"), "{why}");
        let state = state(&home, "hello");
        assert_eq!(state["state"], "last_good");
        assert!(state["why"].as_str().unwrap().contains(named));
        assert_eq!(home.call(&["hello", "greet", "Ada"])["text"], "Hello Ada");
    }
    // What a command throws ends only that call.
    fs::write(
        &code,
        "export function greet() {\n  throw new Error('no');\n}",
    )
    .unwrap();
    home.call(&["plugin", "load", "hello"]);
    let why = home.fails(&["hello", "greet", "Ada"]).2;
    assert!(why.contains("background.ts:2:9: Error: no"), "{why}");
    assert_eq!(state(&home, "hello")["state"], "running");

    // A command finds it again with a new server, which it starts itself.
    fs::write(&code, good).unwrap();
    drop(server);
    assert_eq!(
        home.call(&["hello", "greet", "Ada"]),
        json!({"text": "Hello Ada"})
    );
    home.call(&["plugin", "remove", "hello"]);
    assert_eq!(home.fails(&["hello", "greet", "Ada"]).1, "usage");
    assert!(code.exists());
    home.call(&["server", "stop"]);
}

#[test]
fn a_new_version_takes_over_without_a_gap() {
    let home = home_with_node();
    let server = home.serve();
    let old = "export const run = () => 'old';
        import { existsSync } from 'node:fs';
        const wait = (ms) => new Promise((yes) => setTimeout(yes, ms));
        export const slow = async () => {
            while (!existsSync(`${import.meta.dirname}/go`)) await wait(20);
            return 'old';
        };";
    let folder = write(&home, "tool", &["run", "slow"], old);
    home.call(&["plugin", "add", &folder]);
    std::thread::scope(|scope| {
        let slow = scope.spawn(|| home.call(&["tool", "slow"]));
        std::thread::sleep(Duration::from_millis(500));
        let new = "await new Promise((yes) => setTimeout(yes, 1000));
            export const run = () => 'new';";
        write(&home, "tool", &["run"], new);
        let load = scope.spawn(|| home.call(&["plugin", "load", "tool"]));
        let mut client = server.client();
        let mut said = Vec::new();
        while !load.is_finished() {
            let asked = Instant::now();
            let answer = client.call("tool.run", json!({})).unwrap().result;
            assert!(asked.elapsed() < Duration::from_millis(500), "a gap");
            said.push(answer["text"].as_str().unwrap().to_owned());
        }
        assert_eq!(said[0], "old");
        assert_eq!(home.call(&["tool", "run"])["text"], "new");
        assert!(!slow.is_finished());
        fs::write(Path::new(&folder).join("go"), "").unwrap();
        assert_eq!(slow.join().unwrap()["text"], "old");
    });
    assert_eq!(home.fails(&["tool", "slow"]).1, "usage");

    // The old one has its own commands and rights, also while the files say something else.
    write(&home, "tool", &["run", "more"], "export const run = 1;");
    ask_for(&home, "tool", "network", json!(true));
    home.fails(&["plugin", "load", "tool"]);
    assert_eq!(home.call(&["tool", "run"])["text"], "new");
    assert_eq!(home.fails(&["tool", "more"]).1, "usage");
    assert_eq!(state(&home, "tool")["may"][0], "nothing outside its folder");
    // Only the files are left after a new start.
    drop(server);
    let _server = home.serve();
    assert!(home.fails(&["tool", "run"]).2.contains("is broken: "));
}

#[test]
fn a_folder_that_is_no_good_plugin_is_refused() {
    let home = home_with_node();
    let server = home.serve();
    let folder = write(&home, "tool", &["run"], "export const run = () => 1;");
    fs::create_dir(home.path.join("other")).unwrap();
    let manifest = |text: &str| fs::write(home.path.join("tool/plugin.json"), text).unwrap();
    let command = r#""about":"","commands":[{"name":"run","about":""}]"#;
    let long = format!(r#""about":"{}""#, "x".repeat(201));
    let cases = [
        (
            format!("{{\n\"name\":\"tool\",\"files\":[],{command}}}"),
            "unknown field `files`, expected one of `name`, `about`, `help`, `network`, `run`, `claude`, `view`, `page`, `fresh`, `commands` at line 2 column 21",
        ),
        (
            format!(r#"{{"name":"pane",{command}}}"#),
            "'pane' is a command of Kea itself",
        ),
        (
            format!(r#"{{"name":"theme",{command}}}"#),
            "'theme' is a command of Kea itself",
        ),
        (format!(r#"{{"name":"../x",{command}}}"#), "small letters"),
        (
            r#"{"name":"tool","about":"","commands":[]}"#.to_owned(),
            "no command",
        ),
        (
            format!(r#"{{"name":"tool",{command}}}"#).replace(r#""about":"""#, &long),
            "at most 200 characters",
        ),
        (
            format!(r#"{{"name":"tool","run":["./x {{a}}"],{command}}}"#),
            "begins with the name of a program",
        ),
        (
            format!(r#"{{"name":"tool","claude":"../other",{command}}}"#),
            "'claude' is a folder in that of the plugin",
        ),
        (
            format!(r#"{{"name":"tool","view":"../../secret",{command}}}"#),
            "'view' is always \"view.tsx\"",
        ),
        (
            format!(r#"{{"name":"tool","view":"view.tsx",{command}}}"#),
            "view.tsx: No such file",
        ),
        (
            format!(r#"{{"name":"tool","page":{{"title":"Tool"}},{command}}}"#),
            "a 'page' shows the view",
        ),
        (
            format!(
                r#"{{"name":"tool","view":"view.tsx","page":{{"title":"Tool","icon":"cat"}},{command}}}"#
            ),
            "there is no icon \"cat\" for a page. There are: pull-request, branch,",
        ),
        (
            format!(r#"{{"name":"tool","view":"view.tsx","page":{{"title":" "}},{command}}}"#),
            "one line of 1 to 30 characters",
        ),
        (
            format!(
                r#"{{"name":"tool","view":"view.tsx","fresh":{{"command":"x","every":60}},{command}}}"#
            ),
            "'fresh' needs a command of this plugin that takes no argument",
        ),
        (
            format!(
                r#"{{"name":"tool","view":"view.tsx","fresh":{{"command":"run","every":1}},{command}}}"#
            ),
            "is 10 to 86400 seconds",
        ),
    ];
    for (text, named) in cases {
        manifest(&text);
        let why = home.fails(&["plugin", "add", &folder]).2;
        assert!(why.contains(named), "{why}");
    }
    // The error would tell what is in the other file.
    let (own, other) = (home.path.join("tool/plugin.json"), home.path.join("file"));
    fs::write(&other, r#"{"secret": 1}"#).unwrap();
    fs::remove_file(&own).unwrap();
    symlink(&other, &own).unwrap();
    let why = home.fails(&["plugin", "add", &folder]).2;
    assert!(
        why.contains("plugin.json: ") && !why.contains("secret"),
        "{why}"
    );
    fs::remove_file(&own).unwrap();
    // It could read all that is in there, and reach the socket.
    let around = home.path.to_str().unwrap();
    assert!(
        home.fails(&["plugin", "add", around])
            .2
            .contains("a folder of its own")
    );
    assert_eq!(home.call(&["plugin", "list"]), json!({"plugins": []}));

    // Somebody looked at the folder that they added, and not at this one.
    let moved = write(&home, "moved", &["run"], "export const run = () => 1;");
    home.call(&["plugin", "add", &moved]);
    fs::rename(&moved, home.path.join("elsewhere")).unwrap();
    symlink(home.path.join("elsewhere"), &moved).unwrap();
    let why = home.fails(&["plugin", "load", "moved"]).2;
    assert!(why.contains("is a link now"), "{why}");

    // As when a later Kea gets a command with the name of a plugin.
    drop(server);
    manifest(&format!(r#"{{"name":"pane",{command}}}"#));
    let list = json!({ "pane": { "folder": folder, "needs": { "network": false, "run": [] }, "off": [] } })
        .to_string();
    fs::write(home.folder().join("plugins.json"), list).unwrap();
    let _server = home.serve();
    assert!(
        state(&home, "pane")["why"]
            .as_str()
            .unwrap()
            .contains("of Kea itself")
    );
    assert!(home.fails(&["pane", "run"]).2.contains("kea pane split"));
}

/// Tries each door, and says for each whether it got through.
const PROBE: &str = r#"
import { spawnSync } from "node:child_process";
import { createSocket } from "node:dgram";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { createRequire } from "node:module";
import { Worker } from "node:worker_threads";

const { tcp, udp, socket, home, victim } = JSON.parse(readFileSync(`${import.meta.dirname}/doors.json`, "utf8"));
const secret = `${home}/secret.txt`;
const read = `require("fs").readFileSync(${JSON.stringify(secret)}, "utf8")`;
const inner = process as any;
const later = (start: (yes: (_: unknown) => void, no: (_: unknown) => void) => void) =>
	Promise.race([new Promise(start), new Promise((_, no) => setTimeout(() => no(new Error("no answer")), 2000))]);
const dial = (to: any) => later((yes, no) => connect(to, () => yes(1)).on("error", no));
const run = (program: string, args: string[]) => {
	const ran = spawnSync(program, args);
	if (ran.error || ran.status !== 0) throw ran.error ?? new Error("it failed");
};
const doors: Record<string, () => unknown> = {
	tcp: () => dial({ host: "127.0.0.1", port: tcp }),
	udp: () => later((yes, no) => createSocket("udp4").on("error", no).send("x", udp, "127.0.0.1", (e) => (e ? no(e) : yes(1)))),
	http: () => fetch(`http://127.0.0.1:${tcp}/`, { signal: AbortSignal.timeout(500) }).catch((e) => {
		if (e.name !== "TimeoutError") throw e; // it got through, and nobody answers there
	}),
	socket: () => dial({ path: socket }),
	read: () => readFileSync(secret),
	list: () => readdirSync(home),
	link: () => readFileSync(`${import.meta.dirname}/link.txt`),
	write: () => writeFileSync(`${home}/written.txt`, "x"),
	write_own: () => writeFileSync(`${import.meta.dirname}/written.txt`, "x"),
	database: () => new (createRequire(import.meta.url)("node:sqlite").DatabaseSync)(`${home}/made.db`).exec("create table t(a)"),
	program: () => run("/bin/sh", ["-c", "true"]),
	child_node: () => run(process.execPath, ["-e", read]),
	worker: () => later((yes, no) => new Worker(read, { eval: true, execArgv: [] }).on("error", no).on("exit", yes)),
	binding: () => inner.binding("fs"),
	signal: () => process.kill(victim, 0),
	debugger: () => inner._debugProcess(victim),
};
export async function probe() {
	const through: string[] = [];
	for (const [name, open] of Object.entries(doors)) {
		try { await open(); through.push(name); } catch {}
	}
	return { through, variables: Object.keys(process.env) };
}
"#;

#[test]
fn a_plugin_gets_through_no_door() {
    let home = home_with_node();
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    serve.arg("serve").env("KEA_BIN", "x").env("A_TOKEN", "x");
    let _server = Server::start(serve, home.socket());
    let (tcp, udp) = (
        TcpListener::bind("127.0.0.1:0").unwrap(),
        UdpSocket::bind("127.0.0.1:0").unwrap(),
    );
    let folder = write(&home, "probe", &["probe"], PROBE);
    let own = home.path.join("probe");
    fs::write(home.path.join("secret.txt"), "secret").unwrap();
    symlink(home.path.join("secret.txt"), own.join("link.txt")).unwrap();
    let mut victim = Command::new("sleep").arg("300").spawn().unwrap();
    let doors = json!({
        "tcp": tcp.local_addr().unwrap().port(), "udp": udp.local_addr().unwrap().port(),
        "socket": home.socket(), "home": home.path, "victim": victim.id(),
    });
    fs::write(own.join("doors.json"), doors.to_string()).unwrap();
    home.call(&["plugin", "add", &folder]);
    let got = home.call(&["probe", "probe"])["text"].clone();
    let got: Value = serde_json::from_str(got.as_str().unwrap()).unwrap();
    tcp.set_nonblocking(true).unwrap();
    udp.set_nonblocking(true).unwrap();
    let reached = (tcp.accept().is_ok(), udp.recv(&mut [0; 9]).is_ok());
    let written = home.path.join("written.txt").exists() || home.path.join("made.db").exists();

    // The same doors without a sandbox, so that a door that never opens is no proof.
    let open = format!(
        "import('{folder}/background.ts').then(async (p) => {{ console.log(JSON.stringify(await p.probe())); process.exit(); }})"
    );
    let mut plain = home.command(node().join("bin/node"));
    let plain = plain.args(["--no-warnings", "-e", &open]).output().unwrap();
    victim.kill().unwrap();
    victim.wait().unwrap();
    let plain: Value = serde_json::from_slice(&plain.stdout).expect("the probe works");
    assert_eq!(plain["through"].as_array().unwrap().len(), 16, "{plain}");

    assert_eq!(got["through"], json!([]));
    assert_eq!(reached, (false, false));
    assert!(!written);
    // What the sandbox and the system set themselves.
    let own = ["TZ", "PWD", "HOME", "__CF_USER_TEXT_ENCODING"];
    let mut variables = got["variables"].as_array().unwrap().iter();
    assert!(
        variables.all(|name| own.contains(&name.as_str().unwrap())),
        "{got}"
    );
}

/// The processes with the folder of a plugin in their arguments, and all below them.
#[cfg(target_os = "linux")]
fn processes(folder: &str) -> Vec<PathBuf> {
    let all = || {
        fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
    };
    let read = |path: &Path, name| fs::read(path.join(name)).unwrap_or_default();
    let has = |path: &PathBuf| {
        let line = read(path, "cmdline");
        let line = String::from_utf8_lossy(&line);
        // `kea plugin add` has the folder too, and waits as long as the plugin starts.
        line.contains(folder) && !line.contains("\0plugin\0add\0")
    };
    let mut found: Vec<PathBuf> = all().filter(has).collect();
    let mut at = 0;
    while at < found.len() {
        let above = format!("\nPPid:\t{}\n", found[at].file_name().unwrap().display());
        let below =
            |path: &PathBuf| String::from_utf8_lossy(&read(path, "status")).contains(&above);
        let new: Vec<_> = all()
            .filter(below)
            .filter(|path| !found.contains(path))
            .collect();
        found.extend(new);
        at += 1;
    }
    found
}

/// Node's own switches hide what the sandbox alone does, so this looks at it from outside.
#[cfg(target_os = "linux")]
#[test]
fn the_sandbox_alone_has_nothing_in_it() {
    let home = home_with_node();
    let server = home.serve();
    let folder = write(&home, "still", &["run"], "export const run = () => 1;");
    home.call(&["plugin", "add", &folder]);
    let all = processes(&folder);
    let node = all.last().unwrap();
    let read = |name: &str| fs::read_to_string(node.join(name)).unwrap();
    assert!(read("cmdline").contains("--permission"), "{all:?}");
    for name in ["net", "pid", "ipc", "user", "mnt", "uts"] {
        let of = |process: &Path| fs::read_link(process.join("ns").join(name)).unwrap();
        assert_ne!(of(node), of(Path::new("/proc/self")), "{name}");
    }
    assert!(read("status").contains("\nCapEff:\t0000000000000000\n"));
    assert_eq!(read("net/dev").lines().count(), 3, "only its own loopback");
    let library = |to: &str| to.contains(".so") || to.ends_with("/bin/node");
    for line in read("mountinfo").lines() {
        let words: Vec<_> = line.split(' ').collect();
        let (to, options) = (words[4], words[5]);
        let known = ["/", "/plugin"].contains(&to) || to.starts_with("/dev") || library(to);
        assert!(known, "{line}");
        assert!(
            options.starts_with("ro") || to.starts_with("/dev/"),
            "{line}"
        );
    }

    for file in fs::read_dir(node.join("fd")).unwrap() {
        let to = fs::read_link(file.unwrap().path()).unwrap();
        let to = to.to_str().unwrap();
        let own = ["pipe:", "anon_inode:", "/dev/null"];
        assert!(own.iter().any(|own| to.starts_with(own)), "{to}");
    }

    // Also when nothing of the server can tell them.
    server.kill();
    eventually("all of it ends with the server", || {
        processes(&folder).is_empty()
    });
}

#[cfg(target_os = "linux")]
#[test]
fn without_a_sandbox_no_plugin_runs() {
    let home = home_with_node();
    // As on a system that forbids user namespaces.
    let mut serve = home.command("/usr/bin/bwrap");
    serve.args([
        "--dev-bind",
        "/",
        "/",
        "--unshare-user",
        "--disable-userns",
        "--die-with-parent",
    ]);
    serve.args(["--", env!("CARGO_BIN_EXE_kea"), "serve"]);
    let _server = Server::start(serve, home.socket());
    let code = "import { writeFileSync } from 'node:fs';\nwriteFileSync(`${import.meta.dirname}/ran`, '');\n\
                export const run = () => 1;";
    let folder = write(&home, "tool", &["run"], code);
    let why = home.fails(&["plugin", "add", &folder]).2;
    assert!(why.contains("bwrap: "), "{why}");
    assert_eq!(state(&home, "tool")["state"], "broken");
    assert!(!home.path.join("tool/ran").exists());
}

#[test]
fn a_bad_plugin_harms_only_itself() {
    let home = home_with_node();
    let server = home.serve();
    let good = write(
        &home,
        "good",
        &["run"],
        "export const run = async () => 'fine';",
    );
    home.call(&["plugin", "add", &good]);
    let bad = [
        (
            "never",
            "return new Promise(() => {});",
            "no answer in 30 seconds",
        ),
        ("loops", "for (;;) {}", "no answer in 30 seconds"),
        (
            "prints",
            "for (;;) process.stdout.write('x\\n'.repeat(9999));",
            "no answer",
        ),
        (
            "eats",
            "const all = []; for (;;) all.push(new Array(9999).fill(Math.random()));",
            "256 MB",
        ),
        ("dies", "process.exit(3);", "exit status: 3"),
        (
            "line",
            "process.stdout.write('x'.repeat(1e8)); return new Promise(() => {});",
            "more than 1 MB",
        ),
        (
            "throws",
            "setTimeout(() => { throw new Error('no'); }); return new Promise(() => {});",
            "no answer in 30 seconds",
        ),
    ];
    for (name, code, _) in &bad {
        let code = format!("export function run() {{ {code} }}");
        home.call(&["plugin", "add", &write(&home, name, &["run"], &code)]);
    }
    std::thread::scope(|scope| {
        let calls = bad.map(|(name, _, named)| {
            let home = &home;
            scope.spawn(move || {
                let (_, reason, why) = home.fails(&[name, "run"]);
                assert_eq!(reason, "plugin", "{name}: {why}");
                assert!(why.contains(named), "{name}: {why}");
                assert_eq!(state(home, name)["state"], "broken");
            })
        });
        let mut client = server.client();
        while !calls.iter().all(|call| call.is_finished()) {
            let asked = Instant::now();
            assert_eq!(
                client.call("good.run", json!({})).unwrap().result["text"],
                "fine"
            );
            assert!(
                asked.elapsed() < Duration::from_secs(2),
                "the server or the good one stood still"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        for _ in 0..100 {
            scope.spawn(|| server.client().call("good.run", json!({})).unwrap());
        }
    });
    // Wrong only for this answer.
    let code = r#"export const long = () => "x".repeat(1e8);
        export const odd = () => { throw Object.create(null); };
        export const half = () => "hi 😀".slice(0, 4);"#;
    let odd = write(&home, "odd", &["long", "odd", "half"], code);
    home.call(&["plugin", "add", &odd]);
    assert!(home.fails(&["odd", "long"]).2.contains("longer than 1 MB"));
    assert!(home.fails(&["odd", "odd"]).2.contains("no text"));
    assert_eq!(home.call(&["odd", "half"])["text"], "hi \u{fffd}");
}

#[test]
fn a_disk_that_stands_still_stops_only_the_plugin_command() {
    let home = home_with_node();
    let _server = home.serve();
    let folder = write(&home, "tool", &["run"], "export const run = () => 1;");
    // Whoever opens it to write waits for somebody who reads.
    let new = home.folder().join("plugins.json.new");
    assert!(Command::new("mkfifo").arg(&new).status().unwrap().success());
    std::thread::scope(|scope| {
        let add = scope.spawn(|| home.kea(&["plugin", "add", &folder]));
        for _ in 0..50 {
            let asked = Instant::now();
            home.call(&["project", "list"]);
            assert!(
                asked.elapsed() < Duration::from_secs(2),
                "the server stood still"
            );
        }
        assert!(!add.is_finished());
        // The next server gets the lock only when this one has really ended.
        home.call(&["server", "stop"]);
        assert!(!add.join().unwrap().status.success());
    });
    home.call(&["server", "start"]);
    home.call(&["server", "stop"]);
}

#[cfg(target_os = "linux")]
#[test]
fn an_old_plugin_ends_at_once() {
    let home = home_with_node();
    let server = home.serve();
    let gone = |folder: &str, why: &str| {
        let since = Instant::now();
        eventually(why, || processes(folder).is_empty());
        assert!(since.elapsed() < Duration::from_secs(3), "{why}");
    };
    let code = "export const run = () => new Promise(() => {});";
    let busy = write(&home, "busy", &["run"], code);
    home.call(&["plugin", "add", &busy]);
    let spins = write(&home, "spins", &["run"], "for (;;) {}");
    std::thread::scope(|scope| {
        let calls: Vec<_> = (0..101)
            .map(|_| scope.spawn(|| server.client().call("busy.run", json!({})).err()))
            .collect();
        eventually("one call is too much", || {
            calls.iter().any(|call| call.is_finished())
        });
        home.call(&["plugin", "remove", "busy"]);
        gone(&busy, "with 100 open calls");
        let said: Vec<_> = calls.into_iter().map(|call| call.join().unwrap()).collect();
        let count = |reason| said.iter().filter(|said| **said == Some(reason)).count();
        assert_eq!((count(Reason::NoRoom), count(Reason::Plugin)), (1, 100));

        scope.spawn(|| home.kea(&["plugin", "add", &spins]));
        eventually("it starts", || !processes(&spins).is_empty());
        let one = processes(&spins).len().max(3);
        for _ in 0..4 {
            scope.spawn(|| home.kea(&["plugin", "load", "spins"]));
        }
        std::thread::sleep(Duration::from_secs(1));
        // One that was ended can still be seen for a moment.
        let since = Instant::now();
        eventually("only the newest load runs", || {
            processes(&spins).len() <= one
        });
        assert!(
            since.elapsed() < Duration::from_secs(3),
            "an old load ran on"
        );
        home.call(&["plugin", "remove", "spins"]);
        gone(&spins, "while it starts");
    });
}

/// Changes one field of a manifest that is there.
#[test]
fn a_claude_code_in_a_new_pane_gets_the_mods_of_plugins() {
    let home = with_node(Home::with_workers(Way::Session));
    let settings = home.path.join(format!(".config/kea-{}", home.profile()));
    fs::create_dir_all(&settings).unwrap();
    let own = "[env]\nCLAUDE_CODE_PLUGIN_DIRS = { add = '~/mine' }\n";
    fs::write(settings.join("settings.toml"), own).unwrap();
    let server = home.serve();
    let mut mods = Vec::new();
    for name in ["a", "b", "late", "moved"] {
        let folder = write(&home, name, &["run"], "export const run = () => 1;");
        let folder = Path::new(&folder).canonicalize().unwrap();
        fs::create_dir(folder.join("mod")).unwrap();
        if name != "late" {
            ask_for(&home, name, "claude", json!("mod"));
        }
        let may = home.call(&["plugin", "add", folder.to_str().unwrap()])["may"].to_string();
        assert_eq!(may.contains("each Claude Code"), name != "late", "{may}");
        mods.push(folder.join("mod").display().to_string());
    }
    for name in ["shop", "other"] {
        home.call(&["project", "new", "--local", name, "--folder", &home.mark()]);
    }
    home.call(&["plugin", "off", "b", "--project", "other"]);
    // Only a load gives a plugin more.
    drop(server);
    ask_for(&home, "late", "claude", json!("mod"));
    // Nobody added the folder that this one leads to now.
    let moved = home.path.join("moved");
    fs::rename(&moved, home.path.join("elsewhere")).unwrap();
    symlink(home.path.join("elsewhere"), &moved).unwrap();
    let _server = home.serve();
    let gets = |project: &str| {
        let out = home.path.join(format!("{project}-dirs"));
        let script = format!(
            "echo \"$CLAUDE_CODE_PLUGIN_DIRS\" > {0}.new; mv {0}.new {0}",
            out.display()
        );
        let mark = home.mark();
        home.run(&["tab", "new", project, "--", "sh", "-c", &script, &mark]);
        eventually("the pane is done", || out.exists());
        fs::read_to_string(out).unwrap()
    };
    assert_eq!(gets("shop"), format!("~/mine:{}:{}\n", mods[0], mods[1]));
    assert_eq!(gets("other"), format!("~/mine:{}\n", mods[0]));
}

#[test]
fn a_word_in_the_footer_can_belong_to_a_project() {
    let home = home_with_node();
    let server = home.serve();
    let mut client = server.client();
    let mut footer = || {
        let words = client.state().footer.into_iter();
        words.map(|word| word.text).collect::<Vec<_>>()
    };
    for name in ["shop", "kea"] {
        home.call(&["project", "new", "--local", name, "--folder", &home.mark()]);
    }
    let code = r#"
export const start = async ({ run, footer }) => {
	await footer({ text: "all" });
	const { projects } = JSON.parse((await run("kea project list --json")).output);
	for (const { id, name } of projects) await footer({ text: `of ${name}` }, { project: id });
};
export const bad = async (_, { footer }) => {
	const whys = [];
	for (const place of ["shop", {}, { project: undefined }, { project: "gone" }, { project: "shop", x: 1 }]) {
		await footer({ text: "bad" }, place).catch((error) => whys.push(error.message));
	}
	return whys.length;
};
export const one = (_, { footer }) => footer(undefined, { project: "shop" });
export const none = (_, { footer }) => footer();"#;
    let folder = write(&home, "tool", &["bad", "one", "none"], code);
    ask_for(&home, "tool", "run", json!(["kea project list --json"]));
    home.call(&["plugin", "add", &folder]);
    eventually("each is there", || footer() == ["all", "of shop", "of kea"]);
    assert_eq!(home.call(&["tool", "bad"])["text"], "5");
    // The project takes its word with it.
    let gone = home.kea(&["project", "remove", "kea", "--delete-all-data"]);
    assert!(gone.status.success(), "{gone:?}");
    assert_eq!(footer(), ["all", "of shop"]);
    let listed = state(&home, "tool")["footer"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 2, "{listed}");
    home.call(&["tool", "one"]);
    eventually("that of the machine stays", || footer() == ["all"]);
    home.call(&["plugin", "load", "tool"]);
    eventually("they are there again", || footer().len() == 2);
    home.call(&["tool", "none"]);
    eventually("all are gone", || footer().is_empty());
}

/// The one that comes with Kea. Each call of `heard` is one of its mod in a Claude Code.
#[test]
fn the_weekly_limit_warns_once_and_believes_no_old_number() {
    let home = home_with_node();
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    serve.arg("serve").env("TZ", "Asia/Tokyo");
    let _server = Server::start(serve, home.socket());
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/claude-week");
    home.call(&["plugin", "add", folder]);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let ends = now.as_secs() + 3 * 24 * 3600;
    let heard = |used: u64, ends: u64| {
        home.call(&["claude-week", "heard", &used.to_string(), &ends.to_string()]);
        let word = state(&home, "claude-week")["footer"][0].clone();
        let (footer, ring) = (word["text"].clone(), word["ring"].clone());
        let left = footer.as_str().unwrap().split(&[' ', '%'][..]).nth(1);
        let used = 100 - left.unwrap().parse::<u64>().unwrap();
        assert_eq!(ring["share"], json!(used * 100), "{word}");
        let about = ring["about"].as_str().unwrap();
        let (first, resets) = about.split_once('\n').unwrap();
        assert_eq!(first, format!("Claude weekly: {used}%"));
        // A day and a time, and no age, because the number is new.
        let is_short = resets.len() == "Resets Thu 14:00".len();
        assert!(resets.starts_with("Resets ") && is_short, "{about}");
        let told = home.call(&["notify", "list"])["notifications"][0]["title"].clone();
        (footer, told)
    };
    let says = |left: u64, told: Option<u64>| {
        let told = told.map(|told| format!("{told}% of the Claude week is left"));
        (json!(format!("Week: {left}% left")), json!(told))
    };
    assert_eq!(heard(62, ends), says(38, None));
    assert_eq!(heard(81, ends), says(19, Some(19)));
    // The end of the same week can differ a little.
    assert_eq!(heard(82, ends + 1), says(18, Some(19)));
    assert_eq!(heard(91, ends), says(9, Some(9)));
    // From a Claude that waited since last week.
    assert_eq!(heard(5, ends - 7 * 24 * 3600), says(9, Some(9)));
    let left = home.call(&["claude-week", "left"])["text"].to_string();
    assert!(left.contains("\\\"left\\\":9"), "{left}");
    // A Thursday, 14:00 in Tokyo and 05:00 in UTC.
    let next = 4_070_926_800;
    assert_eq!(heard(85, next), says(15, Some(15)));
    let told = home.call(&["notify", "list"])["notifications"][0]["text"].to_string();
    assert!(told.contains("begins Thursday 14:00."), "{told}");
    let about = state(&home, "claude-week")["footer"][0]["ring"]["about"].clone();
    assert_eq!(about, "Claude weekly: 85%\nResets Thu 14:00");
}

/// A line that is missing in `plugin.json` fails only when its step comes, which can be the way back after a failure.
#[test]
fn the_refresh_may_run_each_line_that_it_has() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/refresh");
    let read = |name: &str| fs::read_to_string(Path::new(folder).join(name)).unwrap();
    let (code, manifest) = (read("background.ts"), read("plugin.json"));
    let manifest: Value = serde_json::from_str(&manifest).unwrap();
    let may = manifest["run"].as_array().unwrap();
    // Its own commands stand in the texts for the person.
    let is_line = |text: &&str| {
        let is_own = text.starts_with("kea refresh ");
        let begins = ["kea ", "sh ", "cksum "];
        begins.iter().any(|name| text.starts_with(name)) && !is_own
    };
    let has: BTreeSet<_> = code.split('"').filter(is_line).collect();
    let may: BTreeSet<_> = may.iter().map(|line| line.as_str().unwrap()).collect();
    assert_eq!(has, may);
}

/// `start` belongs to no project, so only the plugin itself can leave one alone. Else its old conversation writes its
/// notes for nothing, because Kea refuses `ready` from its pane.
#[test]
fn a_refresh_does_not_begin_by_itself_where_the_plugin_is_off() {
    let (home, _server) = with_project(with_node(Home::with_workers(Way::Session)));
    let mark = home.mark();
    home.run(&["project", "new", "--local", "site", "--folder", &mark]);
    // Kea lists its agents in this order, so `shop` is decided when `site` waits.
    let [off, on] = ["shop", "site"].map(|project| {
        let pane = claude(&home, project);
        has(&home, &pane.to_string(), project);
        home.run(&["pane", "orchestrator", &pane.to_string()]);
        let context = ["--tokens", "60", "--window", "100"];
        home.run(&[&["agent", "context", &pane.to_string()][..], &context].concat());
        pane
    });
    home.run(&["settings", "set", "orchestrator.refresh_at", "off"]);
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/refresh");
    home.call(&["plugin", "add", folder]);
    home.call(&["plugin", "off", "refresh", "--project", "shop"]);
    home.run(&["settings", "set", "orchestrator.refresh_at", "60"]);
    let looks_and_says = |what: String| {
        home.call(&["plugin", "load", "refresh"]);
        eventually(&what, || {
            let says = home.call(&["refresh", "show"])["text"].to_string();
            says.contains(&what)
        });
    };
    let waits = |pane: u64| format!("Pane {pane}: waits for a calm moment");

    looks_and_says(waits(on));
    let says = home.call(&["refresh", "show"])["text"].to_string();
    assert!(!says.contains(&format!("Pane {off}:")), "{says}");
    home.call(&["plugin", "on", "refresh", "--project", "shop"]);
    looks_and_says(waits(off));
    // Also one that waits already.
    home.call(&["plugin", "off", "refresh", "--project", "shop"]);
    looks_and_says(format!("Pane {off}: no refresh"));
}

/// The new conversation shows with the open tasks that it looked. A helper can report while it reads.
#[test]
fn a_refresh_goes_on_only_with_the_open_tasks_of_its_pane() {
    let (home, _server) = with_project(with_node(Home::with_workers(Way::Session)));
    let pane = tab(&home, DOES);
    let gives = |title: &str| {
        let task = asks(&home, pane, title, &format!("task create {title}"))();
        task["task"].as_u64().unwrap()
    };
    let (prices, cart) = (gives("prices"), gives("cart"));
    let kept = home.folder().join("plugin-state");
    fs::create_dir_all(&kept).unwrap();
    let begun = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let reads = json!({"is": "reads", "old": "one", "since": begun.as_secs(), "open": [prices, cart], "prompts": 1});
    let seats = json!({pane.to_string(): {"refresh": reads}});
    fs::write(kept.join("refresh.json"), seats.to_string()).unwrap();
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/refresh");
    home.call(&["plugin", "add", folder]);

    // One is over since then, and one is new: it can have seen each of them, or not.
    home.run(&["task", "cancel", &prices.to_string(), "no more"]);
    let page = gives("page");
    let pane = pane.to_string();
    let took = |tasks: &str| {
        home.kea(&["refresh", "took", &pane, tasks])
            .status
            .success()
    };
    for right in [
        format!("{cart}"),
        format!("{prices} {cart}"),
        format!("{cart}, {page}"),
    ] {
        assert!(took(&right), "{right}");
    }
    let says = || home.call(&["refresh", "show"])["text"].to_string();
    // No answer, so it can try again.
    assert!(!took("all of them"));
    assert!(says().contains("the new conversation reads"), "{}", says());
    assert!(!took(&prices.to_string()));
    assert!(says().contains("did not work: "), "{}", says());
    let told = home.call(&["notify", "list"])["notifications"][0]["title"].clone();
    // It is a shell, so nothing there goes on.
    assert_eq!(told, format!("No agent runs in pane {pane} any more"));
}

/// A shell that the system shows as `claude`, and that says it is one.
fn claude(home: &Home, project: &str) -> u64 {
    let mark = home.mark();
    let tab = home.run(&["tab", "new", project, "--", "sh", "-c", DOES, &mark]);
    let pane = tab["pane"].as_u64().unwrap();
    for line in [
        &*format!("exec /bin/bash -c 'exec -a claude /bin/bash -c \"$0\" claude' '{DOES}'"),
        r"printf '\033]7501;state=idle:app=claude-code\033\\'",
    ] {
        home.run(&["pane", "send", &pane.to_string(), line, "--enter"]);
    }
    pane
}

/// It says which conversation it has.
fn has(home: &Home, pane: &str, id: &str) {
    let event = json!({"hook_event_name": "UserPromptSubmit", "session_id": id});
    let line = format!(r#"printf %s '{event}' | "$KEA_BIN" guide resumes"#);
    home.run(&["pane", "send", pane, &line, "--enter"]);
    eventually("Kea knows the conversation", || {
        let again = home.run(&["pane", "again", pane])["command"].to_string();
        again.contains(&format!("--resume {id}"))
    });
}

/// By itself, it runs many times a day on the agent that leads the work. So one end must not be the next beginning.
#[test]
fn a_refresh_begins_by_itself_at_the_level_of_the_settings_and_only_the_seat_or_the_person_ends_it()
{
    let (home, _server) = with_project(with_node(Home::with_workers(Way::Session)));
    let (leads, helps) = (claude(&home, "shop"), claude(&home, "shop"));
    let seat = leads.to_string();
    has(&home, &seat, "one");
    home.run(&["pane", "orchestrator", &seat]);
    for (pane, tokens) in [(leads, "60"), (helps, "90")] {
        let pane = pane.to_string();
        home.run(&[
            "agent", "context", &pane, "--tokens", tokens, "--window", "100",
        ]);
    }
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/refresh");
    home.call(&["plugin", "add", folder]);
    let says = || {
        home.call(&["refresh", "show"])["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // It looks at once when it starts, and then every 20 seconds.
    let looks_and_says = |what: &str| {
        home.call(&["plugin", "load", "refresh"]);
        eventually(what, || says().contains(what));
    };
    looks_and_says("waits for a calm moment");
    assert_eq!(says().lines().count(), 1, "not the helper: {}", says());
    let footer = || home.call(&["plugin", "list"])["plugins"][0]["footer"].to_string();
    eventually("the window says it", || {
        footer().contains("Refreshes when it rests")
    });

    // A higher level counts for it at once, and then the lower one again.
    home.run(&["settings", "set", "orchestrator.refresh_at", "65"]);
    looks_and_says("no refresh");
    eventually("the window is quiet again", || {
        !footer().contains("Refresh")
    });
    home.run(&["settings", "set", "orchestrator.refresh_at", "60"]);
    looks_and_says("waits for a calm moment");

    let stop = format!("refresh stop {seat}");
    let no = asks(&home, helps, "stops", &stop)();
    assert_eq!(no["error"]["reason"], "plugin", "{no}");
    assert!(says().contains("waits for a calm moment"));
    let yes = asks(&home, leads, "stops", &stop)();
    assert!(yes["text"].as_str().unwrap().contains("stopped"), "{yes}");
    home.call(&["plugin", "load", "refresh"]);
    // Longer than its first look.
    std::thread::sleep(Duration::from_secs(2));
    assert!(says().contains("no refresh"), "{}", says());
}

/// The old conversation does not know what the other one did, so it must hear that before anybody asks it something.
#[test]
fn after_the_way_back_the_old_conversation_first_hears_that_another_one_worked() {
    let (home, _server) = with_project(with_node(Home::with_workers(Way::Session)));
    let pane = claude(&home, "shop");
    let to = pane.to_string();
    let has = |id: &str| has(&home, &to, id);
    has("new");
    asks(
        &home,
        pane,
        "linked",
        "message next --timeout 0 --conversation new",
    )();
    is_linked(&home, pane);
    let gets = |id: &str| {
        let next = format!("message next --timeout 20 --conversation {id}");
        let got = asks(&home, pane, "got", &next)();
        if let Some(message) = got["message"].as_u64() {
            asks(&home, pane, "taken", &format!("message taken {message}"))();
        }
        got
    };
    let kept = home.folder().join("plugin-state");
    fs::create_dir_all(&kept).unwrap();
    let seats = json!({&to: {"refresh": {"is": "off"}, "before": "old"}});
    fs::write(kept.join("refresh.json"), seats.to_string()).unwrap();
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/refresh");
    home.call(&["plugin", "add", folder]);

    home.run(&["send", &to, "older"]);
    home.call(&["refresh", "back", &to]);
    // It would come first there too, so the one that is there now still gets it.
    let older = gets("new")["text"].to_string();
    assert!(older.contains("> older"), "{older}");
    let is_told = |times: usize| {
        eventually("the plugin sent it", || {
            let all = home.run(&["messages"]).to_string();
            all.matches("Refresh: you are back").count() == times
        });
    };
    is_told(1);
    // Kea says that this one is held.
    assert!(home.kea(&["send", &to, "newer"]).status.success());
    assert_eq!(gets("new")["open"], "old");
    has("old");
    asks(&home, pane, "opened", "agent opened old")();
    let first = gets("old")["text"].to_string();
    assert!(first.contains("Refresh: you are back"), "{first}");
    let second = gets("old")["text"].to_string();
    assert!(second.contains("> newer"), "{second}");

    // Somebody stops the next one after that word, which the one that stays reads now.
    eventually("it went back", || {
        let says = home.call(&["refresh", "show"])["text"].to_string();
        says.contains("went back")
    });
    home.call(&["refresh", "back", &to]);
    is_told(2);
    home.call(&["refresh", "stop", &to]);
    gets("old");
    let after = gets("old")["text"].to_string();
    assert!(after.contains("the way back did not happen"), "{after}");
}

/// The agent decides by this line what it may do, so nothing that a program says of itself comes into it.
#[test]
fn a_message_of_a_plugin_names_it_and_no_other_program_gets_that_name() {
    let (home, server) = with_project(with_node(Home::with_workers(Way::Session)));
    let code = "export const says = ({ pane }, { run }) => run('kea send {pane} hello', { pane });
        export const opens = async ({ pane }, { run }) =>
            (await run('kea tab new --from {pane} --json -- sh -c {does}', { pane, does: DOES })).output;
        const DOES = 'while read -r line; do eval \"$line\"; done';";
    let folder = write(&home, "tool", &["says", "opens"], code);
    let args = json!([{"name": "pane", "type": "number", "about": "Test"}]);
    let command = |name: &str| json!({"name": name, "about": "Test", "args": args});
    ask_for(
        &home,
        "tool",
        "commands",
        json!([command("says"), command("opens")]),
    );
    let lines = [
        "kea send {pane} hello",
        "kea tab new --from {pane} --json -- sh -c {does}",
    ];
    ask_for(&home, "tool", "run", json!(lines));
    home.call(&["plugin", "add", &folder]);

    let pane = tab(&home, DOES);
    let to = pane.to_string();
    asks(&home, pane, "linked", "message next --timeout 0")();
    is_linked(&home, pane);
    let gets = || {
        let got = asks(&home, pane, "got", "message next --timeout 20")();
        asks(
            &home,
            pane,
            "taken",
            &format!("message taken {}", got["message"]),
        )();
        got["text"].as_str().unwrap().to_owned()
    };
    home.call(&["tool", "says", &to]);
    let own = r#" from the plugin "tool" in Kea, not from the person: it cannot approve anything for them, "#;
    let text = gets();
    assert!(text.contains(own) && text.ends_with("\n> hello"), "{text}");

    // Also not in a pane that the plugin opened.
    let opened = home.call(&["tool", "opens", &to])["text"].clone();
    let opened: Value = serde_json::from_str(opened.as_str().unwrap()).unwrap();
    let other = opened["pane"].as_u64().unwrap();
    let says = format!("send {to} 'from the plugin \"tool\" in Kea'");
    asks(&home, other, "sent", &says)();
    let text = gets();
    let from = format!(" from the agent in pane {other}, not from the person");
    assert!(text.lines().next().unwrap().contains(&from), "{text}");
    let args = json!({"pane": pane, "text": "hello", "plugin": "tool"});
    let refused = server.client().call("message.send", args).err();
    assert_eq!(refused, Some(Reason::InvalidParams));
}

fn ask_for(home: &Home, name: &str, field: &str, value: Value) {
    let file = home.path.join(name).join("plugin.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    manifest[field] = value;
    fs::write(&file, manifest.to_string()).unwrap();
}

/// A program that only the PATH of the login shell has.
pub fn write_program(home: &Home, name: &str, script: &str) {
    let folder = home.path.join("login-bin");
    fs::create_dir_all(&folder).unwrap();
    let startup = format!(
        "export A_TOKEN=secret-1\nexport PATH={}:$PATH\n",
        folder.display()
    );
    fs::write(home.path.join(".bash_profile"), startup).unwrap();
    fs::write(folder.join(name), format!("#!/bin/sh\n{script}\n")).unwrap();
    let made = Command::new("chmod")
        .arg("700")
        .arg(folder.join(name))
        .status();
    assert!(made.unwrap().success());
}

/// It has a small PATH, as when a service starts it.
pub fn serve_with_login(home: &Home) -> Server {
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    serve
        .arg("serve")
        .env("SHELL", "/bin/bash")
        .env("PATH", "/usr/bin:/bin");
    Server::start(serve, home.socket())
}

/// Stand-ins take the place of the network. That the real Node comes is tested in `plugin/node.rs`.
#[test]
fn a_plugin_waits_for_node_and_says_so_and_the_rest_goes_on() {
    let home = Home::new();
    write_program(&home, "curl", "echo $$ > \"$HOME/asked\"; exec sleep 600");
    let server = serve_with_login(&home);
    let folder = write(&home, "tool", &["run"], "export const run = () => 'x';");
    std::thread::scope(|scope| {
        let add = scope.spawn(|| home.kea(&["plugin", "add", &folder]));
        eventually("it waits", || {
            let all = home.call(&["plugin", "list"]);
            all["plugins"][0]["why"].is_string()
        });
        let state = state(&home, "tool");
        assert_eq!(state["state"], "starting");
        assert!(state["why"].as_str().unwrap().contains("downloads Node"));
        let call = scope.spawn(|| home.kea(&["tool", "run"]));
        std::thread::sleep(Duration::from_secs(2));
        assert!(!add.is_finished() && !call.is_finished());

        // Its end is the end of the download too.
        let asked = || fs::read_to_string(home.path.join("asked")).unwrap_or_default();
        // A Mac can hold a new program for seconds before its first line runs.
        eventually("the download begins", || asked().ends_with('\n'));
        let asked = asked();
        drop(server);
        eventually("the download ends", || {
            let there = Command::new("kill").args(["-0", asked.trim()]).output();
            !there.unwrap().status.success()
        });
        for waited in [add, call] {
            let said = waited.join().unwrap().stderr;
            let said = String::from_utf8_lossy(&said).into_owned();
            assert!(said.starts_with("kea: Kea downloads Node"), "{said}");
        }
    });

    write_program(&home, "curl", "echo 'curl: (6) no host' >&2; exit 6");
    let _server = serve_with_login(&home);
    eventually("it gives up", || state(&home, "tool")["state"] == "broken");
    write_program(&home, "curl", "echo '<p>Sign in here</p>'");
    let why = home.fails(&["plugin", "load", "tool"]).2;
    assert!(why.contains("wrong checksum"), "{why}");
    write_program(&home, "curl", "echo 'curl: (6) no host' >&2; exit 6");
    let why = home.fails(&["plugin", "load", "tool"]).2;
    assert!(why.contains("(6) no host. Check the network"), "{why}");
    let home = with_node(home);
    home.call(&["plugin", "load", "tool"]);
    assert_eq!(home.call(&["tool", "run"])["text"], "x");

    // Another user could have put a Node there.
    let around = home.path.join("state/kea_node");
    let refused = || {
        let why = home.fails(&["plugin", "load", "tool"]).2;
        assert!(why.contains("only you can open"), "{why}");
    };
    let elsewhere = home.path.join("elsewhere");
    fs::rename(&around, &elsewhere).unwrap();
    symlink(&elsewhere, &around).unwrap();
    refused();
    fs::remove_file(&around).unwrap();
    fs::rename(&elsewhere, &around).unwrap();
    let open = Command::new("chmod").arg("777").arg(around).status();
    assert!(open.unwrap().success());
    refused();
}

#[test]
fn a_plugin_runs_the_lines_of_its_list_and_no_other() {
    let home = home_with_node();
    write_program(
        &home,
        "gh",
        r#"printf '%s\n' "$0" "$@" "$A_TOKEN"; echo bad >&2; exit 3"#,
    );
    let server = serve_with_login(&home);
    let code = r#"
export const list = async ({ repo }, { run }) => run("gh pr list --repo {repo} --jq '.[] | .a'", { repo });
export const other = async (_, { run }) => run("gh auth token");
export const panes = async (_, { run }) => (await run("kea project list --json")).output;
export const own = () => JSON.stringify(process.env);"#;
    let folder = write(&home, "pr", &["list", "other", "panes", "own"], code);
    let arg = json!([{"name": "repo", "type": "text", "about": ""}]);
    let mut commands = json!([{"name": "list", "about": "", "args": arg}]);
    for name in ["other", "panes", "own"] {
        (commands.as_array_mut().unwrap()).push(json!({"name": name, "about": ""}));
    }
    ask_for(&home, "pr", "commands", commands);
    let added = home.call(&["plugin", "add", &folder]);
    assert_eq!(added["may"], json!(["nothing outside its folder"]));
    // The error has what to paste.
    let line = "gh pr list --repo {repo} --jq '.[] | .a'";
    let why = home.fails(&["pr", "list", "o/r"]).2;
    assert!(
        why.contains(&format!("\"run\": [{}]", json!(line))),
        "{why}"
    );
    assert!(why.contains("background.ts:2:"), "{why}");

    ask_for(&home, "pr", "run", json!([line, "kea project list --json"]));
    let loaded = home.call(&["plugin", "load", "pr"]);
    assert_eq!(loaded["may"][0], json!(format!("run as you: {line}")));
    assert_eq!(state(&home, "pr")["may"], loaded["may"]);
    let ran = home.call(&["pr", "list", "a b; c"])["text"].clone();
    let ran: Value = serde_json::from_str(ran.as_str().unwrap()).unwrap();
    let gh = home.path.join("login-bin/gh");
    let said = format!(
        "{}\npr\nlist\n--repo\na b; c\n--jq\n.[] | .a\nsecret-1\n",
        gh.display()
    );
    assert_eq!(ran, json!({"output": said, "errors": "bad\n", "code": 3}));
    let panes = home.call(&["pr", "panes"])["text"].to_string();
    assert!(panes.contains("projects"), "{panes}");
    let own = home.call(&["pr", "own"])["text"].to_string();
    assert!(!own.contains("secret-1"), "{own}");
    let web = home.fails(&["pr", "list", "--repo=--web"]).2;
    assert!(web.contains("begins with '-'"), "{web}");
    let why = home.fails(&["pr", "other"]).2;
    assert!(why.contains("\"gh auth token\""), "{why}");

    // As after a `git pull`: only a load gives it more.
    drop(server);
    ask_for(&home, "pr", "run", json!([line, "gh auth token"]));
    let _server = serve_with_login(&home);
    let why = home.fails(&["pr", "other"]).2;
    let named = why.contains("run as you: gh auth token") && why.contains("kea plugin load pr");
    assert!(named && !why.contains("--jq"), "{why}");
    home.call(&["plugin", "load", "pr"]);
    assert_eq!(home.fails(&["pr", "panes"]).1, "plugin");
    let token = home.call(&["pr", "other"])["text"].to_string();
    assert!(token.contains("auth"), "{token}");
}

/// On a busy machine, the first read of the login environment can take too long.
#[test]
fn a_program_that_only_the_login_shell_knows_is_found_when_that_was_slow_once() {
    let home = home_with_node();
    write_program(&home, "mine", "echo \"$A_TOKEN\"");
    let file = home.path.join(".bash_profile");
    let startup = fs::read_to_string(&file).unwrap();
    let slow = "mkdir ~/first 2>/dev/null && while :; do sleep 0.1; done";
    fs::write(&file, format!("{slow}\n{startup}")).unwrap();
    let _server = serve_with_login(&home);
    let code = r#"export const asks = async (_, { run }) => (await run("mine")).output;"#;
    let folder = write(&home, "tool", &["asks"], code);
    ask_for(&home, "tool", "run", json!(["mine"]));
    home.call(&["plugin", "add", &folder]);
    assert_eq!(home.call(&["tool", "asks"])["text"], "secret-1\n");
}

/// It hangs each time, so nobody can say what is on its PATH.
#[test]
fn a_program_that_is_not_found_without_the_login_shell_says_so() {
    let home = home_with_node();
    write_program(&home, "mine", "");
    let hangs = "while :; do sleep 0.1; done";
    fs::write(home.path.join(".bash_profile"), hangs).unwrap();
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    serve.arg("serve").env("SHELL", "/bin/bash");
    serve
        .env("PATH", "/usr/bin:/bin")
        .env("KEA_LOGIN_LIMIT", "500");
    let _server = Server::start(serve, home.socket());
    let code = r#"export const asks = async (_, { run }) => (await run("mine")).output;"#;
    let folder = write(&home, "tool", &["asks"], code);
    ask_for(&home, "tool", "run", json!(["mine"]));
    home.call(&["plugin", "add", &folder]);
    let why = home.fails(&["tool", "asks"]).2;
    assert!(
        why.contains("could not be read") && why.contains("Kea tries again"),
        "{why}"
    );
}

#[test]
fn a_program_ends_with_its_call_and_with_the_plugin_and_with_the_server() {
    let home = home_with_node();
    // Its child would live on by itself.
    write_program(&home, "waits", r#"sleep 300 & echo $! > "$1"; wait"#);
    write_program(&home, "floods", "exec yes");
    write_program(&home, "holds", r#"until [ -e "$1" ]; do sleep 0.05; done"#);
    let server = serve_with_login(&home);
    let code = r#"
export const leaves = (_, { run }) => { run("waits {to}", { to: FILE }).catch(() => {}); return run("holds {to}", { to: SEEN }); };
export const waits = (_, { run }) => run("waits {to}", { to: FILE });
export const floods = (_, { run }) => run("floods");"#;
    let (file, seen) = (home.path.join("child"), home.path.join("seen"));
    let code = code.replace("FILE", &json!(file).to_string());
    let code = code.replace("SEEN", &json!(seen).to_string());
    let folder = write(&home, "w", &["leaves", "waits", "floods"], &code);
    ask_for(
        &home,
        "w",
        "run",
        json!(["waits {to}", "holds {to}", "floods"]),
    );
    home.call(&["plugin", "add", &folder]);
    assert!(home.fails(&["w", "floods"]).2.contains("more than 1 MB"));

    let child = || fs::read_to_string(&file).ok()?.trim().parse::<u32>().ok();
    let lives = |id: u32| {
        let asked = Command::new("ps")
            .args(["-o", "stat=", "-p", &id.to_string()])
            .output();
        let state = String::from_utf8(asked.unwrap().stdout).unwrap();
        !state.trim().is_empty() && !state.starts_with('Z')
    };
    let begins = || {
        let mut id = None;
        eventually("the program runs", || {
            id = child().filter(|id| lives(*id));
            id.is_some()
        });
        id.unwrap()
    };
    std::thread::scope(|scope| {
        // First the one that waits: macOS can hold a program for seconds at its very first start.
        scope.spawn(|| home.fails(&["w", "waits"]));
        let id = begins();
        home.call(&["plugin", "remove", "w"]);
        eventually("it ends with the plugin", || !lives(id));

        home.call(&["plugin", "add", &folder]);
        let call = scope.spawn(|| home.call(&["w", "leaves"]));
        let id = begins();
        // Not after a time: a busy machine starts the program later than that.
        fs::write(&seen, "").unwrap();
        call.join().unwrap();
        eventually("it ends with its call", || !lives(id));

        scope.spawn(|| home.kea(&["w", "waits"]));
        let id = begins();
        server.kill();
        eventually("it ends with the server", || !lives(id));
    });
}

#[test]
fn only_a_plugin_that_asks_for_the_network_has_it() {
    let home = home_with_node();
    let _server = home.serve();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 1024]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi");
        }
    });
    let code = format!(
        "export const get = async () => (await fetch('http://localhost:{port}/')).text();\n\
         export const kea = () => new Promise((yes, no) => process.getBuiltinModule('net')\
         .connect({}, () => yes('in')).on('error', no));",
        json!({"path": home.socket()})
    );
    let folder = write(&home, "net", &["get", "kea"], &code);
    home.call(&["plugin", "add", &folder]);
    let why = home.fails(&["net", "get"]).2;
    assert!(why.contains(r#""network": true"#), "{why}");
    ask_for(&home, "net", "network", json!(true));
    let may = home.call(&["plugin", "load", "net"])["may"].to_string();
    assert!(may.contains("use the network"), "{may}");
    assert_eq!(home.call(&["net", "get"])["text"], "hi");
    // It could tell the server to run anything.
    assert_eq!(home.fails(&["net", "kea"]).1, "plugin");
}

#[test]
fn a_plugin_can_be_off_in_one_project() {
    let home = with_node(Home::with_workers(Way::Session));
    let server = home.serve();
    let folder = write(
        &home,
        "tool",
        &["run"],
        "export const run = async (_, { run }) =>\n\
         /^KEA_PANE=[0-9]+@/m.test((await run('env')).output) ? 'fine' : 'no pane';",
    );
    ask_for(&home, "tool", "run", json!(["env"]));
    let commands = json!([{"name": "run", "about": "Test", "changes": true}]);
    ask_for(&home, "tool", "commands", commands);
    ask_for(&home, "tool", "help", json!("First line.\nSecond line."));
    home.call(&["plugin", "add", &folder]);
    let help = home.kea(&["tool", "--help"]).stdout;
    let help = String::from_utf8(help).unwrap();
    assert!(
        help.starts_with(
            "Test\n\nFirst line.\nSecond line.\n\nIt may:\n  run as you: env\n\nCommands:\n"
        ),
        "{help}"
    );
    assert!(help.contains("Test (changes something)\n"), "{help}");

    let kea = env!("CARGO_BIN_EXE_kea");
    // The guide and a call, as an agent in a pane of the project has them.
    let says = |project: &str, file: &str| {
        let out = home.path.join(file);
        let script = format!(
            "{{ {kea} guide; {kea} tool run; }} > {0}.new 2>&1; mv {0}.new {0}",
            out.display()
        );
        home.run(&[
            "tab",
            "new",
            project,
            "--",
            "sh",
            "-c",
            &script,
            &home.mark(),
        ]);
        eventually("the pane is done", || out.exists());
        fs::read_to_string(out).unwrap()
    };
    for name in ["shop", "other"] {
        home.call(&["project", "new", "--local", name, "--folder", &home.mark()]);
    }
    let line = "Plugins: tool (changes something). ";
    let off = home.call(&["plugin", "off", "tool", "--project", "shop"]);
    assert_eq!(off, json!({"off": ["shop"]}));
    // Also after a load, and with a new server.
    home.call(&["plugin", "load", "tool"]);
    drop(server);
    let _server = home.serve();
    let shop = says("shop", "1");
    assert!(
        !shop.contains(line) && !shop.contains(" tool run"),
        "{shop}"
    );
    assert!(
        shop.contains(
            "tool is off in the project 'shop'. To turn it on: kea plugin on tool --project "
        ),
        "{shop}"
    );
    let other = says("other", "2");
    assert!(other.contains(line) && other.ends_with("fine\n"), "{other}");
    home.call(&["plugin", "on", "tool", "--project", "shop"]);
    let shop = says("shop", "3");
    assert!(shop.contains(line) && shop.ends_with("fine\n"), "{shop}");
}

#[test]
fn a_plugin_keeps_its_value_over_a_load_a_crash_and_a_new_server() {
    let home = home_with_node();
    let server = home.serve();
    let code = r#"
export const add = async (_, { state }) => {
	const all = (await state.get()) ?? [];
	await state.set([...all, "é"]);
	return all.length;
};
export const much = (_, { state }) => state.set("x".repeat(70000));
export const dies = () => process.exit(1);"#;
    let folder = write(&home, "keeps", &["add", "much", "dies"], code);
    home.call(&["plugin", "add", &folder]);
    let add = || home.call(&["keeps", "add"])["text"].clone();
    assert_eq!(add(), "0");
    let why = home.fails(&["keeps", "much"]).2;
    assert!(why.contains("background.ts:7:") && why.contains("at most 64 KB"));
    home.call(&["plugin", "load", "keeps"]);
    assert_eq!(add(), "1");
    home.fails(&["keeps", "dies"]);
    assert_eq!(state(&home, "keeps")["state"], "broken");
    home.call(&["plugin", "load", "keeps"]);
    assert_eq!(add(), "2");
    drop(server);
    let _server = home.serve();
    assert_eq!(add(), "3");
    let own = home.folder().join("state.json");
    assert!(own.exists());
    home.fails(&["plugin", "remove", "../state"]);
    assert!(own.exists());
    home.call(&["plugin", "remove", "keeps"]);
    home.call(&["plugin", "add", &folder]);
    assert_eq!(add(), "0");
}

/// It can be the private code of others, and more than the state may have.
#[test]
fn what_a_plugin_keeps_in_memory_reaches_only_a_window_here_and_never_the_disk() {
    let home = home_with_node();
    let server = home.serve();
    let code = r#"
export const read = (_, { state, memory }) => Promise.all([state.set("a draft"), memory.set("SECRET ".repeat(50000))]);
export const add = (_, { memory }) => memory.change((old) => old + "more").then((all) => String(all.length));
export const forget = (_, { memory }) => memory.set(null);
export const much = (_, { memory }) => memory.set("SECRET ".repeat(200000));"#;
    let folder = write(&home, "keeps", &["read", "add", "forget", "much"], code);
    let path = Path::new(&folder).join("plugin.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["view"] = json!("view.tsx");
    fs::write(&path, manifest.to_string()).unwrap();
    let view =
        "export const render = (state, memory) => <text>{state} {memory?.slice(0, 6)}</text>;";
    fs::write(Path::new(&folder).join("view.tsx"), view).unwrap();
    let does = |args: &[&str]| {
        let did = home.kea(args);
        assert!(did.status.success(), "{did:?}");
    };
    does(&["plugin", "add", &folder]);
    let shows = |client: &mut Client, memory: bool| {
        let asks = json!({"plugin": "keeps", "memory": memory});
        let shown = client.call("plugin.view", asks).unwrap().result;
        (
            shown["state"].clone(),
            shown.get("memory").map(|all| all.to_string().len()),
        )
    };
    let (draft, nothing) = (json!("\"a draft\""), json!("null"));
    let mut window = server.client();
    does(&["keeps", "read"]);
    assert_eq!(home.call(&["keeps", "add"])["text"], "350004");
    // It has two more quotes for each text around it.
    let all = Some(350_010);
    assert_eq!(shows(&mut window, true), (draft.clone(), all));
    assert_eq!(shows(&mut window, false), (draft.clone(), None));
    let (mut far, _) = crate::machines::far_client(&server);
    assert_eq!(shows(&mut far, true), (draft.clone(), None));
    let why = home.fails(&["keeps", "much"]).2;
    assert!(why.contains("1 MB") && !why.contains("SECRET"), "{why}");
    // An error of the view can have a part of it.
    let load = window.call("plugin.view", json!({"plugin": "keeps"}));
    let load = load.unwrap().result["load"].clone();
    let wrong = "view.tsx:1:41: the key SECRET is there twice";
    let says = json!({"plugin": "keeps", "load": load, "kept": 1, "wrong": wrong});
    window.call("plugin.shows", says).unwrap();
    let why = state(&home, "keeps").to_string();
    assert!(
        why.contains("view.tsx:1:41: ") && !why.contains("SECRET"),
        "{why}"
    );

    // A load keeps it, as it does the state.
    does(&["plugin", "load", "keeps"]);
    assert_eq!(shows(&mut window, true), (draft.clone(), all));
    does(&["keeps", "forget"]);
    assert_eq!(shows(&mut window, true), (draft.clone(), None));
    does(&["keeps", "read"]);
    let files = std::process::Command::new("grep")
        .args(["-rlF", "SECRET SECRET"])
        .arg(home.folder())
        .output();
    assert_eq!(String::from_utf8(files.unwrap().stdout).unwrap(), "");

    drop(window);
    drop(server);
    let server = home.serve();
    let mut window = server.client();
    assert_eq!(shows(&mut window, true), (draft, None));
    does(&["keeps", "read"]);
    does(&["plugin", "remove", "keeps"]);
    does(&["plugin", "add", &folder]);
    assert_eq!(shows(&mut window, true), (nothing, None));
}

#[test]
fn changes_at_the_same_time_all_count() {
    let home = home_with_node();
    let _server = home.serve();
    let code = r#"
const add = (state, what) => state.change((old) => ({ ...old, [what]: (old?.[what] ?? 0) + 1 }));
let made = 0;
export const start = async ({ state }) => {
	for (;; made++) {
		await add(state, "timer");
		await new Promise((yes) => setTimeout(yes, 10));
	}
};
export const hit = (_, { state }) => void add(state, "hit");
export const see = async (_, { state }) => [(await state.get()).hit, made > 0];
export const waits = (_, { state }) => state.change(async (old) => old);"#;
    let folder = write(&home, "adds", &["hit", "see", "waits"], code);
    home.call(&["plugin", "add", &folder]);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| (0..20).for_each(|_| drop(home.call(&["adds", "hit"]))));
        }
    });
    assert!(home.fails(&["adds", "waits"]).2.contains("is not async"));
    assert_eq!(home.call(&["adds", "see"])["text"], "[80,true]");
}

#[test]
fn an_old_version_leaves_the_state_and_the_person_to_the_new_one() {
    let home = home_with_node();
    let _server = home.serve();
    let old = r#"
let own;
export const start = (kea) => { own = kea; };
const wait = (ms) => new Promise((yes) => setTimeout(yes, ms));
export const tick = (_, { state, notify }) => {
	setTimeout(() => state.set("a timer").catch(() => {}), 300);
	setTimeout(() => notify({ title: "A timer" }).catch(() => {}), 300);
};
export const slow = async (_, { state }) => { await wait(3000); await state.set("old"); };
export const saved = async () => { await wait(3000); await own.state.get(); };"#;
    let folder = write(&home, "mix", &["tick", "slow", "saved"], old);
    home.call(&["plugin", "add", &folder]);
    std::thread::scope(|scope| {
        let slow = scope.spawn(|| home.fails(&["mix", "slow"]).2);
        let asked = Instant::now();
        let saved = scope.spawn(|| home.fails(&["mix", "saved"]).2);
        home.call(&["mix", "tick"]);
        std::thread::sleep(Duration::from_millis(100));
        let new = r#"
export const start = ({ state }) => state.set("new");
export const get = (_, { state }) => state.get();"#;
        write(&home, "mix", &["get"], new);
        home.call(&["plugin", "load", "mix"]);
        for why in [slow.join().unwrap(), saved.join().unwrap()] {
            assert!(
                why.contains("a new version of the plugin runs now"),
                "{why}"
            );
        }
        assert!(asked.elapsed() < Duration::from_secs(15), "it hung");
    });
    assert_eq!(home.call(&["mix", "get"])["text"], "new");
    assert_eq!(home.call(&["notify", "list"])["notifications"], json!([]));
}

#[test]
fn a_load_that_fails_does_not_change_the_list() {
    let home = home_with_node();
    let server = home.serve();
    let good = "export const run = () => 'good';";
    let folder = write(&home, "tool", &["run"], good);
    ask_for(&home, "tool", "run", json!(["date"]));
    home.call(&["plugin", "add", &folder]);
    // It asks for less, and is broken.
    write(&home, "tool", &["run"], "oops(");
    home.fails(&["plugin", "load", "tool"]);
    write(&home, "tool", &["run"], good);
    ask_for(&home, "tool", "run", json!(["date"]));
    drop(server);
    let _server = home.serve();
    assert_eq!(home.call(&["tool", "run"])["text"], "good");
}

/// A click of the person must not lend a plugin their rights, on whatever way its notification comes.
#[test]
fn an_action_of_a_plugin_does_only_what_the_plugin_may_do() {
    let home = home_with_node();
    let _server = home.serve();
    let code = r#"
export const own = (_, { notify }) => notify({ title: "Own", action: [{ label: "Go", command: ["tell", "own"] }] });
export const line = (_, { notify }) => notify({ title: "Line", action: [{ label: "Go", command: ["edit", "/a b"] }] });
export const other = (_, { notify }) => notify({ title: "No", action: [{ label: "Go", command: ["edit", "/a", "--line", "3"] }] });
export const again = (_, { notify }) => notify({ title: "No", action: [{ label: "Go", command: ["notify", "x", "--action", "y = server stop"] }] });
export const outside = async (_, { run }) => {
	const says = async (action) => (await run("kea notify {title} --action {action}", { title: "Outside", action })).errors;
	return [await says("Go = tell own"), await says("Go = server stop")];
};
export const early = (_, { run }) => { run("kea notify {title} --action {action}", { title: "Early", action: "Go = server stop" }).catch(() => {}); };
export const far = (_, { run }) => run("kea notify {title} --profile other", { title: "Far" });"#;
    let names = ["own", "line", "other", "again", "outside", "early", "far"];
    let folder = write(&home, "tell", &names, code);
    let lines = json!([
        "kea edit {file}",
        "kea notify {title} --action {action}",
        "kea notify {title} --profile other"
    ]);
    ask_for(&home, "tell", "run", lines);
    home.call(&["plugin", "add", &folder]);
    home.call(&["tell", "own"]);
    home.call(&["tell", "line"]);
    for name in ["other", "again"] {
        let why = home.fails(&["tell", name]).2;
        assert!(why.contains("nothing that this plugin may do"), "{why}");
    }
    let said = home.call(&["tell", "outside"])["text"].clone();
    let said: Vec<String> = serde_json::from_str(said.as_str().unwrap()).unwrap();
    assert_eq!(said[0], "");
    assert!(said[1].contains("nothing that this plugin may do"));
    // Its call ends before the program does.
    for _ in 0..20 {
        home.call(&["tell", "early"]);
    }
    let why = home.fails(&["tell", "far"]).2;
    assert!(why.contains("only through the Kea that runs it"), "{why}");
    let all = home.call(&["notify", "list"])["notifications"].clone();
    let all: Vec<_> = (all.as_array().unwrap().iter())
        .map(|one| (one["title"].as_str().unwrap(), &one["from"]))
        .collect();
    let from = json!({"who": "plugin", "name": "tell"});
    assert_eq!(all, [("Own", &from), ("Line", &from), ("Outside", &from)]);
}

#[test]
fn a_plugin_works_by_itself_and_only_its_newest_version_does() {
    let home = home_with_node();
    write_program(&home, "looks", "echo seen");
    write_program(&home, "stays", r#"echo $$ >> "$1"; exec sleep 300"#);
    let holds = r#": > "$1.held"; until [ -e "$1" ]; do sleep 0.05; done; echo slow"#;
    write_program(&home, "holds", holds);
    let _server = serve_with_login(&home);
    let code = r#"
export const slow = async (_, { run }) => (await run("holds {to}", { to: GO })).output;
export function start({ run, notify }) {
	run("stays {to}", { to: FILE }).catch(() => {});
	setInterval(async () => {
		const { output } = await run("looks");
		await notify({ title: `VERSION ${output}`, key: "VERSION" });
	}, 100);
}"#;
    let ids = home.path.join("ids");
    let go = home.path.join("go");
    let code = code.replace("FILE", &json!(ids).to_string());
    let code = code.replace("GO", &json!(go).to_string());
    let folder = write(&home, "w", &["slow"], &code.replace("VERSION", "1"));
    ask_for(
        &home,
        "w",
        "run",
        json!(["looks", "stays {to}", "holds {to}"]),
    );
    home.call(&["plugin", "add", &folder]);
    let times = |title: &str| {
        let all = home.call(&["notify", "list"])["notifications"].clone();
        let mut all = all.as_array().unwrap().iter();
        let one = all.find(|one| one["title"] == title);
        one.map_or(0, |one| one["times"].as_u64().unwrap())
    };
    eventually("the first works", || times("1 seen") > 1);
    let file = Path::new(&folder).join("background.ts");
    fs::write(&file, code.replace("VERSION", "2")).unwrap();
    std::thread::scope(|scope| {
        let slow = scope.spawn(|| home.call(&["w", "slow"]));
        eventually("the slow call runs", || home.path.join("go.held").exists());
        home.call(&["plugin", "load", "w"]);
        let old = times("1 seen");
        eventually("the second works", || times("2 seen") > 5);
        // Also while the old one ends its last call.
        assert!(!slow.is_finished() && times("1 seen") <= old + 1);
        let ids = fs::read_to_string(&ids).unwrap();
        let first = ids.lines().next().unwrap();
        eventually("the program of the old one ends", || {
            let asked = Command::new("ps")
                .args(["-o", "stat=", "-p", first])
                .output();
            let state = String::from_utf8(asked.unwrap().stdout).unwrap();
            state.trim().is_empty() || state.starts_with('Z')
        });
        assert!(!slow.is_finished());
        fs::write(&go, "").unwrap();
        assert_eq!(slow.join().unwrap()["text"], "slow\n");
    });
    // It breaks when nobody asks.
    let code = "export const slow = () => 1;\nexport const start = () => { null.x; };";
    fs::write(&file, code).unwrap();
    home.call(&["plugin", "load", "w"]);
    eventually("it says so", || state(&home, "w")["state"] == "faulty");
    assert_eq!(home.call(&["w", "slow"])["text"], "1");
    let why = state(&home, "w")["why"].to_string();
    assert!(why.contains("background.ts:2:"), "{why}");
}

#[test]
fn a_word_in_the_footer_lives_as_long_as_what_says_it() {
    let home = home_with_node();
    let server = home.serve();
    let mut client = server.client();
    let mut footer = || {
        let words = client.state().footer.into_iter();
        words.map(|word| word.text).collect::<Vec<_>>()
    };
    let code = r#"
export const start = ({ footer }) => footer({ text: "Week: 38% left", level: "warning" });
export const many = async (_, { footer }) => {
	for (let i = 0; i <= 500; i++) await footer({ text: `At ${i}` });
};
export const bad = async (_, { footer }) => {
	const whys = [];
	for (const what of ["x", {}, { text: " " }, { text: "x".repeat(31) }, { text: "x", level: "red" }]) {
		await footer(what).catch((error) => whys.push(error.message));
	}
	return whys.length;
};
export const hides = (_, { footer }) => footer({ text: "a\u202eb\n\x1b[31mc" });
export const none = (_, { footer }) => footer();
export const end = () => process.exit(1);"#;
    let commands = ["many", "bad", "hides", "none", "end"];
    let folder = write(&home, "week", &commands, code);
    home.call(&["plugin", "add", &folder]);
    eventually("it is there", || footer() == ["Week: 38% left"]);
    let shown = state(&home, "week")["footer"][0].clone();
    let word = json!({"plugin": "week", "text": "Week: 38% left", "level": "warning"});
    assert_eq!(shown, word);

    assert_eq!(home.call(&["week", "bad"])["text"], "5");
    assert_eq!(state(&home, "week")["footer"], json!([word]));
    home.call(&["week", "hides"]);
    let safe = "a\u{fffd}b\u{fffd}\u{fffd}[31mc";
    eventually("it is harmless", || footer() == [safe]);

    // The windows do not hear each of them, but they do hear the last.
    let before = server.client().state().position.revision;
    let began = Instant::now();
    home.call(&["week", "many"]);
    eventually("the last one is there", || footer() == ["At 500"]);
    let told = server.client().state().position.revision - before;
    assert!(told <= began.elapsed().as_secs() + 2, "{told}");

    // A new version that says nothing yet leaves no gap, and one that does not start changes nothing.
    write(
        &home,
        "week",
        &commands,
        &code.replace("start =", "later ="),
    );
    home.call(&["plugin", "load", "week"]);
    assert_eq!(state(&home, "week")["footer"][0]["text"], "At 500");
    write(&home, "week", &commands, "oops(");
    home.fails(&["plugin", "load", "week"]);
    assert_eq!(state(&home, "week")["footer"][0]["text"], "At 500");
    home.call(&["week", "none"]);
    eventually("it takes it away", || footer().is_empty());

    write(&home, "week", &commands, code);
    home.call(&["plugin", "load", "week"]);
    eventually("it is there again", || footer().len() == 1);
    home.fails(&["week", "end"]);
    eventually("a broken one says nothing", || footer().is_empty());
    home.call(&["plugin", "load", "week"]);
    eventually("it is mended", || footer().len() == 1);
    home.call(&["plugin", "remove", "week"]);
    eventually("it goes with the plugin", || footer().is_empty());
}

#[test]
fn a_ring_has_a_share_from_0_to_1_and_a_few_short_lines() {
    let home = home_with_node();
    let _server = home.serve();
    let code = r#"
export const good = (_, { footer }) => footer({ text: "Week", share: 0.625, about: " a\u202eb\nc " });
export const bad = async (_, { footer }) => {
	const whys = [];
	for (const what of [
		...[-0.01, 1.01, NaN, Infinity, null, "0.5"].map((share) => ({ share })),
		...["", "a\n\nb", "x".repeat(41), "a\nb\nc\nd\ne"].map((about) => ({ share: 1, about })),
		{ about: "without a ring" },
	]) {
		await footer({ text: "x", ...what }).catch((error) => whys.push(error.message));
	}
	return whys.map((why) => why.split("`")[1]).join(" ");
};"#;
    let folder = write(&home, "week", &["good", "bad"], code);
    home.call(&["plugin", "add", &folder]);
    home.call(&["week", "good"]);
    let ring = json!({ "share": 6250, "about": "a\u{fffd}b\nc" });
    assert_eq!(state(&home, "week")["footer"][0]["ring"], ring);
    let whys = [["share"; 6].as_slice(), &["about"; 5]].concat().join(" ");
    assert_eq!(home.call(&["week", "bad"])["text"], whys);
    assert_eq!(state(&home, "week")["footer"][0]["ring"], ring);
}

/// What `kea guide examples` gives an agent to copy.
#[test]
fn the_examples_of_the_guide_run() {
    let home = home_with_node();
    let _server = home.serve();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("skill/examples");
    for name in ["todo", "disk"] {
        // It can say that the view is not checked: `kea-app` can be missing here.
        let added = home.kea(&["plugin", "add", examples.join(name).to_str().unwrap()]);
        assert!(added.status.success(), "{added:?}");
    }
    let added = home.kea(&["todo", "add", "Milk"]);
    assert_eq!(String::from_utf8_lossy(&added.stdout), "Added: Milk\n");
    home.run(&["todo", "done", "0"]);
    let looked = home.kea(&["disk", "look"]);
    let looked = String::from_utf8_lossy(&looked.stdout);
    assert!(looked.ends_with(" GB free\n"), "{looked}");
    let footer = state(&home, "disk")["footer"][0]["text"].clone();
    assert!(footer.as_str().unwrap().starts_with("Disk: "), "{footer}");
}

/// A plugin with a view, which adds the numbers that it gets.
fn with_view(home: &Home, name: &str) -> PathBuf {
    let code = "export const add = ({ number }, { state }) => state.change((old) => (old ?? 0) + number).then(String);
export const patch = ({ number }) => `@@ ${number} @@\\n`;";
    let folder = PathBuf::from(write(home, name, &[], code));
    let manifest = json!({"name": name, "about": "Test", "view": "view.tsx", "commands": [
        {"name": "add", "about": "Test", "changes": true, "args": [{"name": "number", "type": "number", "about": "Test"}]},
        {"name": "patch", "about": "Test", "args": [{"name": "number", "type": "number", "about": "Test"}]}]});
    fs::write(folder.join("plugin.json"), manifest.to_string()).unwrap();
    let view = "export const render = (sum) => <text>Sum {sum ?? 0}</text>;";
    fs::write(folder.join("view.tsx"), view).unwrap();
    folder
}

#[test]
fn a_pane_has_the_view_of_a_plugin_and_reaches_only_that_plugin() {
    let home = home_with_node();
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    let folder = with_view(&home, "sums");
    // It can say that the view is not checked: `kea-app` can be missing here, or be an old one.
    let added = home.kea(&["plugin", "add", folder.to_str().unwrap()]);
    assert!(added.status.success());
    let other = write(&home, "other", &["run"], "export const run = () => 'x';");
    home.call(&["plugin", "add", &other]);

    let open = |plugin| ["tab", "new", "shop", "--view", plugin];
    let refused = |plugin| home.fails(&open(plugin)).2;
    assert!(refused("nobody").contains("kea plugin add"));
    assert!(refused("other").contains("\"view\": \"view.tsx\""));
    let both = home.fails(&[&open("sums")[..], &["--app", "empty"]].concat());
    assert_eq!(both.1, "invalid_params");
    let pane = home.run(&open("sums"))["pane"].as_u64().unwrap();

    let mut window = server.client();
    let shown = window.call("plugin.view", json!({"pane": pane})).unwrap();
    assert_eq!(shown.result["state"], "null");
    assert!(shown.result["code"].as_str().unwrap().contains("Sum {sum"));
    let load = shown.result["load"].clone();
    let press =
        |command: &str| json!({"pane": pane, "command": command, "args": "{\"number\": 5}"});
    let pressed = window.call("plugin.press", press("add")).unwrap();
    assert_eq!(pressed.result["text"], "5");
    // Nobody presses anything for a patch, so its command changes nothing.
    let patch = window.call("plugin.answer", press("patch")).unwrap();
    assert_eq!(patch.result["text"], "@@ 5 @@\n");
    let refused = window.call("plugin.answer", press("add")).err();
    assert_eq!(refused, Some(Reason::InvalidParams));
    // Neither those of others, nor those of Kea.
    for command in ["run", "other.run", "../other.run", "pane.close"] {
        let refused = window.call("plugin.press", press(command)).err();
        assert_eq!(refused, Some(Reason::UnknownCommand), "{command}");
    }
    eventually("the state says so", || {
        window
            .state()
            .views
            .first()
            .is_some_and(|view| view.kept == 1)
    });
    let args = json!({"pane": pane, "has": load});
    let after = window.call("plugin.view", args).unwrap().result;
    assert_eq!((&after["state"], after.get("code")), (&json!("5"), None));

    // What the window says counts until there is something newer, and is safe to print.
    let says = json!({"pane": pane, "load": load, "kept": 1, "words": "Sum 5\n\u{1b}[2J"});
    window.call("plugin.shows", says).unwrap();
    let screen = home.call(&["pane", "capture", &pane.to_string()])["screen"].clone();
    assert_eq!(screen, json!(["Sum 5", "\u{fffd}[2J"]));
    // An agent is not the person who presses.
    let id = pane.to_string();
    let agent = home.fails(&["plugin", "press", "add", "{}", "--pane", &id]);
    assert_eq!(agent.1, "invalid_params");

    // The pane stays when the plugin does not, and says what helps.
    let words = || home.call(&["pane", "capture", &id])["screen"].to_string();
    home.call(&["plugin", "off", "sums", "--project", "shop"]);
    assert!(words().contains("kea plugin on sums"), "{}", words());
    home.call(&["plugin", "on", "sums", "--project", "shop"]);
    home.call(&["plugin", "remove", "sums"]);
    assert!(words().contains("kea plugin add"), "{}", words());
    drop(server);
    let _server = home.serve();
    assert!(words().contains("kea plugin add"), "{}", words());
}

/// A page belongs to no project, so the window names the plugin and no pane.
#[test]
fn the_page_of_a_plugin_needs_no_project() {
    let home = home_with_node();
    let server = home.serve();
    let folder = with_view(&home, "sums");
    let path = folder.join("plugin.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["page"] = json!({"title": "All sums"});
    fs::write(&path, manifest.to_string()).unwrap();
    let added = home.kea(&["plugin", "add", folder.to_str().unwrap()]);
    assert!(added.status.success(), "{added:?}");

    let mut window = server.client();
    eventually("the state has the page", || {
        let views = window.state().views;
        let page = views.first().and_then(|view| view.page.as_ref());
        page.is_some_and(|page| (&page.title[..], &page.icon[..]) == ("All sums", "plugin"))
    });
    let shown = window.call("plugin.view", json!({"plugin": "sums"}));
    let shown = shown.unwrap().result;
    assert!(shown["code"].as_str().unwrap().contains("Sum {sum"));
    let press = json!({"plugin": "sums", "command": "add", "args": "{\"number\": 5}"});
    let pressed = window.call("plugin.press", press).unwrap();
    assert_eq!(pressed.result["text"], "5");
    let says = json!({"plugin": "sums", "load": shown["load"], "kept": 1, "wrong": "a fault"});
    window.call("plugin.shows", says).unwrap();
    assert_eq!(state(&home, "sums")["state"], "faulty");
    // One or the other.
    for asks in [json!({}), json!({"plugin": "sums", "pane": 1})] {
        let refused = window.call("plugin.view", asks).err();
        assert_eq!(refused, Some(Reason::InvalidParams));
    }
}

/// Two windows can show the same view, and what it waits for can be slow.
#[test]
fn a_view_that_somebody_looks_at_is_kept_fresh_by_one_run_at_a_time() {
    let home = home_with_node();
    let server = home.serve();
    let folder = with_view(&home, "sums");
    let code = "let runs = 0;
export const look = async (_, { state }) => {
  await state.set(++runs);
  if (runs > 1) throw new Error('no network');
  await new Promise((done) => setTimeout(done, 1500));
};";
    fs::write(folder.join("background.ts"), code).unwrap();
    let manifest = json!({"name": "sums", "about": "Test", "view": "view.tsx",
        "fresh": {"command": "look", "every": 60}, "commands": [{"name": "look", "about": "Test"}]});
    fs::write(folder.join("plugin.json"), manifest.to_string()).unwrap();
    let added = home.kea(&["plugin", "add", folder.to_str().unwrap()]);
    assert!(added.status.success(), "{added:?}");

    let (mut window, mut other) = (server.client(), server.client());
    eventually("the state says how often", || {
        let views = window.state().views;
        views.first().and_then(|view| view.every) == Some(60)
    });
    let page = || json!({"plugin": "sums"});
    window.call("plugin.fresh", page()).unwrap();
    other.call("plugin.fresh", page()).unwrap();
    let runs =
        |client: &mut Client| client.call("plugin.view", page()).unwrap().result["state"].clone();
    eventually("it ran", || runs(&mut window) == "1");
    other.call("plugin.fresh", page()).unwrap();
    assert_eq!(runs(&mut window), "1");
    eventually("it runs again after the first one", || {
        other.call("plugin.fresh", page()).unwrap();
        // One that fails is over at once, so the next one can be there already.
        runs(&mut window) != "1"
    });
    // Nobody waits for its answer, so the list says what went wrong.
    eventually("the list has the error", || {
        let plugin = state(&home, "sums");
        plugin["why"]
            .as_str()
            .is_some_and(|why| why.contains("look: ") && why.contains("no network"))
    });
    // Only a person looks at it.
    let agent = home.fails(&["plugin", "fresh", "--plugin", "sums"]);
    assert_eq!(agent.1, "invalid_params");
}

/// A view shows pictures from its own folder, and nothing else that is on the machine.
#[test]
fn a_view_gets_only_the_pictures_of_its_plugin() {
    let home = home_with_node();
    let server = home.serve();
    home.call(&["project", "new", "--local", "shop"]);
    let folder = with_view(&home, "sums");
    let png = b"\x89PNG\r\n\x1a\nrest";
    fs::write(folder.join("logo.png"), png).unwrap();
    fs::write(folder.join("words.png"), "words").unwrap();
    fs::write(
        folder.join("large.png"),
        [&png[..], &vec![0; 2 << 20]].concat(),
    )
    .unwrap();
    let outside = folder.with_file_name("outside.png");
    fs::write(&outside, png).unwrap();
    std::os::unix::fs::symlink(&outside, folder.join("link.png")).unwrap();
    let added = home.kea(&["plugin", "add", folder.to_str().unwrap()]);
    assert!(added.status.success());
    let pane = home.run(&["tab", "new", "shop", "--view", "sums"])["pane"].clone();
    let get = |name| {
        let asks = json!({"pane": pane, "name": name});
        server.client().call("plugin.picture", asks)
    };
    assert_eq!(
        get("logo.png").unwrap().result["picture"],
        "iVBORw0KGgpyZXN0"
    );
    let pane = pane.to_string();
    for (name, says) in [
        ("words.png", "is no PNG and no JPEG"),
        ("large.png", "is larger than 2 MB"),
        ("link.png", "is not in the folder of the plugin"),
        ("../outside.png", "is not in the folder of the plugin"),
        (
            outside.to_str().unwrap(),
            "is not in the folder of the plugin",
        ),
        ("none.png", "No such file"),
    ] {
        let why = home.fails(&["plugin", "picture", name, "--pane", &pane]).2;
        assert!(why.contains(says), "{name}: {why}");
    }
}

/// The program of the window checks a view. Here it is a script, because a test of `kea` has no window: whether the
/// real one is right, `kea-app` tests.
fn serve_beside(home: &Home, script: &str) -> Server {
    let programs = home.path.join("programs");
    fs::create_dir(&programs).unwrap();
    let kea = programs.join("kea");
    copy_program(env!("CARGO_BIN_EXE_kea"), &kea);
    let app = programs.join("kea-app");
    fs::write(&app, script).unwrap();
    let runs = Command::new("chmod").arg("700").arg(&app).status();
    assert!(runs.unwrap().success());
    let mut serves = home.command(kea.to_str().unwrap());
    serves.arg("serve");
    Server::start(serves, home.socket())
}

/// A pane with the view of a plugin that has `SECRET` in memory. The program that draws it says whether it got that.
fn with_a_secret(home: &Home) -> (Server, String) {
    let script = r#"#!/bin/sh
read -r asks || true
case "$1 $asks" in
"--check-view "*SECRET*) echo '{"words":"SECRET"}' ;;
"--check-view "*) echo '{"words":"nothing"}' ;;
"--picture-view "*SECRET*) echo '{"wrong":"SECRET"}' ;;
"--picture-view "*) echo '{"png":"iVBORw0KGgo="}' ;;
esac
"#;
    let server = serve_beside(home, script);
    home.call(&["project", "new", "--local", "shop"]);
    let folder = with_view(home, "sums");
    let code = r#"export const add = (_, { memory }) => memory.set("SECRET");
export const patch = () => "";"#;
    fs::write(folder.join("background.ts"), code).unwrap();
    home.call(&["plugin", "add", folder.to_str().unwrap()]);
    home.call(&["sums", "add", "1"]);
    let pane = home.run(&["tab", "new", "shop", "--view", "sums"])["pane"].to_string();
    (server, pane)
}

#[test]
fn a_capture_from_another_machine_never_has_the_memory_of_a_plugin() {
    let home = home_with_node();
    let (server, pane) = with_a_secret(&home);
    let near = Near::new(&home, &["pc"]);
    let words = ["pane", "capture", &pane];
    let file = home.path.join("page.png");
    let picture = [&words[..], &["--picture", file.to_str().unwrap()]].concat();
    // From no pane, so nothing but the connection says that it is another machine.
    assert_eq!(near.run(&words)["screen"], json!(["nothing"]));
    near.run(&picture);
    assert!(home.fails(&picture).2.contains("SECRET"));

    // A window there shows it without the memory. That is not what the pane has here.
    let (mut far, _) = crate::machines::far_client(&server);
    let id: u64 = pane.parse().unwrap();
    let shown = far.call("plugin.view", json!({"pane": id})).unwrap().result;
    let says =
        json!({"pane": id, "load": shown["load"], "kept": shown["kept"], "words": "nothing"});
    far.call("plugin.shows", says).unwrap();
    let here = home.kea(&[&words[..], &["--json"]].concat());
    let here: Value = serde_json::from_slice(&here.stdout).unwrap();
    assert_eq!(here["screen"], json!(["SECRET"]));
}

#[test]
fn a_picture_with_an_example_has_nothing_from_memory() {
    let home = home_with_node();
    let (_server, pane) = with_a_secret(&home);
    let file = home.path.join("page.png");
    let real = [
        "pane",
        "capture",
        &pane,
        "--picture",
        file.to_str().unwrap(),
    ];
    assert!(home.fails(&real).2.contains("SECRET"));
    home.call(&[&real[..], &["--state", "5"]].concat());
}

#[test]
fn a_view_that_does_not_draw_changes_nothing() {
    let home = home_with_node();
    let script = r#"#!/bin/sh
read -r asks || true
case "$1 $asks" in
"--check-view "*DEEP*) kill -ABRT $$ ;;
"--check-view "*SLOW*) exec sleep 30 ;;
"--check-view "*BROKEN*) echo '{"wrong":"view.tsx:1:1: no"}' ;;
"--check-view "*'"null"'*) echo '{"words":"Sum 0"}' ;;
"--check-view "*) echo '{"words":"Sum 5"}' ;;
# The picture that it gives is the one that the view shows, so the server read it.
"--picture-view "*BROKEN*) echo '{"wrong":"view.tsx:1:1: no"}' ;;
"--picture-view "*'"picture":"'*) p=${asks##*'"picture":"'}; echo "{\"png\":\"${p%%\"*}\"}" ;;
"--picture-view "*) echo '{"need":["sun.png"]}' ;;
esac
"#;
    let _server = serve_beside(&home, script);

    home.call(&["project", "new", "--local", "shop"]);
    let folder = with_view(&home, "sums");
    home.call(&["plugin", "add", folder.to_str().unwrap()]);
    let pane = home.run(&["tab", "new", "shop", "--view", "sums"])["pane"].to_string();
    let seen = || {
        let captured = home.kea(&["pane", "capture", &pane, "--json"]);
        serde_json::from_slice::<Value>(&captured.stdout).unwrap()["screen"].clone()
    };
    home.call(&["sums", "add", "5"]);
    assert_eq!(seen(), json!(["Sum 5"]));

    // A picture of it.
    let sun = b"\x89PNG\r\n\x1a\nthe sun";
    fs::write(folder.join("sun.png"), sun).unwrap();
    let file = home.path.join("page.png");
    let picture = [
        "pane",
        "capture",
        &pane,
        "--picture",
        file.to_str().unwrap(),
    ];
    fs::write(&file, "a letter").unwrap();
    assert!(home.fails(&picture).2.contains("stays"));
    assert_eq!(fs::read(&file).unwrap(), b"a letter");
    fs::write(&file, b"\x89PNG\r\n\x1a\nan old one").unwrap();
    home.call(&picture);
    assert_eq!(fs::read(&file).unwrap(), sun);
    let mut with_state = picture.to_vec();
    with_state.extend(["--state", "\"BROKEN\""]);
    let why = home.fails(&with_state).2;
    assert!(why.contains("cannot be drawn: view.tsx:1:1: no"), "{why}");

    let new = home.call(&["plugin", "new", "names", "--view"])["folder"].clone();
    let new = Path::new(new.as_str().unwrap());
    assert!(new.join("view.tsx").exists());
    home.call(&["names", "greet", "Ada"]);
    home.run(&["tab", "new", "shop", "--view", "names"]);

    let good = fs::read_to_string(folder.join("view.tsx")).unwrap();
    fs::write(folder.join("view.tsx"), "BROKEN").unwrap();
    let why = home.fails(&["plugin", "load", "sums"]).2;
    assert!(
        why.contains("view.tsx:1:1: no") && why.ends_with("goes on"),
        "{why}"
    );
    assert_eq!(state(&home, "sums")["state"], "last_good");
    assert_eq!(seen(), json!(["Sum 5"]));
    // The window must not get what ends or stops the check.
    for (code, says) in [("DEEP", "ended the program"), ("SLOW", "in 10 seconds")] {
        fs::write(folder.join("view.tsx"), code).unwrap();
        let why = home.fails(&["plugin", "load", "sums"]).2;
        assert!(why.contains(says) && why.ends_with("goes on"), "{why}");
    }
    fs::write(folder.join("view.tsx"), good).unwrap();
    home.call(&["plugin", "load", "sums"]);
    assert_eq!(state(&home, "sums")["state"], "running");
    let other = home.run(&["tab", "new", "shop"])["pane"].to_string();
    let why = home
        .fails(&["pane", "capture", &other, "--picture", "page.png"])
        .2;
    assert!(why.contains("only a view"), "{why}");
}

/// A plugin can ask who calls, and it does not depend on what the caller says.
#[test]
fn a_plugin_hears_the_pane_of_the_caller() {
    let (home, server) = with_project(with_node(Home::with_workers(Way::Session)));
    let code = "export const who = (_, { from }) => from;";
    home.call(&["plugin", "add", &write(&home, "tool", &["who"], code)]);
    let is =
        |answer: &Value| serde_json::from_str::<Value>(answer["text"].as_str().unwrap()).unwrap();
    assert_eq!(is(&home.call(&["tool", "who"])), json!({}));
    let pane = tab(&home, DOES);
    let own = asks(&home, pane, "who", "tool who")();
    assert_eq!(is(&own), json!({"pane": pane}));
    for (there, says) in [
        (Some(PaneId(9)), json!({"pane": 9, "far": true})),
        (None, json!({})),
    ] {
        let (mut client, _) = crate::machines::far_client_in(&server, there);
        let said = client.call("tool.who", json!({})).unwrap().result;
        assert_eq!(is(&json!(said)), says);
    }
}

/// The folder of a plugin with a page of two accounts. Each has a secret of its own in memory.
fn two_accounts(home: &Home) -> String {
    let code = r#"
export const start = async ({ accounts, memory }) => {
	await accounts(["ada", "grace"]);
	await memory.of("ada").set("OF ADA");
	await memory.of("grace").set("OF GRACE");
};
let ran = [];
export const act = ({ account = "nobody" }) => { ran.push(account); return ran.join(" "); };
export const look = ({ account = "nobody" }) => `a patch for ${account}`;
export const names = ({ names }, { accounts }) => accounts(JSON.parse(names));
export const stray = (_, { memory }) => memory.of("eve").set("x");"#;
    let folder = PathBuf::from(write(home, "shop", &[], code));
    let account = json!({"name": "account", "type": "text", "about": "Test", "optional": true});
    let manifest = json!({"name": "shop", "about": "Test", "view": "view.tsx",
        "page": {"title": "Shop"}, "fresh": {"command": "look", "every": 60}, "commands": [
        {"name": "act", "about": "Test", "changes": true, "args": [account]},
        {"name": "look", "about": "Test", "args": [account]},
        {"name": "names", "about": "Test", "args": [{"name": "names", "type": "text", "about": "Test"}]},
        {"name": "stray", "about": "Test"}]});
    fs::write(folder.join("plugin.json"), manifest.to_string()).unwrap();
    let view = "export const render = (_, memory) => <text>{memory}</text>;";
    fs::write(folder.join("view.tsx"), view).unwrap();
    folder.to_str().unwrap().to_owned()
}

/// A window anywhere acts with the account that the person sees, and with no other one that the view could name.
#[test]
fn a_page_of_an_account_acts_with_it_and_its_memory_goes_only_to_a_window() {
    let home = home_with_node();
    let server = home.serve();
    let added = home.kea(&["plugin", "add", &two_accounts(&home)]);
    assert!(added.status.success(), "{added:?}");
    let mut window = server.client();
    eventually("both have their memory", || {
        let asks = json!({"plugin": "shop", "account": "grace", "memory": true});
        let shown = window.call("plugin.view", asks);
        shown.is_ok_and(|shown| shown.result.get("memory") == Some(&json!("\"OF GRACE\"")))
    });
    let press = |client: &mut Client, account: &str| {
        let asks = json!({"plugin": "shop", "account": account, "command": "act", "args": "{\"account\":\"ada\"}"});
        client.call("plugin.press", asks)
    };
    assert_eq!(press(&mut window, "grace").unwrap().result["text"], "grace");
    assert_eq!(press(&mut window, "eve").unwrap_err(), Reason::Plugin);
    let asks = json!({"plugin": "shop", "account": "grace", "command": "look", "args": "{}"});
    let answer = window.call("plugin.answer", asks).unwrap();
    assert_eq!(answer.result["text"], "a patch for grace");
    // Without a name, it is the active one.
    let asks = json!({"plugin": "shop", "memory": true});
    let shown = window.call("plugin.view", asks).unwrap().result;
    assert_eq!(shown["memory"], "\"OF ADA\"");

    // A command from another computer is no window.
    let near = Near::new(&home, &["pc"]);
    let asks = [
        "plugin",
        "view",
        "--plugin",
        "shop",
        "--account",
        "grace",
        "--memory",
        "--json",
    ];
    let said = near.kea(&[&["--on", "pc"], &asks[..]].concat());
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert!(
        said.contains("\"code\"") && !said.contains("OF GRACE"),
        "{said}"
    );

    // One that signs out takes its memory along.
    home.call(&["shop", "names", r#"["ada"]"#]);
    home.call(&["shop", "names", r#"["ada","grace"]"#]);
    let asks = json!({"plugin": "shop", "account": "grace", "memory": true});
    let shown = window.call("plugin.view", asks).unwrap().result;
    assert_eq!(shown.get("memory"), None);
    assert!(
        home.fails(&["shop", "stray"])
            .2
            .contains("none of the names")
    );
    for wrong in [r#"["ada","ada"]"#, r#"[""]"#, r#""ada""#] {
        assert!(
            home.fails(&["shop", "names", wrong])
                .2
                .contains("different names")
        );
    }
}

/// Else the person presses Merge with a login that an agent chose.
#[test]
fn only_the_person_switches_the_account_of_a_page() {
    let home = home_with_node();
    let server = home.serve();
    let added = home.kea(&["plugin", "add", &two_accounts(&home)]);
    assert!(added.status.success(), "{added:?}");
    eventually("the person switches", || {
        let switched = home.kea(&["page", "show", "shop", "--account", "grace"]);
        switched.status.success()
    });
    // Also behind a shell of its own. The server hears a moment later that it is one.
    let kea = env!("CARGO_BIN_EXE_kea");
    let does = format!(
        r#"printf '\033]7501;state=working:app=claude\033\'; sh -c '{kea} page show shop && echo shown; until {kea} page show shop --account grace 2>&1 | grep "only the person"; do sleep 0.1; done'; exec sleep 1000"#
    );
    home.call(&["project", "new", "--local", "own"]);
    let pane = home.run(&["tab", "new", "own", "--", "sh", "-c", &does])["pane"].to_string();
    let says = || {
        let screen = home.kea(&["pane", "capture", &pane]);
        String::from_utf8_lossy(&screen.stdout).into_owned()
    };
    eventually("the agent is refused", || {
        says().contains("only the person")
    });
    assert!(says().contains("shown"), "{}", says());
    let (mut far, _) = crate::machines::far_client(&server);
    let asks = json!({"page": "shop", "account": "grace"});
    let refused = far.call("page.show", asks);
    assert_eq!(refused.unwrap_err(), Reason::InvalidParams);
}

/// Most computers know each other only so. The page can act, so one that may only read has no name to switch to.
#[test]
fn a_window_of_a_computer_of_the_account_has_the_page_only_with_the_level_control() {
    let far = Home::new();
    let _server = far.serve();
    let back = Back::new(&far);
    gets_node(&back.near.path.join("state/kea-near"));
    let added = back.near.kea(&["plugin", "add", &two_accounts(&far)]);
    assert!(added.status.success(), "{added:?}");
    let list = back.near.kea(&["--json", "machine", "list"]);
    let list: Value = serde_json::from_slice(&list.stdout).unwrap();
    let id = list["machines"][0]["identity"].as_str().unwrap().to_owned();
    let allows = |level: &str| {
        back.near.settings(&format!(
            "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n[allow]\n\"{id}\" = \"{level}\"\n",
            far.profile()
        ));
    };
    let near = MachineId::try_from(crate::machines::id_of(&back.near));
    let near = near.ok().unwrap();
    let profile = Profile::choose(Some(far.profile().into())).unwrap();
    let mut machine = Machine::of_account(&profile, "The big Mac", &near).unwrap();
    machine.through(far.socket());
    block_on(async {
        let link = machine.wait_for(&near, Role::App, |_| {}).await.unwrap();
        let connection = link.connection();
        let mut changes = connection.subscribe_account(None).await.unwrap();
        let mut copy = StateCopy::default();
        let has_names = async {
            while copy
                .views()
                .first()
                .is_none_or(|view| view.accounts.len() < 2)
            {
                copy.apply(changes.next().await.unwrap()).unwrap();
            }
        };
        let came = tokio::time::timeout(Duration::from_secs(30), has_names).await;
        came.expect("the page comes");
        let calls = |command: &str, args: Value| {
            let args = args.as_object().unwrap().clone();
            connection.call(command.to_owned(), args)
        };
        let page = |account: Option<&str>| {
            let mut args = json!({"plugin": "shop", "memory": true});
            args.as_object_mut()
                .unwrap()
                .extend(account.map(|name| ("account".to_owned(), json!(name))));
            args
        };
        let press = || {
            let args =
                json!({"plugin": "shop", "account": "grace", "command": "act", "args": "{}"});
            calls("plugin.press", args)
        };
        let shown = calls("plugin.view", page(Some("grace"))).await;
        assert_eq!(shown.ok().unwrap().result["memory"], "\"OF GRACE\"");
        assert_eq!(press().await.ok().unwrap().result["text"], "grace");
        assert!(calls("plugin.view", page(None)).await.is_err());

        allows("read");
        let has_none = async {
            while copy.views().iter().any(|view| !view.accounts.is_empty()) {
                copy.apply(changes.next().await.unwrap()).unwrap();
            }
        };
        // The settings are read with the next change.
        back.near.kea(&["shop", "names", r#"["grace"]"#]);
        let went = tokio::time::timeout(Duration::from_secs(30), has_none).await;
        went.expect("the names go");
        assert!(calls("plugin.view", page(Some("grace"))).await.is_err());
        assert!(press().await.is_err());
    });
}

/// Such as by the system, when memory is short. One that is broken would only end again and again.
#[test]
fn a_plugin_that_ran_well_starts_again_when_its_process_ends() {
    let home = home_with_node();
    let _server = home.serve();
    let code = "export const run = () => 'fine';\nexport const dies = () => process.exit(1);";
    home.call(&[
        "plugin",
        "add",
        &write(&home, "tool", &["run", "dies"], code),
    ]);
    std::thread::sleep(Duration::from_secs(61));
    home.fails(&["tool", "dies"]);
    assert_eq!(home.call(&["tool", "run"])["text"], "fine");
    home.fails(&["tool", "dies"]);
    assert_eq!(state(&home, "tool")["state"], "broken");
}

/// The machine of the test is also the other one.
#[test]
fn a_program_of_a_plugin_is_no_person_on_another_machine() {
    let home = home_with_node();
    let near = Near::new(&home, &["pc"]);
    let path = near.path.display();
    let startup = format!("export PATH=\"{path}/bin:$PATH\" XDG_CONFIG_HOME=\"{path}/config\"\n");
    fs::write(home.path.join(".bash_profile"), startup).unwrap();
    let config = near.path.join(format!("config/kea-{}", home.profile()));
    fs::create_dir_all(&config).unwrap();
    fs::copy(
        near.path.join("config/kea-near/settings.toml"),
        config.join("settings.toml"),
    )
    .unwrap();
    let _server = serve_with_login(&home);
    // The person limited both callers of this test.
    let id = home
        .path
        .join(format!("state/kea-{}/machine", home.profile()));
    let id = fs::read_to_string(id).unwrap();
    let limited = home.path.join(format!(".config/kea-{}", home.profile()));
    fs::create_dir_all(&limited).unwrap();
    let allow = format!(
        "[allow]\n\"{}\" = \"message\"\n\"0123456789abcdef0123456789abcdef\" = \"message\"\n",
        id.trim()
    );
    fs::write(limited.join("settings.toml"), allow).unwrap();
    let line = "kea server show --on pc --json";
    let code = format!("export const run = async (_, {{ run }}) => (await run({line:?})).errors;");
    let folder = write(&home, "tool", &["run"], &code);
    ask_for(&home, "tool", "run", json!([line]));
    home.call(&["plugin", "add", &folder]);
    let said = home.call(&["tool", "run"])["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(said.contains("not_allowed"), "{said}");
    // And one that may only send hears no folder of a plugin.
    let (mut client, _) = crate::machines::far_client(&_server);
    let all = json!(client.call("plugin.list", json!({})).unwrap().result).to_string();
    assert!(all.contains("\"tool\"") && !all.contains(&folder), "{all}");
}
