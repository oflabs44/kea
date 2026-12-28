//! What a server that dies leaves to the next one: pictures of the screens, and the steps after a
//! crash of the terminal library. Nobody knows output that crashes it, so a variable names some.

use std::fs;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use kea_client::{PaneId, PaneName};
use serde_json::{Value, json};
use tokio::time::sleep as pause;

use crate::client::{Home, LIMIT, Server, Way, eventually};
use crate::screens::{capture, screen, shows, signal, texts, with_project};
use crate::streams::{open, size};
use crate::workers::{goes_on, tab};

const ABORTS: &str = "KEA_TEST_SCREEN_ABORTS";

/// A server that dies in this way when the library is to read `BOOM`. The system need not keep an
/// image of each crash.
fn trapped(home: &Home, variable: &str) -> Server {
    let kea = home.path.join("own-kea/kea");
    if !kea.exists() {
        home.own_kea();
    }
    let mut shell = home.command("sh");
    shell.args(["-c", r#"ulimit -c 0; exec "$0" serve"#]);
    shell.arg(kea).env(variable, "BOOM");
    Server::start(shell, home.socket())
}

/// Waits until the server has ended itself. No command may run meanwhile: it would start another.
fn crashes(mut server: Server) {
    let mut status = None;
    eventually("the server ends itself", || {
        status = server.process.try_wait().unwrap();
        status.is_some()
    });
    assert_eq!(status.unwrap().signal(), Some(libc::SIGABRT));
}

fn home() -> (Home, Server) {
    with_project(Home::with_workers(Way::Session).that_syncs())
}

/// No other test runs meanwhile.
fn home_alone() -> (Home, Server) {
    with_project(Home::alone(Way::Session).that_syncs())
}

/// Brings back a screen that is off. Nobody knows the modes that its program set.
fn bring_back(home: &Home, pane: u64) {
    let out = home.kea(&["pane", "reset", &pane.to_string()]);
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(
        out.status.success() && said.contains("must be started again"),
        "{said}"
    );
}

/// What the state says of the screen of a pane. Nothing: it is on.
fn state_of(home: &Home, pane: u64) -> Value {
    fn find(all: &Value, pane: u64) -> Option<&Value> {
        if all["id"] == json!(pane) && all["content"].is_object() {
            return Some(&all["content"]["terminal"]["screen"]);
        }
        match all {
            Value::Array(parts) => parts.iter().find_map(|part| find(part, pane)),
            Value::Object(parts) => parts.values().find_map(|part| find(part, pane)),
            _ => None,
        }
    }
    let shown = home.run(&["project", "show", "shop"]);
    find(&shown, pane).unwrap().clone()
}

fn go(home: &Home, name: &str) {
    fs::write(home.path.join(name), "").unwrap();
}

#[test]
fn output_that_crashes_the_server_costs_only_its_own_screen() {
    let (home, first) = home();
    first.kill();
    let server = trapped(&home, ABORTS);
    home.run(&[
        "project",
        "new",
        "--local",
        "other",
        "--folder",
        &home.mark(),
    ]);
    let script = r#"(n=0; while :; do n=$((n+1)); echo $n > "$0new"; mv "$0new" "$0count"; sleep 0.02; done) &
        echo before
        for n in 1 2 3; do
            until [ -e "$0go$n" ]; do sleep 0.02; done
            [ $n = 3 ] || printf 'BOOM\r\n'; echo "after $n"
        done; sleep 1000"#;
    let bad = tab(&home, script);
    let quiet = tab(&home, "echo 'quiet 漢字'; sleep 1000");
    let far = [
        "tab",
        "new",
        "other",
        "--",
        "sh",
        "-c",
        "echo far; sleep 1000",
        &home.mark(),
    ];
    let far = home.run(&far)["pane"].as_u64().unwrap();
    let others_are_right = || {
        goes_on(&home);
        // A new server may not have read them yet.
        shows(&home, quiet, "quiet 漢字");
        shows(&home, far, "far");
        assert_eq!(screen(&home, quiet), ["quiet 漢字"]);
        assert_eq!(screen(&home, far), ["far"]);
        for pane in [quiet, far] {
            assert_eq!(capture(&home, pane, &[])["lost"], json!(false));
        }
    };
    shows(&home, bad, "before");
    others_are_right();

    // The first death: the next server reads everything again, and dies again.
    go(&home, "go1");
    crashes(server);
    goes_on(&home);
    crashes(trapped(&home, ABORTS));
    goes_on(&home);

    // The second: it skips the output until now.
    let server = trapped(&home, ABORTS);
    let found = capture(&home, bad, &[]);
    assert_eq!(
        (texts(&found["screen"]), &found["lost"]),
        (vec![], &json!(true))
    );
    others_are_right();
    eventually("the output is behind it", || {
        state_of(&home, bad)["recovered"].is_object()
    });
    // So a server that reads everything lives, and the count stays.
    server.kill();
    let server = trapped(&home, ABORTS);
    assert_eq!(screen(&home, bad), Vec::<String>::new());
    others_are_right();

    // The third: the screen is off, also for the servers after it.
    go(&home, "go2");
    crashes(server);
    trapped(&home, ABORTS).kill();
    let server = trapped(&home, ABORTS);
    assert_eq!(state_of(&home, bad), json!("off"));
    let (_, reason, why) = home.fails(&["capture", &bad.to_string()]);
    let cure = format!("kea pane reset {bad}");
    assert!(reason == "no_screen" && why.contains(&cure), "{why}");
    let shown = home.kea(&["project", "show", "shop"]);
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(shown.contains("sh, running, screen off"), "{shown}");
    others_are_right();

    bring_back(&home, bad);
    assert_eq!(screen(&home, bad), Vec::<String>::new());
    // What comes right after a reset can be left out.
    sleep(Duration::from_millis(500));
    go(&home, "go3");
    shows(&home, bad, "after 3");
    eventually("the count is gone", || state_of(&home, bad).is_null());
    server.kill();
    let _server = trapped(&home, ABORTS);
    assert_eq!(screen(&home, bad), ["after 3"]);
    others_are_right();
}

#[test]
fn a_library_that_never_comes_back_ends_the_server() {
    let (home, first) = home();
    first.kill();
    let server = trapped(&home, "KEA_TEST_SCREEN_HANGS");
    let pane = tab(&home, "echo BOOM; sleep 1000");
    crashes(server);
    let _server = home.serve();
    assert_eq!(screen(&home, pane), ["BOOM"]);
    assert!(state_of(&home, pane)["once"].is_object());
}

/// As when the machine sleeps. It stands still for longer than one call may take.
#[test]
fn a_server_that_stands_still_does_not_end() {
    let (home, mut server) = home();
    let flood = tab(&home, "exec yes flood");
    shows(&home, flood, "flood");
    let process = server.process.id().to_string();
    signal(&process, "-STOP");
    sleep(Duration::from_secs(11));
    signal(&process, "-CONT");
    // The watch looks four times in this time.
    sleep(Duration::from_secs(1));
    assert!(server.process.try_wait().unwrap().is_none());
    shows(&home, flood, "flood");
}

/// Nobody can tell such a kill from a crash, so it counts. Then a person must find the way back.
#[test]
fn a_healthy_screen_comes_back_after_three_kills_in_a_flood() {
    let (home, mut server) = home_alone();
    let flood = tab(&home, "exec cat /dev/urandom");
    let quiet = tab(&home, "echo quiet; sleep 1000");
    shows(&home, quiet, "quiet");
    for pause in [310, 170, 230] {
        sleep(Duration::from_millis(pause));
        server.kill();
        server = home.serve();
    }
    assert_eq!(screen(&home, quiet), ["quiet"]);
    if state_of(&home, flood) == json!("off") {
        let why = home.fails(&["capture", &flood.to_string()]).2;
        let cure = why.split("kea ").last().unwrap().split(' ');
        let out = home.kea(&cure.collect::<Vec<_>>());
        assert!(out.status.success(), "{out:?}");
    }
    eventually("it is there", || !screen(&home, flood).is_empty());
}

/// The library is nearly always at work here, also when somebody stops the server.
#[test]
fn a_server_that_somebody_stops_did_not_crash() {
    let (home, mut server) = home_alone();
    let flood = tab(&home, "exec cat /dev/urandom");
    for _ in 0..4 {
        sleep(Duration::from_millis(300));
        home.run(&["server", "stop"]);
        assert!(server.process.wait().unwrap().success());
        server = home.serve();
        assert_eq!(state_of(&home, flood), Value::Null);
    }
}

/// More than the worker keeps, so without a picture, some would be lost.
const MUCH: &str = "seq 3000000";

#[test]
fn a_screen_from_a_picture_is_the_same_as_before() {
    let (home, server) = home_alone();
    // Colours, wide characters, a scroll region, and then the same on the alternate screen.
    let draw = r"\033]2;a title\007\033[H\033[2J\033[31mtop 漢字\033[0m\033[2;1Ha\033[3;1Hb\033[4;1Hc\033[5;1Hbelow\033[2;4r\033[4;2H";
    let wait = r#"until [ -e "$0go" ]; do sleep 0.02; done; printf '\nnew'; sleep 1000"#;
    let normal = tab(&home, &format!("{MUCH}; printf '{draw}'; {wait}"));
    let full = tab(
        &home,
        &format!("{MUCH}; printf '\\033[?1049h{draw}'; {wait}"),
    );
    // A line that was too long, and whose second row was erased.
    let erased =
        r"printf '\033[H\033[2J'; printf 'x%.0s' $(seq 85); printf '\033[2K\r\nnext\r\nbelow'";
    let erased = tab(&home, &format!("{MUCH}; {erased}; sleep 1000"));
    let long = ["--lines", "20000"];
    let all = [normal, full, erased];
    for pane in all {
        shows(&home, pane, "below");
    }
    // Each has a picture after a second.
    sleep(Duration::from_secs(2));
    let before = all.map(|pane| capture(&home, pane, &long));
    assert_eq!(before[1]["alternate"], json!(true));
    server.kill();
    let _server = home.serve();
    for (pane, before) in all.into_iter().zip(before) {
        let after = capture(&home, pane, &long);
        assert!(
            after == before,
            "{:?}\n{:?}",
            after["screen"],
            before["screen"]
        );
        assert_eq!(after["lost"], json!(false));
        assert!(texts(&after["lines"]).len() > 9000);
    }
    go(&home, "go");
    for pane in [normal, full] {
        shows(&home, pane, "new");
        // Only the region moved.
        let rows = ["top 漢字", "b", "c", "new", "below"];
        assert_eq!(screen(&home, pane), rows);
    }
}

/// The worker still has a picture and much output from before. Nothing of it may come back.
#[test]
fn a_reset_screen_has_only_what_comes_after_it() {
    let (home, server) = home();
    let script = format!(
        r#"for n in 1 2 3; do until [ -e "$0go$n" ]; do sleep 0.02; done
            [ $n = 3 ] || {MUCH}; echo "end $n"; echo > "$0done$n"; done; sleep 1000"#
    );
    let pane = tab(&home, &script);
    go(&home, "go1");
    shows(&home, pane, "end 1");
    sleep(Duration::from_secs(2));
    server.kill();
    home.change_state(|state| {
        let content = &mut state["projects"][0]["tabs"][0]["layout"]["pane"]["content"];
        content["terminal"]["screen"] = json!("off");
    });
    let server = home.serve();
    assert_eq!(home.fails(&["capture", &pane.to_string()]).1, "no_screen");
    // Nobody reads this, and the program does not wait.
    go(&home, "go2");
    eventually("it wrote", || home.path.join("done2").exists());
    let empty = || {
        let found = capture(&home, pane, &["--lines", "100"]);
        found["lines"] == json!([]) && texts(&found["screen"]).is_empty()
    };
    bring_back(&home, pane);
    assert!(empty());
    sleep(Duration::from_millis(500));
    assert!(empty());
    // No picture of the empty screen is there yet, so the state knows it.
    server.kill();
    let server = home.serve();
    assert!(empty());
    eventually("the worker has it", || state_of(&home, pane).is_null());
    server.kill();
    let _server = home.serve();
    assert!(empty());
    go(&home, "go3");
    shows(&home, pane, "end 3");
    assert_eq!(screen(&home, pane), ["end 3"]);
}

/// The likely case: the program prints the same bad output again. The next server has the screen off,
/// or the worker just got a picture of the empty one before the crash.
#[test]
fn a_crash_after_a_reset_brings_nothing_back() {
    // In the second one, the worker also has a picture from before.
    for before in ["echo OLD", &format!("{MUCH}; echo OLD")] {
        let (home, first) = home();
        first.kill();
        let server = trapped(&home, ABORTS);
        let wait = r#"until [ -e "$0go" ]; do sleep 0.02; done; echo BOOM; sleep 1000"#;
        let pane = tab(&home, &format!("{before}; {wait}"));
        shows(&home, pane, "OLD");
        sleep(Duration::from_millis(1500));
        home.run(&["pane", "reset", &pane.to_string()]);
        assert_eq!(screen(&home, pane), Vec::<String>::new());
        go(&home, "go");
        crashes(server);
        let server = home.serve();
        let pane_text = pane.to_string();
        let out = home.kea(&["capture", &pane_text, "--lines", "20000", "--json"]);
        let found = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        assert!(!found.contains("OLD") && !found.contains("2999999"));
        match state_of(&home, pane) == json!("off") {
            true => bring_back(&home, pane),
            false => assert_eq!(screen(&home, pane), ["BOOM"]),
        }
        server.kill();
    }
}

/// Else a server that dies in between reads the old output again. The program asks where its cursor
/// is, because `capture` waits for the disk too.
#[test]
fn a_reset_is_on_disk_before_the_screen_is_new() {
    let (home, _server) = home();
    let script = r#"stty raw -echo; printf 'old\r\n'
        for n in 1 2; do until [ -e "$0go$n" ]; do sleep 0.02; done
            printf '\033[6n'; dd bs=1 count=6 2> "$0error" > "$0at$n"; echo > "$0told$n"; done"#;
    let pane = tab(&home, script);
    shows(&home, pane, "old");
    let cursor = |n: u32| {
        go(&home, &format!("go{n}"));
        eventually("the answer", || home.path.join(format!("told{n}")).exists());
        fs::read_to_string(home.path.join(format!("at{n}"))).unwrap()
    };
    let (new, pipe) = home.stop_disk();
    let mut reset = home.command(env!("CARGO_BIN_EXE_kea"));
    let mut reset = reset
        .args(["pane", "reset", &pane.to_string()])
        .spawn()
        .unwrap();
    sleep(Duration::from_millis(500));
    assert_eq!(cursor(1), "\x1b[2;1R");
    fs::remove_file(new).unwrap();
    drop(pipe);
    assert!(reset.wait().unwrap().success());
    // What comes right after a reset can be left out.
    sleep(Duration::from_millis(500));
    assert_eq!(cursor(2), "\x1b[1;1R");
}

#[test]
fn a_crash_that_the_disk_cannot_count_switches_the_screen_off() {
    let (home, first) = home();
    first.kill();
    let server = trapped(&home, ABORTS);
    let wait = r#"until [ -e "$0go" ]; do sleep 0.02; done"#;
    let pane = tab(&home, &format!("{wait}; echo BOOM; sleep 1000"));
    go(&home, "go");
    crashes(server);
    let refuses = home.folder().join("state.json.new");
    fs::create_dir(&refuses).unwrap();
    // Without the trap: it would live, but nobody knows that.
    let server = home.serve();
    assert_eq!(home.fails(&["capture", &pane.to_string()]).1, "no_screen");
    fs::remove_dir(&refuses).unwrap();
    // It tries again after 5 seconds.
    eventually("it is on disk", || {
        let saved = fs::read_to_string(home.state_file()).unwrap();
        saved.contains(r#""screen":"off""#)
    });
    server.kill();
    let _server = home.serve();
    assert_eq!(home.fails(&["capture", &pane.to_string()]).1, "no_screen");
    bring_back(&home, pane);
    assert_eq!(screen(&home, pane), Vec::<String>::new());
}

/// As Neovim does, which then no longer listens to the signal.
#[test]
fn a_program_that_hears_sizes_by_a_mode_still_does_after_a_reset() {
    let (home, _server) = home();
    let script = r#"stty raw -echo; exec perl -e '$| = 1; print "\e[?2048hready\r\n";
        while (sysread(STDIN, $in, 100)) { $in =~ s/\e/^/g; print "$in\r\n" }'"#;
    let pane = tab(&home, script);
    shows(&home, pane, "ready");
    home.run(&["pane", "reset", &pane.to_string()]);
    // The reset itself says nothing to the program.
    sleep(Duration::from_millis(500));
    assert_eq!(screen(&home, pane), Vec::<String>::new());
    home.run(&["pane", "set-size", &pane.to_string(), "100", "30"]);
    shows(&home, pane, "^[48;30;100;0;0t");
}

/// Each cell has colours of its own, so all rows need more than a frame has.
#[test]
fn a_picture_that_is_too_large_has_only_the_screen() {
    let (home, server) = home_alone();
    let script = r#"perl -e '$x = join("", map { "\e[38;5;${_};48;2;$_;2;3mx" } 1..80); print $x for 1..10100'
        printf '\033[0m\r\nend'; sleep 1000"#;
    let pane = tab(&home, script);
    shows(&home, pane, "end");
    sleep(Duration::from_secs(4));
    let before = capture(&home, pane, &["--lines", "20000"]);
    server.kill();
    let _server = home.serve();
    let after = capture(&home, pane, &["--lines", "20000"]);
    assert_eq!(
        (&after["screen"], &after["lost"]),
        (&before["screen"], &json!(false))
    );
    let count = |found: &Value| texts(&found["lines"]).len();
    assert!(count(&before) > 5000);
    assert!(count(&after) < count(&before) / 2, "{}", count(&after));
}

#[test]
fn a_terminal_gets_the_size_that_somebody_sets() {
    let (home, server) = home();
    let script = r#"trap 'stty size' WINCH; echo ready; while :; do sleep 0.05; done"#;
    let pane = tab(&home, script);
    shows(&home, pane, "ready");
    let set = |pane: u64, cols: &str, rows: &str| {
        let pane = pane.to_string();
        home.kea(&["pane", "set-size", &pane, cols, rows, "--json"])
    };
    let has = |pane: u64, cols: u64, rows: u64| {
        let found = capture(&home, pane, &[]);
        let told = format!("{rows} {cols}");
        found["cols"] == json!(cols)
            && found["screen"].as_array().unwrap().len() as u64 == rows
            && texts(&found["screen"]).last() == Some(&told)
    };
    for (cols, rows) in [(100, 30), (1000, 500), (90, 20)] {
        assert!((set(pane, &cols.to_string(), &rows.to_string()).status).success());
        eventually("the new size", || has(pane, cols, rows));
    }
    for (cols, rows) in [
        ("1001", "20"),
        ("90", "501"),
        ("0", "20"),
        ("90", "0"),
        ("70000", "1"),
    ] {
        let refused = String::from_utf8(set(pane, cols, rows).stderr).unwrap();
        assert!(
            refused.contains("1 to 1000 columns and 1 to 500 rows"),
            "{refused}"
        );
    }
    // The second of two comes before the first is sent again, which then does not happen. On a busy
    // machine it can come too late, and then this says nothing. Each try has a new terminal: when
    // the shell is still busy with the size of the try before, the bash of macOS tells this one twice.
    let until = Instant::now() + LIMIT;
    let pane = loop {
        assert!(Instant::now() < until, "never two sizes within 200 ms");
        let pane = tab(&home, script);
        shows(&home, pane, "ready");
        let begin = Instant::now();
        set(pane, "61", "15");
        sleep(Duration::from_millis(100));
        set(pane, "60", "10");
        if begin.elapsed() < Duration::from_millis(200) {
            sleep(Duration::from_millis(500));
            // Some rows are above the small screen by now.
            let found = capture(&home, pane, &["--lines", "100"]);
            let told = [texts(&found["lines"]), texts(&found["screen"])].concat();
            assert!(told.iter().filter(|row| **row == "15 61").count() <= 1);
            break pane;
        }
    };
    eventually("the last size", || has(pane, 60, 10));
    server.kill();
    let _server = home.serve();
    assert!(has(pane, 60, 10));
}

/// As bash 3.2 does when the size changes while it draws its prompt.
#[test]
fn a_program_that_puts_the_old_size_back_gets_the_new_one_again() {
    let (home, _server) = home();
    let script = r#"trap 'trap "" WINCH; stty cols 80 rows 24; echo done > "$0back"' WINCH
        echo ready; while :; do sleep 0.02; stty size > "$0new"; mv "$0new" "$0size"; done"#;
    let pane = tab(&home, script);
    shows(&home, pane, "ready");
    home.run(&["pane", "set-size", &pane.to_string(), "100", "30"]);
    let size = |name: &str| fs::read_to_string(home.path.join(name)).unwrap_or_default();
    // Not the size that it then has: the server can be there first with the new one.
    eventually("it puts it back", || size("back") == "done\n");
    eventually("the new size", || size("size") == "30 100\n");
}

/// Whether the terminal has another size than 30 rows and `cols` columns.
async fn is_old(tty: &str, cols: u16) -> usize {
    let tty = tty.to_owned();
    let asked = tokio::task::spawn_blocking(move || {
        let input = fs::File::open(tty).unwrap();
        Command::new("stty").arg("size").stdin(input).output()
    });
    let found = asked.await.unwrap().unwrap().stdout;
    usize::from(found != format!("30 {cols}\n").as_bytes())
}

/// The bash of macOS puts the old size back when a new one comes while it draws its prompt. That
/// moment is far shorter than 1 ms, so this types Enter, waits a random time, and sends the size on
/// the same connection. Good on macOS: after 50 ms more than 0, and after 400 ms 0 or close to it.
/// About 90 seconds.
#[test]
#[ignore = "a measurement, for the bash of macOS"]
fn how_often_bash_puts_the_old_size_back() {
    const PANES: usize = 16;
    const ROUNDS: u16 = 190;
    let (home, _server) = home_alone();
    let ttys: Vec<_> = (0..PANES)
        .map(|n| {
            let script = r#"tty > "$0tty$1"; exec /bin/bash --norc --noprofile -i"#;
            let (mark, n) = (home.mark(), n.to_string());
            let run = ["tab", "new", "shop", "--", "sh", "-c", script, &mark, &n];
            let pane = home.run(&run)["pane"].as_u64().unwrap();
            let file = home.path.join(format!("tty{n}"));
            let tty = || fs::read_to_string(&file).unwrap_or_default();
            eventually("the terminal", || tty().ends_with('\n'));
            (pane, tty().trim().to_owned())
        })
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let found = runtime.unwrap().block_on(async {
        let connection = open(&home).await;
        let mut tasks = tokio::task::JoinSet::new();
        for (pane, tty) in ttys {
            let connection = connection.clone();
            tasks.spawn(async move {
                let pane = PaneName::Id(PaneId(pane));
                let mut stream = connection
                    .attach(pane, Some(size(99, 30)), None)
                    .await
                    .unwrap();
                tokio::spawn(async move { while stream.output.next().await.is_ok() {} });
                pause(Duration::from_millis(500)).await;
                let (mut first, mut last) = (0, 0);
                for round in 0..ROUNDS {
                    let cols = 100 + round;
                    let random = RandomState::new().build_hasher().finish() % 1500;
                    let wait = Duration::from_micros(random);
                    stream.input.send(b"\r").await;
                    let begin = Instant::now();
                    // A timer of tokio counts whole milliseconds.
                    while begin.elapsed() < wait {
                        tokio::task::yield_now().await;
                    }
                    stream.input.resize(size(cols, 30));
                    pause(Duration::from_millis(50)).await;
                    first += is_old(&tty, cols).await;
                    pause(Duration::from_millis(350)).await;
                    last += is_old(&tty, cols).await;
                }
                (first, last)
            });
        }
        tasks.join_all().await
    });
    let first: usize = found.iter().map(|(first, _)| first).sum();
    let last: usize = found.iter().map(|(_, last)| last).sum();
    let all = PANES * usize::from(ROUNDS);
    println!("of {all} resizes, the old size was back after 50 ms: {first}, after 400 ms: {last}");
}
