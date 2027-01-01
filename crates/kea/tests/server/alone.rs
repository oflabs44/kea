//! A server that starts by itself, because a command needs it, and one that is stopped. These use a
//! copy of `kea` in the home of the test, so that the guard finds a server that nobody here started.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use kea_protocol::rpc::Reason;
use serde_json::{Value, json};

use crate::client::{Home, LIMIT, Way, eventually};
use crate::events::hello;
use crate::workers::{COUNT, STUBBORN, becomes, both_ways, exists, goes_on, is_running, tab};

both_ways! {
    ten_commands_at_once_get_one_server
    a_server_outlives_the_terminal_of_its_command
    a_server_that_cannot_start_says_why
    a_command_waits_for_a_server_that_somebody_else_started
    a_server_keeps_no_file_of_its_command
    a_server_has_the_folder_of_its_command
    a_stopped_server_leaves_the_programs
}

/// The home, and its own `kea`.
fn home(way: Way) -> (Home, PathBuf) {
    let home = Home::with_workers(way);
    // Not `kea`: the server makes `~/kea` for the projects, and this is the home.
    let kea = home.path.join("copy/kea");
    std::fs::create_dir(home.path.join("copy")).unwrap();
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
    let pattern = format!("^{}([a-z-]+/)?kea serve", home.mark());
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
                let out = run(
                    home,
                    kea,
                    &["project", "new", "--local", &format!("p{number}")],
                );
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
        "{kea} project new --local shop; echo > {}made; sleep 1000",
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
    let line = format!("{} project new --local shop; sleep 1000", kea.display());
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

fn a_command_waits_for_a_server_that_somebody_else_started(way: Way) {
    let (home, kea) = home(way);
    for command in ["start", "stop"] {
        assert!(run(&home, &kea, &["server", command]).status.success());
    }
    let state = fs::read(home.state_file()).unwrap();
    fs::remove_file(home.state_file()).unwrap();
    // Its server waits until somebody writes into this pipe.
    let made = Command::new("mkfifo").arg(home.state_file()).status();
    assert!(made.unwrap().success());
    let mut first = home.command(&kea);
    let mut first = first.args(["project", "list"]).spawn().unwrap();
    eventually("the server", || servers(&home) == 1);
    first.kill().unwrap();
    first.wait().unwrap();
    let out = thread::scope(|scope| {
        let second = scope.spawn(|| run(&home, &kea, &["project", "list"]));
        // Its own server gives up after half a second.
        eventually("a second server gives up", || {
            let log = fs::read_to_string(home.folder().join("server.log"));
            log.is_ok_and(|log| log.contains("already has a server"))
        });
        // More than it needs to see that.
        thread::sleep(Duration::from_secs(1));
        assert!(!second.is_finished());
        fs::write(home.state_file(), state).unwrap();
        second.join().unwrap()
    });
    assert!(out.status.success(), "{out:?}");
    assert_eq!(servers(&home), 1);
}

/// Such as the lock of the script that runs the command.
fn a_server_keeps_no_file_of_its_command(way: Way) {
    let (home, kea) = home(way);
    let path = home.path.join("lock");
    let lock = fs::File::create(&path).unwrap();
    lock.lock().unwrap();
    // The number 9 is the same open file, with its lock.
    let mut script = home.command("sh");
    script.args(["-c", r#"exec 9<&0 </dev/null; "$0" project list"#]);
    let out = script.arg(&kea).stdin(lock).output().unwrap();
    drop(script);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(servers(&home), 1);
    // A process that another test starts just now can have it for some ms.
    eventually("the lock is free", || {
        fs::File::open(&path).unwrap().try_lock().is_ok()
    });
}

/// The user's systemd can have variables that the command does not have. This sees it only where it
/// has this one.
fn a_server_has_the_folder_of_its_command(way: Way) {
    let (home, kea) = home(way);
    let mut start = home.command(&kea);
    start.env_remove("XDG_STATE_HOME");
    let out = start.args(["server", "start"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let folder = format!(".local/state/kea-{}/socket", home.profile());
    assert!(home.path.join(folder).exists());
}

/// A server that is just ending, at two moments.
#[test]
fn a_server_that_closes_the_connection_is_no_server() {
    let (home, kea) = home(Way::Session);
    fs::create_dir_all(home.folder()).unwrap();
    let mut private = Command::new("chmod");
    let private = private.arg("700").arg(home.folder()).status();
    assert!(private.unwrap().success());
    let meets = |greets: bool, args: &[&str]| {
        let _ = fs::remove_file(home.socket());
        let listener = UnixListener::bind(home.socket()).unwrap();
        thread::scope(|scope| {
            let command = scope.spawn(|| run(&home, &kea, args));
            let (mut stream, _) = listener.accept().unwrap();
            // First, so that the command meets no other end.
            drop(listener);
            if greets {
                kea_protocol::frame::read(&mut stream, &mut Vec::new()).unwrap();
                stream.write_all(&hello()).unwrap();
                // The request is there, and nobody reads more of it.
                stream.read_exact(&mut [0]).unwrap();
            }
            drop(stream);
            command.join().unwrap()
        })
    };
    for greets in [false, true] {
        let stop = meets(greets, &["server", "stop"]);
        let error = String::from_utf8(stop.stderr).unwrap();
        assert_eq!(stop.status.code(), Some(3), "{error}");
        assert!(error.contains("no server runs"), "{error}");
        let list = meets(greets, &["project", "list"]);
        assert!(list.status.success(), "{list:?}");
        home.run(&["server", "stop"]);
    }
}

/// The command line knows the commands of the server that it would start.
#[test]
fn only_a_good_command_starts_a_server() {
    let (home, kea) = home(Way::Session);
    for (args, named) in [
        (&["help"][..], "'help'"),
        (&["nonsense"], "'nonsense'"),
        (&["pane", "nonsense"], "kea pane split <pane>"),
        (&["project", "new"], "<name> is missing"),
        (&["project", "list", "--nope"], "'--nope'"),
    ] {
        let out = run(&home, &kea, args);
        let error = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {error}");
        assert!(error.contains(named), "{args:?}: {error}");
    }
    for (args, has) in [
        (&["--help"][..], "kea pane split <pane>"),
        (&["pane", "--help"], "kea pane split <pane>"),
        (&["split", "--help"], "Usage: kea pane split <pane>"),
        (&["server", "show", "--help"], "Usage: kea server show"),
        (&["--help", "--json"], r#""name":"pane.split""#),
    ] {
        let out = run(&home, &kea, args);
        let help = String::from_utf8(out.stdout).unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{args:?}");
        assert!(help.contains(has), "{args:?}: {help}");
    }
    assert_eq!(servers(&home), 0);
    assert!(!home.folder().exists(), "they make no folder");
    assert!(run(&home, &kea, &["project", "list"]).status.success());
    assert_eq!(servers(&home), 1);
}

#[test]
fn a_wrong_word_after_server_starts_none() {
    let home = Home::new();
    for args in [
        &["server"][..],
        &["server", "restart"],
        &["server.restart"],
        &["server", "start", "now"],
        &["server.show", "now"],
    ] {
        let (code, reason, why) = home.fails(args);
        assert_eq!((code, reason.as_str()), (2, "usage"), "{args:?}: {why}");
        assert!(why.contains("show|start|stop"), "{why}");
    }
    assert!(!home.folder().exists());
}

fn a_stopped_server_leaves_the_programs(way: Way) {
    let (home, kea) = home(way);
    let started = run(&home, &kea, &["server", "start"]);
    assert!(started.status.success(), "{started:?}");
    home.run(&["project", "new", "--local", "shop"]);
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
        home.run(&["project", "new", "--local", name]);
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
    with_login(Home::with_workers(Way::Session), startup)
}

fn with_login(home: Home, startup: &str) -> Home {
    fs::write(home.path.join(".bash_profile"), startup).unwrap();
    home
}

/// By hand, in a shell that has a variable of its own.
fn serve(home: &Home) -> crate::client::Server {
    serve_within(home, 5000)
}

/// The first read has so many milliseconds, a later one 6 times that. The pauses are 1 and 6 times.
fn serve_within(home: &Home, limit: u32) -> crate::client::Server {
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    serve.env("KEA_LOGIN_LIMIT", limit.to_string());
    serve.arg("serve").env("SHELL", "/bin/bash").env("OWN", "1");
    crate::client::Server::start(serve, home.socket())
}

/// Whether it began with the few variables that the server takes from the shell that ran it.
fn begins_with_the_few(home: &Home, env: &str) -> bool {
    let has = |line: &str| env.lines().any(|has| has == line);
    has(&format!("HOME={}", home.path.display())) && !has("OWN=1")
}

/// Starts two programs at the same time, and gives the environments that they have.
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
fn a_program_gets_the_environment_of_the_login_shell() {
    // It prints, it asks a question that nobody answers, and it leaves a daemon with its output.
    let home = home_with_login(
        "echo A=1; read -r x; read -r y < /dev/tty; echo >> ~/reads; sleep 30 &\n\
         export SECRET='two\nlines-xyzzy' PATH=\"/mine:$PATH\"\n",
    );
    let server = serve(&home);
    home.run(&["project", "new", "--local", "shop"]);
    for env in environments(&home, &server) {
        assert!(env.contains("SECRET=two\nlines-xyzzy\n"), "{env}");
        let own = home.folder().join("bin");
        let path = format!("\nPATH={}:/mine:", own.display());
        assert!(env.contains(&path), "{env}");
        assert!(begins_with_the_few(&home, &env), "{env}");
        assert!(!env.lines().any(|line| line == "A=1"), "{env}");
    }
    assert_eq!(shown(&home)["environment"], "login");
    let reads = fs::read_to_string(home.path.join("reads")).unwrap();
    assert_eq!(reads.lines().count(), 1, "two at once read it once");
    assert!(
        !fs::read_to_string(home.state_file())
            .unwrap()
            .contains("xyzzy")
    );
    assert!(!home.run(&["project", "list"]).to_string().contains("xyzzy"));
}

/// Of the one who asks, a program gets only what is given on purpose.
#[test]
fn a_program_gets_a_variable_of_its_caller_only_by_name() {
    let home = home_with_login("export FROM=login BOTH=login\n");
    let server = serve(&home);
    home.run(&["project", "new", "--local", "shop"]);
    let asks = |file: &str, args: &[&str]| {
        let script = format!(r#"env > "$0{file}_"; mv "$0{file}_" "$0{file}"; sleep 1000"#);
        let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
        kea.env("GIVEN", "xyzzy").env("OTHER", "7262");
        kea.args(args)
            .args(["--", "sh", "-c", &script, &home.mark()]);
        kea.output().unwrap()
    };
    let new = ["tab", "new", "shop"];
    let split = ["split", "3"];
    // A conversation of Claude Code stays in its pane, unless the person wants it otherwise.
    let otherwise = ["--env=CLAUDE_CODE_DISABLE_AGENT_VIEW=0"];
    for (file, command, own, stays) in [
        ("new", &new[..], &[][..], "1"),
        ("split", &split[..], &otherwise[..], "0"),
    ] {
        let given = [
            "--env=SET=a=b",
            "--env",
            "GIVEN",
            "--env",
            "BOTH=first",
            "--env",
            "BOTH=last",
        ];
        // These belong to the pane, and silence would let the caller believe that they arrived.
        for (theirs, name) in [
            ("KEA_PANE=9@00000000", "KEA_PANE"),
            ("TERM=dumb", "TERM"),
            (
                "CLAUDE_CODE_FORCE_TERMINAL_IMAGES=0",
                "CLAUDE_CODE_FORCE_TERMINAL_IMAGES",
            ),
            ("TMUX=xyzzy", "TMUX"),
            ("KEA_ONE=1", "KEA_ONE"),
        ] {
            let out = home.kea(&[command, &["--env", theirs][..]].concat());
            let error = String::from_utf8(out.stderr).unwrap();
            assert_eq!(out.status.code(), Some(1), "{error}");
            assert!(
                error.contains(&format!("`{name}`")) && !error.contains("xyzzy"),
                "{error}"
            );
        }
        let out = asks(file, &[command, &given, own].concat());
        assert!(out.status.success(), "{out:?}");
        exists(&home, file);
        let env = fs::read_to_string(home.path.join(file)).unwrap();
        let all = |name: &str| -> Vec<&str> {
            let lines = env.lines().filter_map(|line| line.split_once('='));
            (lines
                .filter(|(has, _)| *has == name)
                .map(|(_, value)| value))
            .collect()
        };
        assert_eq!(all("FROM"), ["login"]);
        assert_eq!(all("SET"), ["a=b"]);
        assert_eq!(all("GIVEN"), ["xyzzy"]);
        assert_eq!(all("BOTH"), ["last"]);
        assert_eq!(all("TERM"), ["xterm-256color"]);
        assert_eq!(all("CLAUDE_CODE_FORCE_TERMINAL_IMAGES"), ["1"]);
        assert_eq!(all("CLAUDE_CODE_DISABLE_AGENT_VIEW"), [stays]);
        assert!(all("OTHER").is_empty() && all("TMUX").is_empty(), "{env}");
        assert_eq!(all("KEA_PANE").len(), 1);
    }
    // A name as bytes is the same name.
    let args = json!({
        "project": "shop", "app": "terminal", "env": [[b"TMUX", "x"]],
        "program": ["sh", "-c", "sleep 1000", home.mark()],
    });
    assert!(server.client().call("tab.new", args).is_err());

    let before = home.run(&["project", "list"]).to_string();
    for (wrong, why) in [
        ("--env=NOT_THERE", "'NOT_THERE', which is not set here"),
        ("--env==xyzzy", "needs a name"),
    ] {
        let out = asks("wrong", &[&new[..], &[wrong]].concat());
        let error = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(2), "{error}");
        assert!(error.contains(why) && !error.contains("xyzzy"), "{error}");
    }
    let empty = ["--app", "empty", "--env", "A=xyzzy", "--json"];
    let out = home.kea(&[&new[..], &empty].concat());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.contains("no `env`") && !error.contains("xyzzy"));
    assert_eq!(home.run(&["project", "list"]).to_string(), before);
    let saved = fs::read_to_string(home.state_file()).unwrap();
    assert!(!before.contains("xyzzy") && !saved.contains("xyzzy"));
}

#[test]
fn the_login_environment_is_read_when_the_server_starts() {
    let home = home_with_login("until [ -e ~/go ]; do sleep 0.02; done; export MINE=1\n");
    let server = serve(&home);
    home.run(&["project", "new", "--local", "shop"]);
    assert_eq!(shown(&home)["environment"], "not_read");
    // A program that comes too early waits for it.
    thread::scope(|scope| {
        let early = scope.spawn(|| environments(&home, &server));
        thread::sleep(Duration::from_millis(300));
        assert!(!early.is_finished());
        fs::write(home.path.join("go"), "").unwrap();
        for env in early.join().unwrap() {
            assert!(env.lines().any(|line| line == "MINE=1"), "{env}");
        }
    });
    server.kill();
    // Nobody asks for a program here.
    let _server = serve(&home);
    eventually("it is read", || shown(&home)["environment"] == "login");
}

/// Writes its process, for [`is_gone`].
const SAY: &str = "echo $$ > ~/shell_; mv ~/shell_ ~/shell; ";

/// Whether the login shell of a test that says its process runs no more.
fn is_gone(home: &Home) -> bool {
    let shell = fs::read_to_string(home.path.join("shell")).unwrap();
    let mut look = Command::new("ps");
    let out = look.args(["-o", "stat=", "-p", shell.trim()]).output();
    let state = String::from_utf8(out.unwrap().stdout).unwrap();
    // One that ended and that nobody collected yet is a `Z`.
    state.trim().is_empty() || state.starts_with('Z')
}

#[test]
fn a_login_shell_that_hangs_costs_a_program_5_seconds_once() {
    let hangs = "export SECRET=xyzzy; while :; do sleep 0.1; done";
    let home = home_with_login(&format!("{SAY}{hangs}"));
    let begin = Instant::now();
    let server = serve(&home);
    home.run(&["project", "new", "--local", "shop"]);
    for env in environments(&home, &server) {
        assert!(begins_with_the_few(&home, &env), "{env}");
        assert!(!env.contains("xyzzy"), "{env}");
    }
    assert!(begin.elapsed() >= Duration::from_secs(4), "it was read");
    eventually("the shell is gone", || is_gone(&home));
    let shown = shown(&home);
    assert_eq!(shown["environment"], "own");
    let why = shown["why"].as_str().unwrap();
    assert!(
        why.contains("5 seconds") && why.contains("Kea tries again"),
        "{why}"
    );
    assert!(!shown.to_string().contains("xyzzy"));
    let begin = Instant::now();
    environments(&home, &server);
    assert!(
        begin.elapsed() < Duration::from_secs(4),
        "nobody waits for a later read"
    );
}

/// Starts a program that writes its environment, and gives that and the notices of the answer.
fn opens(home: &Home, server: &crate::client::Server, file: &str) -> (String, Vec<String>) {
    let script = format!(r#"env > "$0{file}_"; mv "$0{file}_" "$0{file}"; sleep 1000"#);
    let program = json!(["sh", "-c", script, home.mark()]);
    let args = json!({"project": "shop", "app": "terminal", "program": program});
    let called = server.client().call("tab.new", args).unwrap();
    exists(home, file);
    let env = fs::read_to_string(home.path.join(file)).unwrap();
    let about_login = |notice: &String| notice.contains("login environment");
    (
        env,
        called.notices.into_iter().filter(about_login).collect(),
    )
}

#[test]
fn a_login_environment_that_could_not_be_read_is_read_again() {
    let hangs = "while :; do sleep 0.1; done";
    let waits = "until [ -e ~/go ]; do sleep 0.02; done";
    let home = home_with_login(&format!(
        "export SECRET=xyzzy; mkdir ~/first 2>/dev/null && {hangs}; {SAY}{waits}; export MINE=1\n"
    ));
    let server = serve_within(&home, 2000);
    home.run(&["project", "new", "--local", "shop"]);
    let is_short = |(env, notices): (String, Vec<String>)| {
        assert!(begins_with_the_few(&home, &env), "{env}");
        assert!(!env.contains("MINE=1") && !env.contains("xyzzy"), "{env}");
        assert_eq!(notices.len(), 1, "{notices:?}");
        let told = &notices[0];
        assert!(told.contains("2 seconds") && told.contains("Kea tries again"));
        assert!(!told.contains("xyzzy"));
    };
    is_short(opens(&home, &server, "one"));
    // The second read runs now, until this test lets it go on.
    exists(&home, "shell");
    is_short(opens(&home, &server, "two"));
    assert!(!is_gone(&home), "the program did not wait for the read");
    assert_eq!(shown(&home)["environment"], "own");
    fs::write(home.path.join("go"), "").unwrap();
    eventually("it is read", || shown(&home)["environment"] == "login");
    let (env, notices) = opens(&home, &server, "three");
    assert!(env.lines().any(|line| line == "MINE=1"), "{env}");
    assert_eq!(notices, [""; 0]);
    eventually("the shell is gone", || is_gone(&home));
}

#[test]
fn a_login_shell_that_always_hangs_is_tried_seldom() {
    let home = home_with_login("trap '' HUP TERM; : > ~/read.$$; while :; do sleep 0.1; done");
    let server = serve_within(&home, 500);
    home.run(&["project", "new", "--local", "shop"]);
    let reads = || {
        let files = fs::read_dir(&home.path).unwrap().map(Result::unwrap);
        let mut reads: Vec<_> = files
            .filter_map(|file| {
                let shell = file.file_name().to_str()?.strip_prefix("read.")?.to_owned();
                Some((file.metadata().unwrap().modified().unwrap(), shell))
            })
            .collect();
        reads.sort();
        reads
    };
    let mut client = server.client();
    let args = json!({"project": "shop", "app": "terminal", "program": ["true"]});
    let fails_after = |limit: &str| {
        let why = format!("took more than {limit} seconds");
        eventually(&why, || {
            let shown = shown(&home);
            shown["why"].as_str().is_some_and(|is| is.contains(&why))
        });
    };
    // Its end can come before the shell of a busy machine says that it runs. So that one does not count.
    fails_after("0.5");
    let first = reads().len();
    let mut reads_again = |count: usize| {
        for _ in 0..5 {
            client.call("tab.new", args.clone()).unwrap();
        }
        eventually("a later read", || reads().len() == first + count);
    };
    reads_again(1);
    fails_after("18");
    reads_again(2);
    let reads = reads().split_off(first);
    // Its limit of 18 seconds and the pause of 3. A shell can take a moment to say that it runs.
    let between = reads[1].0.duration_since(reads[0].0).unwrap();
    assert!(between > Duration::from_secs(19), "{between:?}");
    let runs = |shell: &str| {
        let out = Command::new("ps")
            .args(["-o", "stat=", "-p", shell])
            .output();
        let state = String::from_utf8(out.unwrap().stdout).unwrap();
        !state.trim().is_empty() && !state.starts_with('Z')
    };
    assert!(!runs(&reads[0].1) && runs(&reads[1].1));
}

#[test]
fn a_later_login_shell_dies_with_its_server() {
    let stubborn = "trap '' HUP TERM; while :; do :; done";
    thread::scope(|scope| {
        for killed in [true, false] {
            scope.spawn(move || {
                let first = "mkdir ~/first 2>/dev/null && exit";
                let home = home_with_login(&format!("{first}; {SAY}{stubborn}"));
                let server = serve_within(&home, 2000);
                home.run(&["project", "new", "--local", "shop"]);
                environments(&home, &server);
                exists(&home, "shell");
                assert!(!is_gone(&home));
                match killed {
                    true => server.kill(),
                    false => drop(home.run(&["server", "stop"])),
                }
                eventually("the shell is gone", || is_gone(&home));
            });
        }
    });
}

#[test]
fn a_login_shell_dies_with_its_server() {
    let home = home_with_login(&format!("{SAY}trap '' HUP TERM; while :; do :; done"));
    let server = serve(&home);
    exists(&home, "shell");
    // It ignores this, and what watches it must too.
    let shell = fs::read_to_string(home.path.join("shell")).unwrap();
    let mut kill = Command::new("sh");
    kill.args(["-c", &format!("kill -s TERM -- -{}", shell.trim())]);
    assert!(kill.status().unwrap().success());
    assert!(!is_gone(&home));
    server.kill();
    eventually("the shell is gone", || is_gone(&home));
}

/// It printed its environment, so nobody waits for it any more. What it started stays.
#[test]
fn a_login_shell_that_hangs_at_its_end_is_ended() {
    let daemon = r#"until [ -e "$0go" ]; do sleep 0.02; done; echo > "$0stays""#;
    let ends = "trap 'while :; do sleep 0.1; done' EXIT";
    let home = home_with_login(&format!("{SAY}sh -c '{daemon}' ~/ & {ends}"));
    let server = serve(&home);
    home.run(&["project", "new", "--local", "shop"]);
    environments(&home, &server);
    assert_eq!(shown(&home)["environment"], "login");
    eventually("the shell is gone", || is_gone(&home));
    fs::write(home.path.join("go"), "").unwrap();
    exists(&home, "stays");
}

/// Each case: what a startup file does, and why its environment is not taken, if it is not.
#[test]
fn an_environment_is_whole_or_not_taken() {
    let cases = [
        // More than the system lets a program have, so nothing can print it.
        (
            "H=$(head -c 120000 /dev/zero | tr '\\0' h); for i in $(seq 40); do export H$i=$H; done",
            Some("without its environment"),
        ),
        ("unset PATH; PATH=/usr/bin; export -n PATH", Some("no PATH")),
        // It prints what the login shell does, also on the output.
        ("set -x; exec 2>&1", None),
        ("echo __KEA_LOGIN_BEGIN__; echo EVIL=1", None),
    ];
    thread::scope(|scope| {
        for (startup, why) in cases {
            scope.spawn(move || {
                let home = home_with_login(&format!("export MINE=1; {startup}\n"));
                let server = serve(&home);
                home.run(&["project", "new", "--local", "shop"]);
                let [env, _] = environments(&home, &server);
                let has = |line: &str| env.lines().any(|has| has == line);
                assert!(begins_with_the_few(&home, &env), "{startup}: {env}");
                assert!(!has("EVIL=1"), "{startup}: {env}");
                assert_eq!(has("MINE=1"), why.is_none(), "{startup}: {env}");
                let shown = shown(&home);
                match why {
                    None => assert_eq!(shown["environment"], "login", "{startup}: {shown}"),
                    Some(why) => {
                        let said = shown["why"].as_str().unwrap_or_default();
                        assert!(said.contains(why), "{startup}: {shown}");
                    }
                }
            });
        }
    });
}

#[test]
fn a_startup_file_that_prints_much_stops_nobody() {
    let waits = "until [ -e ~/go ]; do sleep 0.02; done";
    let much = "head -c 7500000 /dev/zero | tr '\\0' x";
    let home = with_login(Home::alone(Way::Session), &format!("{waits}; {much}\n"));
    let server = serve(&home);
    home.run(&["project", "new", "--local", "shop"]);
    fs::write(home.path.join("go"), "").unwrap();
    let slowest = thread::scope(|scope| {
        let read = scope.spawn(|| environments(&home, &server));
        let mut client = server.client();
        let mut slowest = Duration::ZERO;
        while !read.is_finished() {
            let begin = Instant::now();
            client.state();
            slowest = slowest.max(begin.elapsed());
        }
        slowest
    });
    assert_eq!(shown(&home)["environment"], "login");
    // It was more than 7 seconds when all of the output was searched again each time.
    assert!(slowest < Duration::from_secs(2), "{slowest:?}");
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
    home.run(&["project", "new", "--local", "shop"]);
    let new = || {
        let out = home.kea(&["tab", "new", "shop", "--", "sleep", "1000"]);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stderr).unwrap()
    };
    assert!(new().contains("loginctl enable-linger"));
    assert_eq!(new(), "");
}
