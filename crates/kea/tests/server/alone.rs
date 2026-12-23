//! A server that starts by itself, because a command needs it, and one that is stopped. These use a
//! copy of `kea` in the home of the test, so that the guard finds a server that nobody here started.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use kea_protocol::rpc::Reason;
use serde_json::{Value, json};

use crate::client::{Home, LIMIT, Way, eventually};
use crate::workers::{COUNT, STUBBORN, becomes, both_ways, exists, goes_on, is_running, tab};

both_ways! {
    ten_commands_at_once_get_one_server
    a_server_outlives_the_terminal_of_its_command
    a_server_that_cannot_start_says_why
    a_stopped_server_leaves_the_programs
}

/// The home, and its own `kea`.
fn home(way: Way) -> (Home, PathBuf) {
    let home = Home::with_workers(way);
    let kea = home.path.join("kea");
    // Not here: a process that another test starts just then would hold the open file, and the
    // system does not run a file that somebody can write to.
    let mut copy = Command::new("cp");
    let copied = copy.arg(env!("CARGO_BIN_EXE_kea")).arg(&kea).status();
    assert!(copied.unwrap().success());
    (home, kea)
}

fn run(home: &Home, kea: &PathBuf, args: &[&str]) -> Output {
    home.command(kea).args(args).output().unwrap()
}

fn shown(home: &Home) -> Value {
    home.run(&["server", "show"])
}

/// The processes that are a server of this home.
fn servers(home: &Home) -> usize {
    let mut look = Command::new("pgrep");
    let pattern = format!("^{}kea serve", home.mark());
    let out = look.args(["-f", &pattern]).output().unwrap();
    out.stdout.iter().filter(|byte| **byte == b'\n').count()
}

fn ten_commands_at_once_get_one_server(way: Way) {
    let (home, kea) = home(way);
    // Only looking at it, or ending it, starts none.
    for args in [&["server", "show"][..], &["server", "stop"], &["events"]] {
        let out = run(&home, &kea, args);
        let error = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(3), "{args:?}: {error}");
        assert!(error.contains("kea server start --profile"), "{error}");
    }
    assert!(!home.folder().exists(), "they make no folder");
    thread::scope(|scope| {
        for number in 0..10 {
            let (home, kea) = (&home, &kea);
            scope.spawn(move || {
                let out = run(home, kea, &["project", "new", &format!("p{number}")]);
                assert!(out.status.success(), "{out:?}");
            });
        }
    });
    let projects = home.run(&["project", "list"]);
    assert_eq!(projects["projects"].as_array().unwrap().len(), 10);
    assert_eq!(servers(&home), 1);
    let begun = match way {
        Way::Systemd => "systemd",
        Way::Launchd => "launchd",
        Way::Session => "session",
    };
    assert_eq!(shown(&home)["begun"], begun);
    assert_eq!(home.run(&["server", "start"]), json!({"started": false}));
}

fn a_server_outlives_the_terminal_of_its_command(way: Way) {
    let (home, kea) = home(way);
    let kea = kea.to_str().unwrap();
    let line = format!(
        "{kea} project new shop; echo > {}made; sleep 1000",
        home.mark()
    );
    // A real terminal, whose shell leads the session.
    let mut terminal = home.command("script");
    match cfg!(target_os = "macos") {
        true => terminal.args(["-q", "/dev/null", "sh", "-c", &line]),
        false => terminal.args(["-q", "-c", &line, "/dev/null"]),
    };
    let mut terminal = terminal.stdout(Stdio::null()).spawn().unwrap();
    exists(&home, "made");
    let before = shown(&home)["process"].clone();
    terminal.kill().unwrap();
    terminal.wait().unwrap();
    let marked = format!("sh -c {kea} project new");
    eventually("the terminal is closed", || {
        let look = Command::new("pgrep").args(["-f", &marked]).output();
        look.unwrap().stdout.is_empty()
    });
    assert_eq!(shown(&home)["process"], before);
}

/// As when a terminal's own scope is stopped with all that is in it.
#[cfg(target_os = "linux")]
#[test]
fn a_server_outlives_the_scope_of_its_command() {
    if !Way::Systemd.works() {
        return;
    }
    let (home, kea) = home(Way::Systemd);
    let scope = format!("kea-{}-terminal.scope", home.profile());
    let line = format!("{} project new shop; sleep 1000", kea.display());
    let mut terminal = home.command("systemd-run");
    terminal.args([
        "--user",
        "--quiet",
        "--scope",
        "--collect",
        "--unit",
        &scope,
    ]);
    let mut terminal = terminal
        .args(["sh", "-c", &line])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    eventually("the server", || {
        home.kea(&["server", "show"]).status.success()
    });
    let before = shown(&home)["process"].clone();
    let mut stop = Command::new("systemctl");
    assert!(
        stop.args(["--user", "stop", &scope])
            .status()
            .unwrap()
            .success()
    );
    terminal.wait().unwrap();
    assert_eq!(shown(&home)["process"], before);
}

fn a_server_that_cannot_start_says_why(way: Way) {
    let (home, kea) = home(way);
    fs::create_dir_all(home.folder()).unwrap();
    let fails = |named: &str| {
        let begin = Instant::now();
        let out = run(&home, &kea, &["project", "list"]);
        let error = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(3), "{error}");
        assert!(error.contains(named), "{error}");
        begin.elapsed()
    };
    let mode = |mode: &str| {
        let changed = Command::new("chmod").arg(mode).arg(home.folder()).status();
        assert!(changed.unwrap().success());
    };
    mode("755");
    fails("only you can open");
    mode("700");
    fs::write(home.state_file(), "{").unwrap();
    // It ends, so nobody waits for the limit.
    assert!(fails("it is broken") < Duration::from_secs(9));
    fails("server.log");
    // It stands still: nobody writes into this pipe.
    fs::remove_file(home.state_file()).unwrap();
    let made = Command::new("mkfifo").arg(home.state_file()).status();
    assert!(made.unwrap().success());
    assert!(fails("does not listen after 10 seconds") < LIMIT / 2);
    // It still waits, and gets what it can read now.
    fs::write(home.state_file(), "{").unwrap();
    eventually("it ends", || servers(&home) == 0);
    fs::remove_file(home.state_file()).unwrap();
    // The ones before are not in the way.
    let out = run(&home, &kea, &["project", "list"]);
    assert!(out.status.success(), "{out:?}");
}

fn a_stopped_server_leaves_the_programs(way: Way) {
    let (home, kea) = home(way);
    let started = run(&home, &kea, &["server", "start"]);
    assert!(started.status.success(), "{started:?}");
    home.run(&["project", "new", "shop"]);
    let (counts, stubborn) = (tab(&home, COUNT), tab(&home, STUBBORN));
    exists(&home, "stubborn");
    goes_on(&home);
    let first = shown(&home)["process"].clone();
    // Somebody waits for an end that takes 5 seconds.
    let waits = home
        .command(&kea)
        .args(["pane", "end", &stubborn.to_string(), "--json"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    eventually("the wish is on disk", || {
        fs::read_to_string(home.state_file()).is_ok_and(|state| state.contains("\"ending\""))
    });
    assert_eq!(home.run(&["server", "stop"]), json!({}));
    let told: Value = serde_json::from_slice(&waits.wait_with_output().unwrap().stderr).unwrap();
    assert_eq!(told["error"]["reason"], json!(Reason::Stopped));
    // Nobody can reach it from the moment of the answer.
    assert_eq!(home.fails(&["server", "show"]).0, 3);
    goes_on(&home);
    let next = run(&home, &kea, &["project", "list"]);
    assert!(next.status.success(), "{next:?}");
    assert_ne!(shown(&home)["process"], first);
    let mut client = home.client();
    becomes(&mut client, counts, "found", is_running);
    becomes(&mut client, stubborn, "ended after all", |life| {
        life.is_none()
    });
}

// ---- launchd ----

/// What the job of launchd does, which works on each system.
#[test]
fn a_job_starts_its_program_and_ends() {
    let home = Home::with_workers(Way::Session);
    let (job, errors) = (home.path.join("job.plist"), home.path.join("error"));
    let start = |program: &str, args: &[&str]| {
        fs::write(&job, "a job").unwrap();
        // One that an older process can still have open.
        fs::write(&errors, "old").unwrap();
        let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
        kea.arg("start-job").args([&job, &errors]);
        let out = kea.arg(program).args(args).env("KEA_JOB_MINE", "a b");
        // This would wait for a program that has the output too.
        let out = out.output().unwrap();
        let left = fs::read(&job).unwrap();
        assert!(left.is_empty(), "this tells that it is done");
        out.status.success()
    };
    let locked = || fs::File::open(&errors).unwrap().try_lock().is_err();

    let script = r#"env > "$0env_"; echo $$ > "$0pid"; mv "$0env_" "$0env"; exec sleep 1000"#;
    assert!(start("/bin/sh", &["-c", script, &home.mark()]));
    exists(&home, "env");
    let env = fs::read_to_string(home.path.join("env")).unwrap();
    assert!(env.lines().any(|line| line == "MINE=a b"), "{env}");
    assert!(!env.contains("HOME=") && !env.contains("KEA_"), "{env}");
    let pid = fs::read_to_string(home.path.join("pid")).unwrap();
    let mut look = Command::new("ps");
    let group = look.args(["-o", "pgid=", "-p", pid.trim()]).output();
    let group = String::from_utf8(group.unwrap().stdout).unwrap();
    assert_eq!(group.trim(), pid.trim(), "it leads a group of its own");
    assert!(locked(), "this tells that it runs");
    assert!(
        Command::new("kill")
            .arg(pid.trim())
            .status()
            .unwrap()
            .success()
    );
    eventually("it is over", || !locked());

    assert!(!start("/no/such/program", &[]));
    let said = fs::read_to_string(&errors).unwrap();
    assert!(said.contains("cannot run /no/such/program"), "{said}");
    assert!(!locked());
}

/// macOS can end the whole group (its "coalition") of an app that is quit. This is the alarm when
/// a new macOS no longer gives a job of launchd a group of its own.
#[cfg(target_os = "macos")]
#[test]
fn the_server_and_each_worker_have_a_group_of_their_own() {
    use std::io::Write;

    use kea_protocol::state::WorkerState;

    fn group(pid: u32) -> u64 {
        // `PROC_PIDCOALITIONINFO`, which `libc` does not have.
        let (flavor, mut found) = (20, [0_u64; 5]);
        let size = size_of_val(&found) as libc::c_int;
        let place = found.as_mut_ptr().cast();
        #[expect(unsafe_code, reason = "the standard library cannot ask this")]
        // SAFETY: It writes at most `size` bytes to `found`, which lives until the call is done.
        let got = unsafe { libc::proc_pidinfo(pid as libc::c_int, flavor, 0, place, size) };
        assert_eq!(got, size, "{pid}: {}", std::io::Error::last_os_error());
        found[0]
    }
    if !Way::Launchd.works() {
        return;
    }
    let (home, kea) = home(Way::Launchd);
    fs::write(home.path.join(".bash_profile"), "export FROM_LOGIN=1\n").unwrap();
    let mut start = home.command(&kea);
    start.args(["server", "start"]).env("SHELL", "/bin/bash");
    let out = start.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let server = shown(&home);
    assert_eq!(
        (&server["begun"], &server["workers"]),
        (&json!("launchd"), &json!("launchd"))
    );
    let server = server["process"].as_str().unwrap().parse().unwrap();

    let mut client = home.client();
    let mut panes = Vec::new();
    for name in ["one", "two"] {
        home.run(&["project", "new", name]);
        let script = r#"env > "$0$1_"; echo $$ > "$0$1pid"; mv "$0$1_" "$0$1"; exec sleep 1000"#;
        // Without an environment, so it gets the one of the login shell.
        let program = json!(["sh", "-c", script, home.mark(), name]);
        let args = json!({"project": name, "app": "terminal", "program": program});
        panes.push(client.get("tab.new", args, "pane"));
        exists(&home, name);
        let env = fs::read_to_string(home.path.join(name)).unwrap();
        assert!(env.contains("FROM_LOGIN=1"), "{env}");
        assert!(!env.contains("KEA_JOB_") && !env.contains("XPC_"), "{env}");
    }
    let workers = client.state().workers;
    let workers = workers.iter().map(|worker| match worker.state {
        WorkerState::Running { pid } => pid,
        _ => panic!("{worker:?}"),
    });
    let of_workers: Vec<_> = workers.map(group).collect();
    let (of_test, of_server) = (group(std::process::id()), group(server));
    let said = format!("groups: this test {of_test}, server {of_server}, workers {of_workers:?}");
    // Not `println!`, which the test harness keeps to itself. On a line of its own.
    let line = format!("\n{said}\n");
    std::io::stderr().write_all(line.as_bytes()).unwrap();
    for name in ["one", "two"] {
        let pid = fs::read_to_string(home.path.join(format!("{name}pid"))).unwrap();
        let of_program = group(pid.trim().parse().unwrap());
        assert!(
            of_workers.contains(&of_program),
            "a program is with its worker, and not in {of_program}. {said}"
        );
    }
    let mut groups = [&of_workers[..], &[of_test, of_server]].concat();
    groups.sort_unstable();
    groups.dedup();
    assert_eq!(groups.len(), 4, "two are equal. {said}");

    let nothing_is_left = || {
        assert_eq!(home.jobs(), [""; 0]);
        let files = fs::read_dir(home.folder().join("jobs")).unwrap();
        assert_eq!(files.count(), 0);
    };
    nothing_is_left();
    for pane in panes {
        home.run(&["pane", "end", &pane.to_string()]);
    }
    eventually("the workers end", || client.state().workers.is_empty());
    home.run(&["server", "stop"]);
    nothing_is_left();
}

// ---- The login environment ----

/// A home whose login shell reads this file.
fn home_with_login(startup: &str) -> Home {
    let home = Home::with_workers(Way::Session);
    fs::write(home.path.join(".bash_profile"), startup).unwrap();
    home
}

fn serve(home: &Home) -> crate::client::Server {
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    serve.arg("serve").env("SHELL", "/bin/bash").env("OWN", "1");
    crate::client::Server::start(serve, home.socket())
}

/// Starts programs that come without an environment, at the same time, and gives what they have.
fn environments(home: &Home, server: &crate::client::Server) -> [String; 2] {
    let files = ["one", "two"];
    thread::scope(|scope| {
        for file in files {
            let mut client = server.client();
            let script = format!(r#"env > "$0{file}_"; mv "$0{file}_" "$0{file}"; sleep 1000"#);
            let program = json!(["sh", "-c", script, home.mark()]);
            let args = json!({"project": "shop", "app": "terminal", "program": program});
            scope.spawn(move || client.call("tab.new", args).unwrap());
        }
    });
    files.map(|file| {
        exists(home, file);
        fs::read_to_string(home.path.join(file)).unwrap()
    })
}

#[test]
fn a_program_without_an_environment_gets_the_one_of_the_login_shell() {
    // It prints, it asks a question that nobody answers, and it leaves a daemon with its output.
    let home = home_with_login(
        "echo A=1; read -r x; read -r y < /dev/tty; echo >> ~/reads; sleep 30 &\n\
         export SECRET='two\nlines-7261' PATH=\"/mine:$PATH\"\n",
    );
    let server = serve(&home);
    home.run(&["project", "new", "shop"]);
    assert_eq!(shown(&home)["environment"], "not_read");
    for env in environments(&home, &server) {
        assert!(env.contains("SECRET=two\nlines-7261\n"), "{env}");
        assert!(
            env.contains("PATH=/mine:") && env.contains("OWN=1"),
            "{env}"
        );
        assert!(!env.lines().any(|line| line == "A=1"), "{env}");
    }
    assert_eq!(shown(&home)["environment"], "login");
    let reads = fs::read_to_string(home.path.join("reads")).unwrap();
    assert_eq!(reads.lines().count(), 1, "two at once read it once");
    assert!(
        !fs::read_to_string(home.state_file())
            .unwrap()
            .contains("7261")
    );
    assert!(!home.run(&["project", "list"]).to_string().contains("7261"));
}

#[test]
fn a_login_shell_that_hangs_costs_5_seconds_once() {
    let home = home_with_login("export SECRET=7261; echo > ~/begun; while :; do sleep 0.1; done");
    let server = serve(&home);
    home.run(&["project", "new", "shop"]);
    let begin = Instant::now();
    for env in environments(&home, &server) {
        assert!(env.contains("OWN=1") && !env.contains("7261"), "{env}");
    }
    assert!(begin.elapsed() >= Duration::from_secs(4), "it was read");
    assert!(home.path.join("begun").exists());
    let shown = shown(&home);
    assert_eq!(shown["environment"], "own");
    assert!(
        shown["why"].as_str().unwrap().contains("5 seconds"),
        "{shown}"
    );
    assert!(!shown.to_string().contains("7261"));
    let begin = Instant::now();
    environments(&home, &server);
    assert!(
        begin.elapsed() < Duration::from_secs(4),
        "it was not read again"
    );
}

// ---- Lingering ----

#[cfg(target_os = "linux")]
#[test]
fn a_logout_that_ends_the_programs_is_told_once() {
    if !Way::Systemd.works() {
        return;
    }
    let home = Home::with_workers(Way::Systemd);
    let bin = home.path.join("bin");
    fs::create_dir(&bin).unwrap();
    let mut says_no = home.command("sh");
    says_no.args([
        "-c",
        "printf '#!/bin/sh\necho no\n' > bin/loginctl; chmod 700 bin/loginctl",
    ]);
    assert!(says_no.status().unwrap().success());
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    serve.arg("serve").env("PATH", path);
    let _server = crate::client::Server::start(serve, home.socket());
    assert_eq!(shown(&home)["lingering"], "off");
    home.run(&["project", "new", "shop"]);
    let new = || {
        let out = home.kea(&["tab", "new", "shop", "--", "sleep", "1000"]);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stderr).unwrap()
    };
    assert!(new().contains("loginctl enable-linger"));
    assert_eq!(new(), "");
}
