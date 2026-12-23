//! Programs in panes, and the workers that hold them: a real server, real workers, and real
//! programs. Each test runs with systemd or launchd, and without it.

use std::fs;
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};

use kea_protocol::rpc::Reason;
use kea_protocol::state::{Content, Layout, Life, Pane, PaneId, State, Worker, WorkerState};
use kea_protocol::worker::Exit;
use serde_json::json;

use crate::client::{Client, Home, Server, Way, eventually};

macro_rules! both_ways {
    ($($test:ident)*) => {
        #[cfg(target_os = "linux")]
        mod systemd {
            $(#[test]
            fn $test() {
                if super::Way::Systemd.works() {
                    super::$test(super::Way::Systemd);
                }
            })*
        }

        #[cfg(target_os = "macos")]
        mod launchd {
            $(#[test]
            fn $test() {
                if super::Way::Launchd.works() {
                    super::$test(super::Way::Launchd);
                }
            })*
        }

        mod session {
            $(#[test]
            fn $test() {
                super::$test(super::Way::Session);
            })*
        }
    };
}

pub(crate) use both_ways;

both_ways! {
    programs_outlive_the_server
    a_program_that_ends_without_a_server_is_found_ended
    the_programs_of_a_killed_worker_are_lost
    a_worker_without_a_project_is_an_orphan
    a_silent_worker_stops_nobody
    a_worker_of_another_kea_is_left_alone
    closing_keeps_what_runs
    closing_ends_only_an_idle_shell
    an_orphan_can_be_ended
    ending_a_pane_kills_after_5_seconds
    ending_a_pane_ends_all_that_it_started
    ending_a_pane_wakes_a_stopped_program
    a_server_that_is_killed_while_it_ends_a_pane_finishes_it
    a_server_that_is_killed_while_it_starts_a_program_loses_none
    a_program_knows_its_pane
    a_program_that_cannot_start_leaves_no_pane
    a_worker_that_dies_at_once_is_told_at_once
}

/// Counts in a file, for ever.
pub const COUNT: &str = r#"n=0; while :; do n=$((n+1)); echo $n > "$0count"; sleep 0.02; done"#;
/// A program that no hang-up ends.
pub const STUBBORN: &str = r#"trap "" HUP; echo > "$0stubborn"; while :; do sleep 0.05; done"#;

fn shown(layout: &Layout) -> Vec<&Pane> {
    match layout {
        Layout::Pane(pane) => vec![pane],
        Layout::Split { parts, .. } => parts.iter().flat_map(|p| shown(&p.layout)).collect(),
    }
}

/// Every pane, also the hidden ones.
fn all(state: &State) -> Vec<&Pane> {
    let projects = state.projects.iter();
    projects
        .flat_map(|project| {
            let shown = project.tabs.iter().flat_map(|tab| shown(&tab.layout));
            shown.chain(project.hidden.iter().map(|hidden| &hidden.pane))
        })
        .collect()
}

/// What became of the program of a pane. `None`: there is no such pane.
fn life(client: &mut Client, pane: u64) -> Option<Life> {
    let state = client.state();
    let pane = all(&state).into_iter().find(|p| p.id == PaneId(pane))?;
    match &pane.content {
        Content::Terminal(terminal) => Some(terminal.state),
        other => panic!("no terminal: {other:?}"),
    }
}

pub fn becomes(client: &mut Client, pane: u64, what: &str, so: impl Fn(Option<Life>) -> bool) {
    eventually(what, || so(life(client, pane)));
}

pub fn is_running(life: Option<Life>) -> bool {
    matches!(life, Some(Life::Running { .. }))
}

fn worker(client: &mut Client) -> Worker {
    let state = client.state();
    assert_eq!(state.workers.len(), 1, "{:?}", state.workers);
    state.workers[0].clone()
}

fn worker_becomes(client: &mut Client, so: impl Fn(&WorkerState) -> bool) {
    eventually("the worker", || {
        client.state().workers.first().is_some_and(|w| so(&w.state))
    });
}

fn pid(client: &mut Client) -> u32 {
    match worker(client).state {
        WorkerState::Running { pid } | WorkerState::Orphan { pid } => pid,
        other => panic!("{other:?}"),
    }
}

fn kill(signal: &str, pid: &str) {
    let done = Command::new("kill").args([signal, "--", pid]).status();
    assert!(done.unwrap().success(), "kill {signal} {pid}");
}

/// A home with a project, and a tab with a script in `sh`. The script has the home as `$0`.
fn with_program(way: Way, script: &str) -> (Home, Server, u64) {
    let home = Home::with_workers(way);
    let server = home.serve();
    home.run(&["project", "new", "shop", "--folder", &home.mark()]);
    let pane = tab(&home, script);
    (home, server, pane)
}

pub fn tab(home: &Home, script: &str) -> u64 {
    let tab = home.run(&["tab", "new", "shop", "--", "sh", "-c", script, &home.mark()]);
    tab["pane"].as_u64().unwrap()
}

fn count(home: &Home) -> u64 {
    let count = fs::read_to_string(home.path.join("count"));
    count.ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0)
}

pub fn goes_on(home: &Home) {
    let before = count(home);
    eventually("it counts on", || count(home) > before);
}

pub fn exists(home: &Home, file: &str) {
    eventually(file, || home.path.join(file).exists());
}

/// The processes of the test that have this in their arguments.
fn processes(home: &Home, with: &str) -> usize {
    let mut look = Command::new("pgrep");
    let out = look
        .args(["-f", &format!("{with}.*{}", home.mark())])
        .output();
    out.unwrap().stdout.iter().filter(|b| **b == b'\n').count()
}

fn programs_outlive_the_server(way: Way) {
    let (home, server, pane) = with_program(way, COUNT);
    let mut client = server.client();
    let before = life(&mut client, pane);
    assert!(is_running(before));
    let worker = worker(&mut client);
    if cfg!(target_os = "linux") {
        // The way is really the one that this test is about.
        let unit = format!("kea-{}-{}", home.profile(), worker.id.as_str());
        let mut ask = Command::new("systemctl");
        let out: Output = match ask.args(["--user", "is-active", &unit]).output() {
            Ok(out) => out,
            Err(_) => return assert_eq!(way, Way::Session),
        };
        assert_eq!(out.status.success(), way == Way::Systemd);
        if way == Way::Systemd {
            let mut ask = Command::new("systemctl");
            ask.args(["--user", "show", &unit, "-p", "OOMPolicy,ExitType"]);
            let set = String::from_utf8(ask.output().unwrap().stdout).unwrap();
            // One program without memory does not end the others, and a daemon outlives the worker.
            for wanted in ["OOMPolicy=continue", "ExitType=cgroup"] {
                assert!(set.lines().any(|line| line == wanted), "{set}");
            }
        }
    }
    goes_on(&home);
    // A second server does not start, and changes nothing.
    home.serve_fails();
    if way == Way::Systemd {
        let mut reload = Command::new("systemctl");
        let done = reload.args(["--user", "daemon-reload"]).status();
        assert!(done.unwrap().success());
    }
    // Its whole group, as Ctrl+C in a terminal does.
    kill("-INT", &format!("-{}", server.process.id()));
    drop(server);
    goes_on(&home);
    let server = home.serve();
    let mut client = server.client();
    becomes(&mut client, pane, "found", |now| now == before);
    worker_becomes(&mut client, |state| *state == worker.state);
    server.kill();
    goes_on(&home);
    let server = home.serve();
    becomes(&mut server.client(), pane, "found again", |now| {
        now == before
    });
}

fn a_program_that_ends_without_a_server_is_found_ended(way: Way) {
    let script = r#"until [ -e "$0go" ]; do sleep 0.02; done; echo > "$0gone"; exit 7"#;
    let (home, server, pane) = with_program(way, script);
    server.kill();
    fs::write(home.path.join("go"), "").unwrap();
    exists(&home, "gone");
    let server = home.serve();
    becomes(&mut server.client(), pane, "ended", |life| {
        life == Some(Life::Ended(Exit::Code(7)))
    });
    // It is in the text for a person too.
    let shown = String::from_utf8(home.kea(&["project", "show", "shop"]).stdout).unwrap();
    assert!(shown.contains("sh, ended with code 7"), "{shown}");
}

fn the_programs_of_a_killed_worker_are_lost(way: Way) {
    let (home, server, pane) = with_program(way, COUNT);
    let mut client = server.client();
    let [ended, closed_later] = [(); 2].map(|()| tab(&home, "exit 3"));
    let is_ended = |life| life == Some(Life::Ended(Exit::Code(3)));
    for pane in [ended, closed_later] {
        becomes(&mut client, pane, "ended", is_ended);
    }
    let before = worker(&mut client);
    kill("-KILL", &pid(&mut client).to_string());
    becomes(&mut client, pane, "lost", |life| life == Some(Life::Lost));
    // What was known about the end of a program stays.
    assert!(is_ended(life(&mut client, ended)));
    assert!(client.state().workers.is_empty());
    // The project goes on with a new worker, and the old panes can be closed, also the one whose
    // program the new worker never had.
    let new = tab(&home, "exec sleep 1000");
    assert!(is_running(life(&mut client, new)));
    assert_ne!(worker(&mut client).id, before.id);
    for pane in [pane, closed_later] {
        let closed = home.run(&["pane", "close", &pane.to_string()]);
        assert_eq!(closed["closed"], "ended");
        assert_eq!(life(&mut client, pane), None);
    }
    drop(server);
    let server = home.serve();
    becomes(&mut server.client(), ended, "still ended", is_ended);
}

fn a_worker_without_a_project_is_an_orphan(way: Way) {
    let (home, server, pane) = with_program(way, COUNT);
    let old = worker(&mut server.client());
    server.kill();
    fs::rename(home.state_file(), home.path.join("away")).unwrap();
    let server = home.serve();
    let mut client = server.client();
    worker_becomes(&mut client, |state| {
        matches!(state, WorkerState::Orphan { .. })
    });
    let found = worker(&mut client);
    assert_eq!((&found.id, found.project), (&old.id, None));
    assert_eq!(found.others.len(), 1);
    goes_on(&home);
    // A new project can get the numbers of the old one, and still is another.
    home.run(&["project", "new", "shop"]);
    let new = tab(&home, "exec sleep 1000");
    assert_eq!(new, pane);
    assert_eq!(client.state().workers.len(), 2);
    let own = json!({"pane": format!("{pane}@{}", old.id.as_str())});
    assert_eq!(client.call("pane.end", own).unwrap_err(), Reason::OtherKea);
    assert!(is_running(life(&mut client, new)));
}

fn a_silent_worker_stops_nobody(way: Way) {
    let (home, server, pane) = with_program(way, COUNT);
    let mut client = server.client();
    let ended = tab(&home, "exit 0");
    becomes(&mut client, ended, "ended", |life| {
        matches!(life, Some(Life::Ended(_)))
    });
    let running = worker(&mut client).state;
    let worker_pid = pid(&mut client).to_string();
    kill("-STOP", &worker_pid);
    // Each command that talks to a worker, at the same time, before anybody knows that it is silent.
    let refused = |server: &Server| {
        let calls = [
            ("tab.new", json!({"project": "shop"})),
            ("pane.split", json!({"pane": pane})),
            ("pane.end", json!({"pane": pane})),
        ];
        let begin = Instant::now();
        thread::scope(|scope| {
            for (command, mut args) in calls {
                let mut client = server.client();
                if command != "pane.end" {
                    args["app"] = json!("terminal");
                }
                scope.spawn(move || {
                    let refusal = client.call(command, args).unwrap_err();
                    assert_eq!(refusal, Reason::NoAnswer, "{command}");
                });
            }
        });
        // About 5 seconds, and more on a busy machine.
        assert!(begin.elapsed() < Duration::from_secs(20));
    };
    refused(&server);
    worker_becomes(&mut client, |state| *state == WorkerState::Silent);
    refused(&server);
    // Nobody can say if something runs in it.
    let closed = home.run(&["pane", "close", &ended.to_string()]);
    assert_eq!(closed, json!({"closed": "hidden"}));
    // What needs no worker works.
    home.run(&["project", "new", "other"]);
    drop(server);
    let server = home.serve();
    let mut client = server.client();
    worker_becomes(&mut client, |state| *state == WorkerState::Silent);
    kill("-CONT", &worker_pid);
    worker_becomes(&mut client, |state| *state == running);
    // Somebody wanted the end of this one, and it happens now.
    becomes(&mut client, pane, "ended after all", |life| life.is_none());
    let state = client.state();
    assert!(all(&state).iter().all(|pane| match &pane.content {
        Content::Terminal(terminal) => terminal.state != Life::Starting,
        _ => false,
    }));
    tab(&home, "exec sleep 1000");
}

fn a_worker_of_another_kea_is_left_alone(way: Way) {
    let (home, server, pane) = with_program(way, COUNT);
    let before = life(&mut server.client(), pane);
    server.kill();
    let machine = home.folder().join("machine");
    let own = fs::read_to_string(&machine).unwrap();
    fs::write(&machine, "0123456789abcdef0123456789abcdef\n").unwrap();
    let server = home.serve();
    let mut client = server.client();
    worker_becomes(&mut client, |state| *state == WorkerState::Foreign);
    let args = json!({"pane": pane, "app": "terminal"});
    assert_eq!(
        client.call("pane.split", args).unwrap_err(),
        Reason::NoWorker
    );
    goes_on(&home);
    server.kill();
    fs::write(&machine, own).unwrap();
    let server = home.serve();
    becomes(&mut server.client(), pane, "its own again", |life| {
        life == before
    });
}

fn closing_keeps_what_runs(way: Way) {
    let (home, server, pane) = with_program(way, COUNT);
    let mut client = server.client();
    let id = pane.to_string();
    let run = |script: &str| {
        let args = ["split", &id, "--", "sh", "-c", script, &home.mark()];
        home.run(&args)["pane"].as_u64().unwrap()
    };
    let ended = run("exit 0");
    // The shell ends, and what it started goes on.
    let left = run(r#"trap "" HUP; sleep 1000 & echo > "$0started""#);
    exists(&home, "started");
    for pane in [ended, left] {
        becomes(&mut client, pane, "ended", |life| {
            matches!(life, Some(Life::Ended(_)))
        });
    }
    let tab = client.state().projects[0].tabs[0].id.0.to_string();
    let closed = home.run(&["tab", "close", &tab]);
    assert_eq!(closed["ended"], json!([ended]));
    assert_eq!(closed["hidden"], json!([pane, left]));
    goes_on(&home);
    home.run(&["pane", "show", &id]);
    assert!(is_running(life(&mut client, pane)));
    home.run(&["pane", "end", &left.to_string()]);
    assert_eq!(life(&mut client, left), None);
}

fn closing_ends_only_an_idle_shell(way: Way) {
    let home = Home::with_workers(way);
    let server = home.serve();
    let mut client = server.client();
    home.run(&["project", "new", "shop"]);
    // The startup file of the pane's folder stands for what somebody types.
    fs::write(home.path.join(".bashrc"), ". ./typed").unwrap();
    let in_front = "PROMPT_COMMAND=\"sh -c 'echo > ready; exec sleep 1000'\"";
    let loops = "echo > ready; while :; do read -t 1 x; done";
    let cases: [(&str, &str, &[&str], &str); 7] = [
        (
            "prompt",
            "PROMPT_COMMAND='echo > ready'",
            &["bash"],
            "ended",
        ),
        (
            "login",
            "PROMPT_COMMAND='echo > ready'",
            &["bash", "-i"],
            "ended",
        ),
        ("front", in_front, &["bash"], "hidden"),
        ("job", "sleep 1000 & echo > ready", &["bash"], "hidden"),
        (
            "stopped",
            "sleep 1000 & kill -STOP $!; echo > ready",
            &["bash"],
            "hidden",
        ),
        // It uses only what is in the shell, so nothing but the shell runs.
        ("script", "", &["bash", "-c", loops], "hidden"),
        (
            "other",
            "",
            &["sh", "-c", "echo > ready; exec cat"],
            "hidden",
        ),
    ];
    for (name, typed, program, closes) in cases {
        let folder = home.path.join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("typed"), typed).unwrap();
        let open = [
            "tab",
            "new",
            "shop",
            "--folder",
            folder.to_str().unwrap(),
            "--",
        ];
        let pane = home.run(&[&open[..], program].concat())["pane"]
            .as_u64()
            .unwrap();
        exists(&home, &format!("{name}/ready"));
        let closed = home.run(&["pane", "close", &pane.to_string()]);
        assert_eq!(closed, json!({"closed": closes}), "{name}");
        assert_eq!(
            life(&mut client, pane).is_none(),
            closes == "ended",
            "{name}"
        );
    }
}

fn an_orphan_can_be_ended(way: Way) {
    let (home, server, _) = with_program(way, STUBBORN);
    tab(&home, COUNT);
    exists(&home, "stubborn");
    let worker = worker(&mut server.client()).id;
    let end = ["worker", "end", worker.as_str()];
    assert_eq!(home.fails(&end).1, "in_use");
    assert_eq!(
        home.fails(&["worker", "end", "00000000"]).1,
        "no_such_worker"
    );
    server.kill();
    fs::rename(home.state_file(), home.path.join("away")).unwrap();
    let server = home.serve();
    let mut client = server.client();
    worker_becomes(&mut client, |state| {
        matches!(state, WorkerState::Orphan { .. })
    });
    let process = pid(&mut client).to_string();
    kill("-STOP", &process);
    assert_eq!(home.fails(&end).1, "no_answer");
    worker_becomes(&mut client, |state| *state == WorkerState::Silent);
    kill("-CONT", &process);
    worker_becomes(&mut client, |state| {
        matches!(state, WorkerState::Orphan { .. })
    });
    assert_eq!(home.run(&end), json!({"left": []}));
    eventually("nothing is left", || {
        client.state().workers.is_empty() && !home.folder().join("w").join(worker.as_str()).exists()
    });
    assert_eq!(processes(&home, "sh -c"), 0);
}

fn ending_a_pane_kills_after_5_seconds(way: Way) {
    let (home, server, pane) = with_program(way, STUBBORN);
    exists(&home, "stubborn");
    let begin = Instant::now();
    thread::scope(|scope| {
        // Two at the same time, and both are told when it is done.
        for _ in 0..2 {
            let mut client = server.client();
            scope.spawn(move || {
                let ended = client.call("pane.end", json!({"pane": pane})).unwrap();
                assert_eq!(ended.result["left"], json!([]));
            });
        }
        let mut client = server.client();
        becomes(&mut client, pane, "ending", |life| {
            life == Some(Life::Ending)
        });
        // The server goes on in the meantime.
        (client.call("project.new", json!({"name": "other"}))).unwrap();
        assert_eq!(life(&mut client, pane), Some(Life::Ending));
    });
    assert!(begin.elapsed() >= Duration::from_secs(5));
    assert_eq!(processes(&home, "stubborn"), 0);
    let mut client = server.client();
    assert_eq!(life(&mut client, pane), None);
    // Without a program, the worker ends, and leaves nothing.
    eventually("the worker ends", || {
        fs::read_dir(home.folder().join("w")).unwrap().count() == 0
    });
    assert!(client.state().workers.is_empty());
    // One that listens to the hang-up does not wait for the 5 seconds.
    let quick = tab(&home, "exec sleep 1000");
    let begin = Instant::now();
    home.run(&["pane", "end", &quick.to_string()]);
    assert!(begin.elapsed() < Duration::from_secs(4));
}

fn ending_a_pane_ends_all_that_it_started(way: Way) {
    // There is always one that just starts, and all ignore the hang-up. Each lives some seconds, so
    // that they are not too many for the machine.
    let script = r#"trap "" HUP
        while :; do sh -c "sleep 4; : $0" & echo > "$0started"; sleep 0.05; done"#;
    let (home, server, pane) = with_program(way, script);
    exists(&home, "started");
    assert!(processes(&home, "sleep 4") > 0);
    let mut client = server.client();
    // The worker looks for new ones again and again, which can take too long for an answer on a
    // busy machine. The end goes on then.
    let ended = client.call("pane.end", json!({"pane": pane}));
    assert!(matches!(ended, Ok(_) | Err(Reason::NoAnswer)), "{ended:?}");
    becomes(&mut client, pane, "gone", |life| life.is_none());
    // Now, and not when they would have ended by themselves.
    assert_eq!(processes(&home, "sleep 4"), 0);
}

fn ending_a_pane_wakes_a_stopped_program(way: Way) {
    let script = r#"trap 'echo > "$0heard"; exit' HUP; echo > "$0up"
        while :; do sleep 0.05; done"#;
    let (home, server, pane) = with_program(way, script);
    exists(&home, "up");
    let Some(Life::Running { pid }) = life(&mut server.client(), pane) else {
        panic!("it does not run");
    };
    kill("-STOP", &pid.to_string());
    home.run(&["pane", "end", &pane.to_string()]);
    // It could end by itself, and was not only killed after the 5 seconds.
    assert!(home.path.join("heard").exists());
}

/// A crash can only be repaired when the disk knows what was wanted.
#[test]
fn nothing_starts_or_ends_before_it_is_on_disk() {
    let script = r#"trap 'echo > "$0heard"' HUP; echo > "$0up"; while :; do sleep 0.05; done"#;
    let (home, server, pane) = with_program(Way::Session, script);
    exists(&home, "up");
    // The server writes its state here first, and nobody reads this pipe: the disk stands still.
    let new = home.folder().join("state.json.new");
    let made = Command::new("mkfifo").arg(&new).status();
    assert!(made.unwrap().success());
    let mut client = server.client();
    let script = json!(["sh", "-c", r#"echo > "$0started"; sleep 1000"#, home.mark()]);
    let start = json!({"project": "shop", "app": "terminal", "program": script});
    send(&server, "pane.end", json!({"pane": pane}));
    send(&server, "tab.new", start);
    becomes(&mut client, pane, "ending", |life| {
        life == Some(Life::Ending)
    });
    eventually("the new pane", || all(&client.state()).len() == 2);
    thread::sleep(Duration::from_secs(1));
    for file in ["heard", "started"] {
        assert!(!home.path.join(file).exists(), "{file} before it was saved");
    }
    server.kill();
    fs::remove_file(new).unwrap();
    // As if nobody had asked for either.
    let server = home.serve();
    let mut client = server.client();
    becomes(&mut client, pane, "it runs", is_running);
    assert_eq!(all(&client.state()).len(), 1);
}

/// Asks for a command, and does not wait for its answer.
fn send(server: &Server, command: &str, args: serde_json::Value) {
    use kea_protocol::client::{Ask, RequestId};
    let command = command.to_owned();
    let args = args.as_object().unwrap().clone();
    let ask = Ask::CallCommand { command, args };
    (server.client()).send(&ask.encode(&RequestId::Number(1)).unwrap());
}

fn a_server_that_is_killed_while_it_ends_a_pane_finishes_it(way: Way) {
    let (home, server, pane) = with_program(way, STUBBORN);
    exists(&home, "stubborn");
    let mut client = server.client();
    thread::scope(|scope| {
        let mut other = server.client();
        // Its connection ends with the server.
        let call = scope.spawn(move || {
            let hook =
                std::panic::AssertUnwindSafe(|| other.call("pane.end", json!({"pane": pane})));
            std::panic::catch_unwind(hook).is_err()
        });
        becomes(&mut client, pane, "ending", |life| {
            life == Some(Life::Ending)
        });
        // Only what is on disk outlives it.
        eventually("the wish is on disk", || {
            let state = fs::read_to_string(home.state_file()).unwrap();
            state.contains(r#""state":"ending""#)
        });
        kill("-KILL", &server.process.id().to_string());
        assert!(call.join().unwrap());
    });
    assert_eq!(processes(&home, "stubborn"), 1);
    drop(server);
    let server = home.serve();
    becomes(&mut server.client(), pane, "ended", |life| life.is_none());
    assert_eq!(processes(&home, "stubborn"), 0);
}

fn a_server_that_is_killed_while_it_starts_a_program_loses_none(way: Way) {
    let home = Home::with_workers(way);
    let mut server = home.serve();
    home.run(&["project", "new", "shop"]);
    // With an environment, or each new server would first read the one of the login shell.
    let env = json!([["PATH", std::env::var("PATH").unwrap()]]);
    let args =
        json!({"project": "shop", "app": "terminal", "program": ["sleep", "1000"], "env": env});
    let mut found = Vec::new();
    for round in 0..12 {
        send(&server, "tab.new", args.clone());
        // At another moment of the start each time. The first start takes the longest.
        thread::sleep(Duration::from_millis(round * round));
        server.kill();
        server = home.serve();
        let mut client = server.client();
        eventually("it is clear what became of each", || {
            let state = client.state();
            let clear = state
                .workers
                .iter()
                .all(|w| w.state != WorkerState::Connecting);
            clear
                && all(&state).iter().all(|pane| match &pane.content {
                    Content::Terminal(terminal) => {
                        matches!(terminal.state, Life::Running { .. } | Life::Lost)
                    }
                    _ => false,
                })
        });
        let state = client.state();
        // No program runs that no pane has.
        assert!(
            state.workers.iter().all(|w| w.others.is_empty()),
            "{state:?}"
        );
        assert!(state.workers.len() <= 1);
        found.push(all(&state).len());
    }
    assert!(found.is_sorted() && *found.last().unwrap() > 0, "{found:?}");
    // No worker runs that the server does not know, such as one that started too late for it.
    eventually("as many workers as the state has", || {
        processes(&home, "worker --state") == server.client().state().workers.len()
    });
    assert!(tab(&home, "exec sleep 1000") > 0);
    // Also not those of the killed servers.
    #[cfg(target_os = "macos")]
    eventually("launchd has no job of this profile", || {
        home.jobs().is_empty()
    });
}

fn a_program_knows_its_pane(way: Way) {
    let home = Home::with_workers(way);
    let kea = env!("CARGO_BIN_EXE_kea");
    let folder = home.path.join("a b");
    fs::create_dir(&folder).unwrap();
    // The shell prints the real path: on macOS, `/tmp` is a link.
    let folder = folder.canonicalize().unwrap();
    let server = home.serve();
    home.run(&[
        "project",
        "new",
        "shop",
        "--folder",
        folder.to_str().unwrap(),
    ]);
    let mut client = server.client();
    // It splits its own pane, by the short name and without a number, and starts a program there.
    let script = format!(
        r#"{kea} split --json -- sh -c 'printf "%s|" "$@" "$PWD" "$MINE" "$TMUX" "$TERM" > "$0new"; mv "$0new" "$0words"; exec sleep 1000' "$0" 'a  b' '$HOME' '%h' '--json' '' > "$0split" 2>&1
        echo "$KEA_PANE" > "$0own_"; mv "$0own_" "$0own"; exec sleep 1000"#
    );
    let mut new = home.command(kea);
    new.args([
        "tab",
        "new",
        "shop",
        "--json",
        "--",
        "sh",
        "-c",
        &script,
        &home.mark(),
    ]);
    let out = new.env("TMUX", "x").env("MINE", "x").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let first: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let first = first["pane"].as_u64().unwrap();
    exists(&home, "own");
    exists(&home, "words");
    let read = |file: &str| fs::read_to_string(home.path.join(file)).unwrap();
    let second: serde_json::Value = serde_json::from_str(&read("split")).unwrap();
    let second = second["pane"].as_u64().unwrap();
    let words = format!(
        "a  b|$HOME|%h|--json||{}|x||xterm-256color|",
        folder.display()
    );
    assert_eq!(read("words"), words);
    let ids = |client: &mut Client| -> Vec<u64> {
        let state = client.state();
        shown(&state.projects[0].tabs[0].layout)
            .iter()
            .map(|p| p.id.0)
            .collect()
    };
    assert_eq!(ids(&mut client), [first, second]);
    // A given pane wins over the own one.
    let own = read("own").trim().to_owned();
    let inside = |args: &[&str]| {
        let mut kea = home.command(kea);
        kea.env("KEA_PANE", &own).args(args).output().unwrap()
    };
    let out = inside(&["split", &second.to_string(), "--app", "empty"]);
    assert!(out.status.success(), "{out:?}");
    let third = ids(&mut client)[2];
    assert!(inside(&["split", "up", "--app", "empty"]).status.success());
    let state = client.state();
    assert!(all(&state).len() == 4 && third > second);
    // Another Kea has other panes, also with the same number.
    let other = Home::with_workers(way);
    let _other_server = other.serve();
    let mut wrong = other.command(kea);
    let out = wrong
        .env("KEA_PANE", &own)
        .args(["pane", "end"])
        .output()
        .unwrap();
    let error = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(error.contains("another Kea"), "{error}");
    // The own pane is gone: that is told, and no other is taken.
    home.run(&["pane", "end", &first.to_string()]);
    let out = inside(&["pane", "end"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(all(&client.state()).len(), 3);
}

fn a_program_that_cannot_start_leaves_no_pane(way: Way) {
    let home = Home::with_workers(way);
    let server = home.serve();
    home.run(&["project", "new", "shop"]);
    let mut client = server.client();
    let call = json!({"project": "shop", "app": "terminal", "program": ["/nope/x"]});
    assert_eq!(client.call("tab.new", call).unwrap_err(), Reason::Command);
    assert!(client.state().projects[0].tabs.is_empty());
    let args = json!({"project": "shop", "app": "empty", "program": ["sh"]});
    let refusal = client.call("tab.new", args).unwrap_err();
    assert_eq!(refusal, Reason::InvalidParams);
    // Without a program, it is the shell of the caller.
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    let out = kea
        .env("SHELL", "/bin/sh")
        .args(["tab", "new", "shop"])
        .output();
    assert!(out.unwrap().status.success());
    let state = client.state();
    let Content::Terminal(terminal) = &all(&state)[0].content else {
        panic!("{state:?}")
    };
    assert_eq!(terminal.command, std::ffi::OsString::from("/bin/sh").into());
}

fn a_worker_that_dies_at_once_is_told_at_once(way: Way) {
    let home = Home::with_workers(way);
    // A server whose own program is replaced while it runs, by one that only fails.
    let kea = home.path.join("kea");
    let mut copy = Command::new("cp");
    let copied = copy.arg(env!("CARGO_BIN_EXE_kea")).arg(&kea).status();
    assert!(copied.unwrap().success());
    let mut serve = home.command(&kea);
    serve.arg("serve");
    let server = Server::start(serve, home.socket());
    fs::remove_file(&kea).unwrap();
    std::os::unix::fs::symlink("/usr/bin/false", &kea).unwrap();
    home.run(&["project", "new", "shop"]);
    let mut client = server.client();
    let begin = Instant::now();
    let args = json!({"project": "shop", "app": "terminal", "program": ["sh"]});
    assert_eq!(client.call("tab.new", args).unwrap_err(), Reason::NoWorker);
    // Without waiting until a worker is silent. Only for launchd nobody tells that `false` is no
    // `kea`, and it has 5 seconds.
    let most = if way == Way::Launchd { 9 } else { 4 };
    assert!(begin.elapsed() < Duration::from_secs(most));
    let state = client.state();
    assert!(all(&state).is_empty() && state.workers.is_empty());
}

/// Such as after an older state file came back.
#[test]
fn a_program_without_a_pane_gets_a_hidden_one() {
    let (home, server, old) = with_program(Way::Session, COUNT);
    server.kill();
    home.change_state(|state| {
        state["projects"][0]["tabs"] = json!([]);
        state["next_id"] = json!(2);
    });
    let mut found = Vec::new();
    // The second server has it on disk, and gives no other one.
    for _ in 0..2 {
        let server = home.serve();
        let mut client = server.client();
        worker_becomes(&mut client, |state| {
            matches!(state, WorkerState::Running { .. })
        });
        let state = client.state();
        let [hidden] = &state.projects[0].hidden[..] else {
            panic!("{:?}", state.projects);
        };
        assert!(state.workers[0].others.is_empty());
        assert_ne!(hidden.pane.id.0, old, "a number is never used again");
        found.push(hidden.pane.id.0);
        assert!(is_running(life(&mut client, found[0])));
        // It is on disk with the answer.
        home.run(&["project", "rename", "1", &format!("shop{}", found.len())]);
        server.kill();
    }
    assert_eq!(found[0], found[1]);
    let server = home.serve();
    goes_on(&home);
    let pane = found[0].to_string();
    home.run(&["pane", "show", &pane]);
    home.run(&["pane", "end", &pane]);
    assert!(all(&server.client().state()).is_empty());
    assert_eq!(processes(&home, "sh -c"), 0);
    home.run(&["project", "remove", "1"]);
}

#[test]
fn a_program_gets_nothing_that_belongs_to_the_server() {
    let home = Home::with_workers(Way::Session);
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    // Of a terminal, an editor, and a service. The last two are the user's own.
    let foreign = ["VTE_VERSION", "NVIM", "LISTEN_FDS", "STATE_DIRECTORY"];
    for name in foreign.iter().chain(&["LISTEN_PORT", "MINE"]) {
        serve.env(name, "1");
    }
    serve.arg("serve");
    let server = Server::start(serve, home.socket());
    home.run(&["project", "new", "shop"]);
    let script = r#"env > "$0env_"; mv "$0env_" "$0env"; sleep 1000"#;
    let program = json!(["sh", "-c", script, home.mark()]);
    let args = json!({"project": "shop", "app": "terminal", "program": program});
    server.client().call("tab.new", args).unwrap();
    exists(&home, "env");
    let env = fs::read_to_string(home.path.join("env")).unwrap();
    let has = |name: &str| env.lines().any(|line| line == format!("{name}=1"));
    for name in foreign {
        assert!(!has(name), "{name}");
    }
    assert!(has("LISTEN_PORT") && has("MINE"));
}

/// A worker keeps what it gets for its whole life.
#[cfg(target_os = "linux")]
#[test]
fn a_worker_that_is_a_child_gets_nothing_of_the_server() {
    use std::collections::BTreeMap;
    let home = Home::with_workers(Way::Session);
    // The server itself got a file that is open.
    let mut shell = home.command("sh");
    let script = r#"exec 7> "$0-open"; exec "$0" serve"#;
    shell.args(["-c", script, &home.own_kea()]);
    let server = Server::start(shell, home.socket());
    home.run(&["project", "new", "shop"]);
    tab(&home, "exec sleep 1000");
    let worker = worker(&mut server.client());
    let WorkerState::Running { pid } = worker.state else {
        panic!("{worker:?}");
    };
    let open = |pid: u32| -> BTreeMap<u32, String> {
        let entries = fs::read_dir(format!("/proc/{pid}/fd")).unwrap();
        let entries = entries.filter_map(|entry| {
            let path = entry.unwrap().path();
            // Sockets have a number of their own in here. One can be closed by now.
            let what = fs::read_link(&path).ok()?.to_str()?.to_owned();
            Some((path.file_name()?.to_str()?.parse().ok()?, what))
        });
        entries.collect()
    };
    let (mut of_worker, of_server) = (open(pid), open(server.process.id()));
    assert!(of_server.values().any(|what| what.ends_with("kea-open")));
    let folder = home.folder().join("w").join(worker.id.as_str());
    let error = folder.join("error").to_str().unwrap().to_owned();
    let first = [0, 1, 2].map(|fd| of_worker.remove(&fd).unwrap());
    assert_eq!(
        first,
        ["/dev/null".to_owned(), "/dev/null".to_owned(), error]
    );
    for what in of_worker.values() {
        // These have no number that tells one from another.
        let is_shared = !what.starts_with("anon_inode") && of_server.values().any(|of| of == what);
        assert!(!is_shared, "{what}");
    }
    let environment = fs::read(format!("/proc/{pid}/environ")).unwrap();
    assert!(environment.is_empty());
}

/// The service manager ends all of the server's own service, and the workers are not in it.
#[cfg(target_os = "linux")]
#[test]
fn workers_outlive_the_service_of_the_server() {
    if !Way::Systemd.works() {
        return;
    }
    let home = Home::with_workers(Way::Systemd);
    let unit = format!("kea-{}-server", home.profile());
    let manager = |args: &[&str]| {
        let done = Command::new("systemctl").arg("--user").args(args).status();
        assert!(done.unwrap().success(), "{args:?}");
    };
    let mut run = home.command("systemd-run");
    run.args(["--user", "--quiet", "--collect", "--unit", &unit]);
    for name in ["HOME", "XDG_STATE_HOME", "KEA_PROFILE"] {
        run.args(["--setenv", name]);
    }
    let started = run.args([env!("CARGO_BIN_EXE_kea"), "serve"]).status();
    assert!(started.unwrap().success());
    eventually("the server", || {
        home.kea(&["server", "show"]).status.success()
    });
    home.run(&["project", "new", "shop"]);
    let pane = tab(&home, COUNT);
    goes_on(&home);
    manager(&["stop", &unit]);
    assert_eq!(home.kea(&["server", "show"]).status.code(), Some(3));
    goes_on(&home);
    let server = home.serve();
    becomes(&mut server.client(), pane, "found", is_running);
}
