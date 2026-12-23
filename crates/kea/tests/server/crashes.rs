//! What a server that dies leaves to the next one: pictures of the screens, and the steps after a
//! crash of the terminal library. Nobody knows output that crashes it, so a variable names some.

use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::thread::{self, sleep};
use std::time::Duration;

use serde_json::{Value, json};

use crate::client::{Home, Server, eventually};
use crate::screens::{capture, home, screen, shows, signal, texts};
use crate::workers::{goes_on, tab};

/// A server that dies in this way when the library is to read `BOOM`.
fn trapped(home: &Home, variable: &str) -> Server {
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    kea.arg("serve").env(variable, "BOOM");
    Server::start(kea, home.socket())
}

/// Waits until the server has ended itself. No command may run meanwhile: it would start another.
fn crashes(mut server: Server) {
    let status = server.process.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGABRT));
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
    const VARIABLE: &str = "KEA_TEST_SCREEN_ABORTS";
    let (home, first) = home();
    first.kill();
    let server = trapped(&home, VARIABLE);
    home.run(&["project", "new", "other", "--folder", &home.mark()]);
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
    crashes(trapped(&home, VARIABLE));
    goes_on(&home);

    // The second: it skips the output until now.
    let server = trapped(&home, VARIABLE);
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
    let server = trapped(&home, VARIABLE);
    assert_eq!(screen(&home, bad), Vec::<String>::new());
    others_are_right();

    // The third: the screen is off, also for the servers after it.
    go(&home, "go2");
    crashes(server);
    trapped(&home, VARIABLE).kill();
    let server = trapped(&home, VARIABLE);
    assert_eq!(state_of(&home, bad), json!("off"));
    let (_, reason, why) = home.fails(&["capture", &bad.to_string()]);
    let cure = format!("kea pane reset {bad}");
    assert!(reason == "no_screen" && why.contains(&cure), "{why}");
    let shown = home.kea(&["project", "show", "shop"]);
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(shown.contains("sh, running, screen off"), "{shown}");
    others_are_right();

    home.run(&["pane", "reset", &bad.to_string()]);
    assert_eq!(screen(&home, bad), Vec::<String>::new());
    go(&home, "go3");
    shows(&home, bad, "after 3");
    eventually("the count is gone", || state_of(&home, bad).is_null());
    server.kill();
    let _server = trapped(&home, VARIABLE);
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
    let (home, mut server) = home();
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
        home.run(&cure.collect::<Vec<_>>());
    }
    eventually("it is there", || !screen(&home, flood).is_empty());
}

/// More than the worker keeps, so without a picture, some would be lost.
const MUCH: &str = "seq 3000000";

#[test]
fn a_screen_from_a_picture_is_the_same_as_before() {
    let (home, server) = home();
    // Colours, wide characters, a scroll region, and then the same on the alternate screen.
    let draw = r"\033]2;a title\007\033[H\033[2J\033[31mtop 漢字\033[0m\033[2;1Ha\033[3;1Hb\033[4;1Hc\033[5;1Hbelow\033[2;4r\033[4;2H";
    let wait = r#"until [ -e "$0go" ]; do sleep 0.02; done; printf '\nnew'; sleep 1000"#;
    let normal = tab(&home, &format!("{MUCH}; printf '{draw}'; {wait}"));
    let full = tab(
        &home,
        &format!("{MUCH}; printf '\\033[?1049h{draw}'; {wait}"),
    );
    let long = ["--lines", "20000"];
    for pane in [normal, full] {
        shows(&home, pane, "below");
    }
    // Each has a picture after a second.
    sleep(Duration::from_secs(2));
    let before = [normal, full].map(|pane| capture(&home, pane, &long));
    assert_eq!(before[1]["alternate"], json!(true));
    server.kill();
    let _server = home.serve();
    for (pane, before) in [normal, full].into_iter().zip(before) {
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
    home.run(&["pane", "reset", &pane.to_string()]);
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

/// Each cell has colours of its own, so all rows need more than a frame has.
#[test]
fn a_picture_that_is_too_large_has_only_the_screen() {
    let (home, server) = home();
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
    let set = |cols: &str, rows: &str| {
        let pane = pane.to_string();
        home.kea(&["pane", "set-size", &pane, cols, rows, "--json"])
    };
    let has = |cols: u64, rows: u64| {
        let found = capture(&home, pane, &[]);
        let told = format!("{rows} {cols}");
        found["cols"] == json!(cols)
            && found["screen"].as_array().unwrap().len() as u64 == rows
            && texts(&found["screen"]).last() == Some(&told)
    };
    for (cols, rows) in [(100, 30), (1000, 500), (90, 20)] {
        assert!(set(&cols.to_string(), &rows.to_string()).status.success());
        eventually("the new size", || has(cols, rows));
    }
    for (cols, rows) in [
        ("1001", "20"),
        ("90", "501"),
        ("0", "20"),
        ("90", "0"),
        ("70000", "1"),
    ] {
        let refused = String::from_utf8(set(cols, rows).stderr).unwrap();
        assert!(
            refused.contains("1 to 1000 columns and 1 to 500 rows"),
            "{refused}"
        );
    }
    // The second of two comes before the first is sent again, which then does not happen.
    set("70", "15");
    sleep(Duration::from_millis(100));
    set("60", "10");
    sleep(Duration::from_millis(500));
    assert!(has(60, 10));
    let told = screen(&home, pane);
    assert_eq!(told.iter().filter(|row| *row == "15 70").count(), 1);
    server.kill();
    let _server = home.serve();
    assert!(has(60, 10));
}

/// As bash 3.2 does when the size changes while it draws its prompt.
#[test]
fn a_program_that_puts_the_old_size_back_gets_the_new_one_again() {
    let (home, _server) = home();
    let script = r#"trap 'trap "" WINCH; stty cols 80 rows 24; stty size > "$0back"' WINCH
        echo ready; while :; do sleep 0.02; stty size > "$0new"; mv "$0new" "$0size"; done"#;
    let pane = tab(&home, script);
    shows(&home, pane, "ready");
    home.run(&["pane", "set-size", &pane.to_string(), "100", "30"]);
    let size = |name: &str| fs::read_to_string(home.path.join(name)).unwrap_or_default();
    eventually("it puts it back", || size("back") == "24 80\n");
    eventually("the new size", || size("size") == "30 100\n");
}

/// The bash of macOS puts the old size back in about 1 of 100 resizes while it draws its prompt.
/// It draws a new one at each interrupt.
#[test]
#[ignore = "a measurement, for the bash of macOS"]
fn how_often_bash_puts_the_old_size_back() {
    const PANES: usize = 8;
    const ROUNDS: usize = 80;
    let (home, _server) = home();
    let script = r#"tty > "$0tty$1"; (sleep 0.4; while kill -INT $$; do sleep 0.005; done) 2> "$0err$1" &
        exec /bin/bash --norc --noprofile -i"#;
    let measure = |n: usize| {
        let (mark, n) = (home.mark(), n.to_string());
        let new = [
            "tab",
            "new",
            "shop",
            "--",
            "/bin/bash",
            "-c",
            script,
            &mark,
            &n,
        ];
        let pane = home.run(&new)["pane"].to_string();
        let file = home.path.join(format!("tty{n}"));
        let tty = || fs::read_to_string(&file).unwrap_or_default();
        eventually("the terminal", || tty().ends_with('\n'));
        sleep(Duration::from_millis(500));
        let has = |cols: usize| {
            let input = fs::File::open(tty().trim()).unwrap();
            let size = Command::new("stty").arg("size").stdin(input).output();
            size.unwrap().stdout == format!("30 {cols}\n").as_bytes()
        };
        let (mut first, mut last) = (0, 0);
        for round in 0..ROUNDS {
            let cols = 100 + round;
            home.run(&["pane", "set-size", &pane, &cols.to_string(), "30"]);
            sleep(Duration::from_millis(50));
            first += usize::from(!has(cols));
            sleep(Duration::from_millis(350));
            last += usize::from(!has(cols));
        }
        (first, last)
    };
    let found: Vec<_> = thread::scope(|scope| {
        let all: Vec<_> = (0..PANES)
            .map(|n| scope.spawn(move || measure(n)))
            .collect();
        all.into_iter().map(|one| one.join().unwrap()).collect()
    });
    let first: usize = found.iter().map(|(first, _)| first).sum();
    let last: usize = found.iter().map(|(_, last)| last).sum();
    let all = PANES * ROUNDS;
    println!("of {all} resizes, the old size was back after 50 ms: {first}, after 400 ms: {last}");
}
