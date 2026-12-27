//! What an agent does alone: it splits its pane, runs a program, types, waits for the end, and reads
//! the screen and the exit code.

use std::fs;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::client::{Home, eventually};
use crate::screens::{capture, home, screen, shows, signal};
use crate::workers::tab;

const KEA: &str = env!("CARGO_BIN_EXE_kea");

/// What a script wrote, that says with `done` when it is ready.
fn read(home: &Home, file: &str) -> String {
    eventually("the script is done", || home.path.join("done").exists());
    fs::read_to_string(home.path.join(file)).unwrap()
}

fn code(out: &Output) -> i32 {
    out.status.code().unwrap()
}

#[test]
fn an_agent_runs_a_program_alone() {
    let (home, _server) = home();
    // Nobody tells it a number. The program needs a line of input.
    let script = format!(
        r#"pane=$({KEA} split --json -- sh -c 'printf "name? "; read name; echo "hello $name"; exit 7' | tr -cd 0-9)
        {{
            until {KEA} capture $pane | grep -q name; do sleep 0.05; done
            {KEA} pane send $pane "Ada L." --enter
            {KEA} wait $pane --timeout 20s; echo "code $?"
            {KEA} capture $pane
        }} > "$0out" 2>&1; : > "$0done"; sleep 1000"#
    );
    tab(&home, &script);
    let wanted = "ended with code 7\ncode 7\nname? Ada L.\nhello Ada L.\n";
    assert_eq!(read(&home, "out"), wanted);
}

#[test]
fn a_command_in_a_pane_takes_its_own() {
    let (home, _server) = home();
    let script = format!(
        r#"stty -echo; echo "this one"
        {{
            {KEA} pane send "one two"; {KEA} pane press enter; read line; echo "$line"
            {KEA} pane send "5 apples" --enter; read line; echo "$line"
            {KEA} wait --timeout 0.2; echo "code $?"
            {KEA} capture
        }} > "$0out" 2>&1
        {KEA} attach 2>> "$0out"; echo "code $?" >> "$0out"; : > "$0done"; sleep 1000"#
    );
    let own = tab(&home, &script);
    let out = read(&home, "out");
    let lines: Vec<_> = out.lines().collect();
    let [first, second, why, over, seen, refused, last] = lines[..] else {
        panic!("{out}");
    };
    assert_eq!([first, second, seen], ["one two", "5 apples", "this one"]);
    assert!(why.contains("still runs") && over == "code 124", "{out}");
    assert!(refused.contains("itself") && last == "code 125", "{out}");
    // A given pane wins, and outside there is none.
    let other = tab(&home, "exec cat");
    let inside = |pane: &str| {
        let mut kea = home.command(KEA);
        kea.env("KEA_PANE", pane)
            .args(["pane", "send", &other.to_string(), "for the other"]);
        kea.output().unwrap()
    };
    assert!(inside(&format!("{own}@00000000")).status.success());
    shows(&home, other, "for the other");
    for args in [
        &["pane", "send", "x"][..],
        &["pane", "press", "enter"],
        &["wait"],
        &["capture"],
    ] {
        let out = home.kea(args);
        let error = String::from_utf8(out.stderr.clone()).unwrap();
        assert!(error.contains("is not a pane of Kea"), "{args:?}: {error}");
        let wanted = if args == ["wait"] { 125 } else { 2 };
        assert_eq!(code(&out), wanted, "{args:?}");
    }
}

/// It says in bytes what it gets, after it set these modes.
fn hears(home: &Home, name: &str, modes: &str) -> u64 {
    let script = format!(
        r#"stty raw -echo; printf '{modes}ready'; exec perl -e '$| = 1; while (sysread(STDIN, my $b, 4096)) {{ open(my $f, ">>", $ARGV[0]); print $f $b }}' "$0{name}""#
    );
    let pane = tab(home, &script);
    shows(home, pane, "ready");
    pane
}

#[test]
fn text_and_keys_come_as_the_program_wants_them() {
    let (home, _server) = home();
    let heard = |name: &str, wanted: &str| {
        let path = home.path.join(name);
        let read = || fs::read_to_string(&path).unwrap_or_default();
        eventually("all input", || read().len() >= wanted.len());
        assert_eq!(read(), wanted, "{name}");
    };
    let both = |pane: u64| {
        let pane = pane.to_string();
        home.run(&["pane", "send", &pane, "a\nb\u{1b}[201~", "--enter"]);
        home.run(&["pane", "press", &pane, "up", "ctrl+c", "shift+tab", "q"]);
        home.run(&["pane", "send", &pane, "--", "--enter"]);
    };
    both(hears(&home, "plain", ""));
    heard("plain", "a\rb [201~\r\x1b[A\x03\x1b[Zq--enter");
    both(hears(&home, "modes", r"\033[?2004h\033[?1h"));
    let wanted = "\x1b[200~a\nb [201~\x1b[201~\r\x1bOA\x03\x1b[Zq\x1b[200~--enter\x1b[201~";
    heard("modes", wanted);
}

#[test]
fn dropped_files_come_as_one_paste_of_quoted_paths_or_not_at_all() {
    let (home, _server) = home();
    let pane = hears(&home, "drops", r"\033[?2004h").to_string();
    let file = |name: &str| {
        let path = home.path.join(name).to_str().unwrap().to_owned();
        fs::write(&path, "x").unwrap();
        path
    };
    let (image, other) = (file("it's an image.png"), file("b.txt"));
    let missing = format!("{image}.gone");
    let odd = file("a\nb");
    for (bad, says) in [
        (&missing, "image.png.gone is not there"),
        (&odd, "ab has a character"),
    ] {
        let (code, reason, why) = home.fails(&["pane", "drop", &pane, &image, bad]);
        assert_eq!((code, &*reason), (1, "invalid_params"));
        assert!(why.contains(says), "{why}");
    }
    assert_eq!(home.fails(&["pane", "drop", &pane]).1, "usage");
    home.run(&["pane", "drop", &pane, &image, &other]);
    let folder = home.path.display();
    let wanted = format!("\x1b[200~{folder}/it\\'s\\ an\\ image.png {folder}/b.txt\x1b[201~");
    let read = || fs::read_to_string(home.path.join("drops")).unwrap_or_default();
    eventually("the paths", || read().len() >= wanted.len());
    assert_eq!(read(), wanted);
    let empty = home.call(&["tab", "new", "shop"])["pane"].to_string();
    assert_eq!(
        home.fails(&["pane", "drop", &empty, &image]).1,
        "no_terminal"
    );
}

/// More than one argument can have.
#[test]
fn a_long_text_comes_from_the_standard_input() {
    let (home, _server) = home();
    let pane = hears(&home, "long", "").to_string();
    let send = |text: &[u8]| {
        fs::write(home.path.join("text"), text).unwrap();
        let mut kea = home.command(KEA);
        kea.args(["pane", "send", &pane, "-", "--enter"]);
        kea.stdin(fs::File::open(home.path.join("text")).unwrap());
        kea.output().unwrap()
    };
    let text = "0123456789".repeat(20_000);
    let out = send(format!("{text}\n").as_bytes());
    assert_eq!(code(&out), 0, "{out:?}");
    let heard = || fs::read_to_string(home.path.join("long")).unwrap_or_default();
    eventually("all of it", || heard().len() > text.len());
    assert!(heard() == format!("{text}\r"));
    let out = send(b"\xff");
    assert!(String::from_utf8_lossy(&out.stderr).contains("not UTF-8"));
    // Too long is refused, and not cut.
    assert_eq!(code(&send(&vec![b'x'; 2 << 20])), 1);
}

#[test]
fn what_cannot_be_typed_is_refused() {
    let (home, _server) = home();
    let pane = tab(&home, "exec cat").to_string();
    let (code, reason, why) = home.fails(&["pane", "press", &pane, "enter", "C-c"]);
    assert_eq!((code, &*reason), (1, "invalid_params"));
    assert!(why.contains("such as ctrl+c"), "{why}");
    assert_eq!(home.fails(&["pane", "press", &pane]).1, "usage");
    let empty = home.call(&["tab", "new", "shop"])["pane"].to_string();
    assert_eq!(home.fails(&["pane", "send", &empty, "x"]).1, "no_terminal");
    // A program that does not read: nothing of what has no room arrives, and that is said.
    let deaf = tab(&home, "stty raw -echo; echo ready; exec sleep 1000");
    shows(&home, deaf, "ready");
    crate::streams::block_on(async {
        let connection = crate::streams::open(&home).await;
        let send = |text: &str| {
            let args = json!({"pane": deaf, "text": text});
            let args = args.as_object().unwrap().clone();
            connection.call("pane.send".to_owned(), args)
        };
        let text = "x".repeat(100_000);
        // How much fits differs, because the system takes some too. The one that goes over the
        // limit arrives whole. Only the one behind it is refused.
        let refused = loop {
            let (big, behind) = tokio::join!(send(&text), send("y"));
            assert!(big.is_ok(), "it arrived");
            if let Err(refused) = behind {
                break refused.to_string();
            }
        };
        assert!(refused.contains("does not read"), "{refused}");
    });
    // One that ended.
    let ended = tab(&home, "exit 3").to_string();
    home.kea(&["wait", &ended]);
    assert_eq!(home.fails(&["pane", "send", &ended, "x"]).1, "ended");
}

#[test]
fn a_wait_ends_as_the_program_did() {
    let (home, _server) = home();
    let go = home.path.join("go");
    let waits = |end: &str| {
        tab(
            &home,
            &format!(r#"until [ -e "$0go" ]; do sleep 0.01; done; {end}"#),
        )
    };
    let cases = [
        (waits("exit 0"), 0, "ended with code 0\n"),
        (waits("exit 9"), 9, "ended with code 9\n"),
        (waits("kill -KILL $$"), 137, "ended by signal 9\n"),
    ];
    let wait = |pane: u64| {
        let mut kea = home.command(KEA);
        kea.args(["wait", &pane.to_string()]);
        kea.stdout(Stdio::piped()).spawn().unwrap()
    };
    let running = cases.map(|(pane, ..)| wait(pane));
    let pane = cases[1].0.to_string();
    let begin = Instant::now();
    let (code_, reason, _) = home.fails(&["wait", &pane, "--timeout", "0.3"]);
    assert_eq!((code_, &*reason), (124, "time_limit"));
    assert!(begin.elapsed() >= Duration::from_millis(300));
    fs::write(go, "").unwrap();
    for (waiting, (pane, wanted, text)) in running.into_iter().zip(cases) {
        let out = waiting.wait_with_output().unwrap();
        assert_eq!(
            (code(&out), &*String::from_utf8_lossy(&out.stdout)),
            (wanted, text)
        );
        // It has ended now, and the answer is the same, also with a time limit.
        let out = home.kea(&["wait", &pane.to_string(), "--timeout", "0", "--json"]);
        assert_eq!(code(&out), wanted, "{out:?}");
    }
    let out = home.kea(&["wait", &pane, "--json"]);
    assert_eq!(out.stdout, b"{\"exit\":{\"code\":9}}\n");
    for time in ["1x", "-1", "", "s", "inf", "1e3"] {
        let (code, reason, _) = home.fails(&["wait", &pane, "--timeout", time]);
        assert_eq!((code, &*reason), (125, "invalid_params"), "{time:?}");
    }
}

#[test]
fn a_wait_hears_of_an_end_that_takes_the_pane_with_it() {
    let (home, server) = home();
    let wait = |pane: u64| {
        let mut kea = home.command(KEA);
        kea.args(["wait", &pane.to_string(), "--json"]);
        let kea = kea.stdout(Stdio::piped()).stderr(Stdio::piped());
        let waiting = kea.spawn().unwrap();
        // Until the server has it. Too early would only make the test easier.
        thread::sleep(Duration::from_millis(300));
        waiting
    };
    let pane = tab(&home, "exec sleep 1000");
    let waiting = wait(pane);
    home.run(&["pane", "end", &pane.to_string()]);
    let out = waiting.wait_with_output().unwrap();
    assert_eq!(
        (code(&out), &out.stdout[..]),
        (129, &b"{\"exit\":{\"signal\":1}}\n"[..])
    );
    assert_eq!(home.fails(&["wait", &pane.to_string()]).0, 125);

    // Nobody sees how these end.
    let pane = tab(&home, "exec sleep 1000");
    let waiting = wait(pane);
    let worker = home.run(&["worker", "list"])["workers"][0].clone();
    let pid = worker["state"]["running"]["pid"]
        .as_u64()
        .expect("a process");
    signal(&pid.to_string(), "-KILL");
    let out = waiting.wait_with_output().unwrap();
    assert_eq!(code(&out), 125, "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("no_worker"));

    let pane = tab(&home, "exec sleep 1000");
    let waiting = wait(pane);
    server.kill();
    assert_eq!(code(&waiting.wait_with_output().unwrap()), 125);
}

/// Waits do not keep other commands of the same client waiting, and one client can have many.
#[test]
fn many_wait_for_one_program() {
    let (home, server) = home();
    let pane = tab(&home, r#"until [ -e "$0go" ]; do sleep 0.01; done; exit 5"#);
    let processes: Vec<_> = (0..10)
        .map(|_| {
            let mut kea: Command = home.command(KEA);
            kea.args(["wait", &pane.to_string()]);
            kea.stdout(Stdio::null()).spawn().unwrap()
        })
        .collect();
    crate::streams::block_on(async {
        let connection = crate::streams::open(&home).await;
        let args = || json!({"pane": pane}).as_object().unwrap().clone();
        let mut waits = tokio::task::JoinSet::new();
        for _ in 0..100 {
            let (connection, args) = (connection.clone(), args());
            waits.spawn(async move { connection.call("pane.wait".to_owned(), args).await });
        }
        // Behind them all.
        let captured = connection.call("pane.capture".to_owned(), args()).await;
        assert!(captured.is_ok() && waits.try_join_next().is_none());
        fs::write(home.path.join("go"), "").unwrap();
        while let Some(called) = waits.join_next().await {
            let result = called.unwrap().unwrap().result;
            assert_eq!(result["exit"], json!({"code": 5}));
        }
    });
    for mut process in processes {
        assert_eq!(process.wait().unwrap().code(), Some(5));
    }
    assert!(screen(&home, pane).is_empty() && capture(&home, pane, &[]).is_object());
    drop(server);
}
