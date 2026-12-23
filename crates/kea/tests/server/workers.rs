//! Programs in panes, and the workers that hold them: a real server, real workers, and real
//! programs. Each test runs with systemd and without it.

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

        mod session {
            $(#[test]
            fn $test() {
                super::$test(super::Way::Session);
            })*
        }
    };
}

both_ways! {
    programs_outlive_the_server
    a_program_that_ends_without_a_server_is_found_ended
    the_programs_of_a_killed_worker_are_lost
    a_worker_without_a_project_is_an_orphan
    a_silent_worker_stops_nobody
    a_worker_of_another_kea_is_left_alone
    closing_keeps_what_runs
    ending_a_pane_kills_after_5_seconds
    ending_a_pane_ends_all_that_it_started
    a_server_that_is_killed_while_it_ends_a_pane_finishes_it
    a_server_that_is_killed_while_it_starts_a_program_loses_none
    a_program_knows_its_pane
    a_program_that_cannot_start_leaves_no_pane
}

/// Counts in a file, for ever.
const COUNT: &str = r#"n=0; while :; do n=$((n+1)); echo $n > "$0count"; sleep 0.02; done"#;
/// A program that no hang-up ends.
const STUBBORN: &str = r#"trap "" HUP; echo > "$0stubborn"; while :; do sleep 0.05; done"#;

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

fn becomes(client: &mut Client, pane: u64, what: &str, so: impl Fn(Option<Life>) -> bool) {
    eventually(what, || so(life(client, pane)));
}

fn is_running(life: Option<Life>) -> bool {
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

fn tab(home: &Home, script: &str) -> u64 {
    let tab = home.run(&["tab", "new", "shop", "--", "sh", "-c", script, &home.mark()]);
    tab["pane"].as_u64().unwrap()
}

fn count(home: &Home) -> u64 {
    let count = fs::read_to_string(home.path.join("count"));
    count.ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0)
}

fn goes_on(home: &Home) {
    let before = count(home);
    eventually("it counts on", || count(home) > before);
}

fn exists(home: &Home, file: &str) {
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
    let ended = tab(&home, "exit 3");
    let is_ended = |life| life == Some(Life::Ended(Exit::Code(3)));
    becomes(&mut client, ended, "ended", is_ended);
    let before = worker(&mut client);
    kill("-KILL", &pid(&mut client).to_string());
    becomes(&mut client, pane, "lost", |life| life == Some(Life::Lost));
    // What was known about the end of a program stays.
    assert!(is_ended(life(&mut client, ended)));
    assert!(client.state().workers.is_empty());
    // The project goes on with a new worker, and the old pane can be closed.
    let new = tab(&home, "exec sleep 1000");
    assert!(is_running(life(&mut client, new)));
    assert_ne!(worker(&mut client).id, before.id);
    let closed = home.run(&["pane", "close", &pane.to_string()]);
    assert_eq!(closed["closed"], "ended");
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
            ("pane.close", json!({"pane": ended})),
            ("pane.end", json!({"pane": pane})),
        ];
        let begin = Instant::now();
        thread::scope(|scope| {
            for (command, mut args) in calls {
                let mut client = server.client();
                if command != "pane.close" && command != "pane.end" {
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
    let args = json!({"project": "shop", "app": "terminal", "program": ["sleep", "1000"]});
    let args = args.as_object().unwrap().clone();
    let mut found = Vec::new();
    for round in 0..12 {
        use kea_protocol::client::{Ask, RequestId};
        let command = "tab.new".to_owned();
        let args = args.clone();
        let ask = Ask::CallCommand { command, args };
        server
            .client()
            .send(&ask.encode(&RequestId::Number(1)).unwrap());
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
}

fn a_program_knows_its_pane(way: Way) {
    let home = Home::with_workers(way);
    let kea = env!("CARGO_BIN_EXE_kea");
    let folder = home.path.join("a b");
    fs::create_dir(&folder).unwrap();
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
        home.kea(&["project", "list"]).status.success()
    });
    home.run(&["project", "new", "shop"]);
    let pane = tab(&home, COUNT);
    goes_on(&home);
    manager(&["stop", &unit]);
    assert_eq!(home.kea(&["project", "list"]).status.code(), Some(3));
    goes_on(&home);
    let server = home.serve();
    becomes(&mut server.client(), pane, "found", is_running);
}
