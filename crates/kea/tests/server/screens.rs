//! The screens of terminals: what `kea capture` reads, and what programs hear from their terminal.

use std::collections::BTreeMap;
use std::fs;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::client::{Home, Server, Way, eventually};
use crate::workers::tab;

fn home() -> (Home, Server) {
    let home = Home::with_workers(Way::Session);
    let server = home.serve();
    home.run(&["project", "new", "shop", "--folder", &home.mark()]);
    (home, server)
}

fn capture(home: &Home, pane: u64, more: &[&str]) -> Value {
    home.run(&[&["capture", &pane.to_string()], more].concat())
}

/// The rows of the screen that have something.
fn screen(home: &Home, pane: u64) -> Vec<String> {
    texts(&capture(home, pane, &[])["screen"])
}

fn texts(rows: &Value) -> Vec<String> {
    let rows = rows.as_array().unwrap().iter();
    let rows = rows.map(|row| row.as_str().unwrap().to_owned());
    rows.filter(|row| !row.is_empty()).collect()
}

fn shows(home: &Home, pane: u64, text: &str) {
    eventually(text, || screen(home, pane).iter().any(|row| row == text));
}

#[test]
fn a_pane_reads_its_own_screen_without_a_number() {
    let (home, _server) = home();
    let kea = home.own_kea();
    let long = "0123456789".repeat(9);
    let script = format!(
        r#"i=0; while [ $i -lt 30 ]; do echo "line $i"; i=$((i+1)); done
        echo '漢字 "x"'; echo; echo {long}
        "{kea}" capture > "$0text" 2> "$0error"
        "{kea}" capture --lines 2 --unwrap > "$0joined" 2>> "$0error"
        echo > "$0ready"; sleep 1000"#
    );
    tab(&home, &script);
    eventually("it read", || home.path.join("ready").exists());
    let read = |name: &str| fs::read_to_string(home.path.join(name)).unwrap();
    assert_eq!(read("error"), "");
    // 24 rows: 5 for the last three lines and the cursor, so 19 of the others.
    let lines: String = (11..30).map(|n| format!("line {n}\n")).collect();
    let end = format!("漢字 \"x\"\n\n{}\n{}\n", &long[..80], &long[80..]);
    assert_eq!(read("text"), format!("{lines}{end}"));
    let joined = format!("line 9\nline 10\n{lines}漢字 \"x\"\n\n{long}\n");
    assert_eq!(read("joined"), joined);
}

#[test]
fn a_full_screen_program_is_read_with_what_it_covers() {
    let (home, _server) = home();
    let long = "x".repeat(100);
    let text: String = (0..200).map(|n| format!("row {n} 漢字\n")).collect();
    fs::write(home.path.join("file"), format!("{long}\n{text}")).unwrap();
    let pane = tab(&home, r#"echo before; exec env LESS= less "$0file""#);
    shows(&home, pane, "row 0 漢字");
    // A hidden pane is read like any other.
    home.run(&["pane", "close", &pane.to_string()]);
    let found = capture(&home, pane, &["--lines", "10"]);
    assert_eq!(
        (&found["alternate"], &found["lost"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(found["lines"], json!(["before"]));
    let rows = texts(&found["screen"]);
    assert_eq!((rows[0].len(), rows[1].len(), rows.len()), (80, 20, 24));
    assert_eq!(rows[22], "row 20 漢字");
}

#[test]
fn a_new_server_has_the_same_screen() {
    let (home, server) = home();
    let script = r#"printf '\033]2;a title\007'; seq 100; printf '\033[31mred\033[2;5H'
        until [ -e "$0go" ]; do sleep 0.02; done; printf 'away'; echo > "$0gone""#;
    let pane = tab(&home, script);
    eventually("the end", || {
        capture(&home, pane, &[])["cursor_col"] == json!(5)
    });
    let before = capture(&home, pane, &["--lines", "1000"]);
    assert_eq!(before["title"], json!("a title"));
    assert_eq!(texts(&before["lines"]).len(), 77);
    server.kill();
    let server = home.serve();
    assert_eq!(capture(&home, pane, &["--lines", "1000"]), before);
    server.kill();
    fs::write(home.path.join("go"), "").unwrap();
    eventually("it wrote", || home.path.join("gone").exists());
    let _server = home.serve();
    // The first read already has all of it, although the program has ended.
    assert_eq!(screen(&home, pane)[1], "79  away");
}

#[test]
fn a_pane_without_a_terminal_and_a_silent_worker_are_said() {
    let (home, server) = home();
    let empty = home.call(&["tab", "new", "shop"])["pane"].to_string();
    assert_eq!(home.fails(&["capture", &empty]).1, "no_terminal");
    let pane = tab(&home, "echo here; sleep 1000");
    shows(&home, pane, "here");
    let worker = server.client().state().workers[0].state;
    let worker = serde_json::to_value(worker).unwrap()["running"]["pid"].to_string();
    let signal = |name: &str| {
        let done = Command::new("kill").args([name, &worker]).status();
        assert!(done.unwrap().success());
    };
    server.kill();
    signal("-STOP");
    let _server = home.serve();
    let begin = Instant::now();
    assert_eq!(home.fails(&["capture", &pane.to_string()]).1, "no_answer");
    assert!(begin.elapsed() < Duration::from_secs(8));
    signal("-CONT");
    eventually("it answers again", || {
        home.kea(&["capture", &pane.to_string()]).status.success()
    });
    assert_eq!(screen(&home, pane), ["here"]);
}

/// The worker keeps 8 MiB for a server that is away.
#[test]
fn output_that_was_lost_is_told() {
    let (home, server) = home();
    let script = r#"until [ -e "$0go" ]; do sleep 0.02; done
        head -c 12000000 /dev/zero | tr '\0' 'x'; echo; echo end; echo > "$0gone"; sleep 1000"#;
    let pane = tab(&home, script);
    server.kill();
    fs::write(home.path.join("go"), "").unwrap();
    eventually("it wrote", || home.path.join("gone").exists());
    let _server = home.serve();
    let read = || home.kea(&["capture", &pane.to_string(), "--json"]);
    eventually("the end", || read().stdout.windows(3).any(|w| w == b"end"));
    let out = read();
    let found: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(found["lost"], json!(true));
    let told = String::from_utf8(out.stderr).unwrap();
    assert!(told.contains("some output never came"), "{told}");
}

#[test]
fn a_flood_stops_no_other_terminal() {
    let (home, _server) = home();
    let floods: Vec<_> = (0..3).map(|_| tab(&home, "exec yes flood")).collect();
    let quiet = tab(
        &home,
        r#"n=0; while :; do n=$((n+1)); echo $n; sleep 0.02; done"#,
    );
    for flood in &floods {
        shows(&home, *flood, "flood");
    }
    let last = || {
        screen(&home, quiet)
            .last()
            .and_then(|n| n.parse::<u64>().ok())
    };
    let mut before = 0;
    for _ in 0..10 {
        let begin = Instant::now();
        eventually("it goes on", || last().is_some_and(|n| n > before));
        before = last().unwrap();
        assert!(
            begin.elapsed() < Duration::from_secs(2),
            "{:?}",
            begin.elapsed()
        );
    }
    let long = capture(&home, floods[0], &["--lines", "100000"]);
    let long = texts(&long["lines"]).len();
    // The library drops some hundred at once.
    assert!((9_000..=10_000).contains(&long), "{long}");
}

/// Asks for the place of the cursor all the time, each time from another place, and notes when it
/// asked and when an answer came.
const ASKS: &str = r#"
use Time::HiRes qw(time sleep); $| = 1;
system("stty raw -echo"); open(my $log, ">", "$ARGV[0]asked"); select((select($log), $| = 1)[0]);
my ($n, $all, $end) = (0, "", 0);
while (!$end || time < $end) {
    if ($n < 1900) {
        my ($row, $col) = (int($n / 80) + 1, $n % 80 + 1);
        printf $log "ask %d %d\n", $n, time * 1000; syswrite(STDOUT, "\e[$row;${col}H\e[6n"); $n++;
        $end = time + 2 if $n == 1900;
    }
    my $in = ""; vec($in, 0, 1) = 1;
    if (select($in, undef, undef, 0.002)) {
        sysread(STDIN, $all, 4096, length $all);
        while ($all =~ s/^\e\[(\d+);(\d+)R//) {
            printf $log "got %d %d\n", ($1 - 1) * 80 + $2 - 1, time * 1000;
        }
        if ($all =~ /^[^\e]|^\e[^\[]/) { print $log "wrong 0 0\n"; $all = ""; }
    }
}
print $log "done 0 0\n"; sleep 1000;
"#;

/// Asks, waits for the file `go`, and asks again from another place. Writes down what comes.
const ASKS_TWICE: &str = r#"
use Time::HiRes qw(sleep); $| = 1; my $home = $ARGV[0]; my $all = "";
sub note { open(my $f, ">", "$home$_[0]"); print $f $_[1]; close $f }
system("stty raw -echo"); note("ready", ""); sleep 0.01 until -e "${home}away";
print "\e[1;5H\e[6n"; note("asked", ""); sleep 0.01 until -e "${home}go"; print "\e[1;9H\e[6n";
while ($all !~ /;9R/) { sysread(STDIN, $all, 4096, length $all) or last }
note("heard", $all); sleep 1000;
"#;

/// The question is young enough for an answer, but the program asked while no server was there.
#[test]
fn a_question_from_before_the_server_gets_no_answer() {
    let (home, server) = home();
    let path = |name: &str| home.path.join(name);
    fs::write(path("asks.pl"), ASKS_TWICE).unwrap();
    let pane = tab(&home, r#"exec perl "$0asks.pl" "$0""#);
    eventually("it runs", || path("ready").exists());
    server.kill();
    fs::write(path("away"), "").unwrap();
    eventually("it asks", || path("asked").exists());
    let _server = home.serve();
    // This read is behind the question.
    assert_eq!(capture(&home, pane, &[])["cursor_col"], json!(5));
    fs::write(path("go"), "").unwrap();
    eventually("an answer", || path("heard").exists());
    assert_eq!(fs::read_to_string(path("heard")).unwrap(), "\x1b[1;9R");
}

#[test]
fn each_question_gets_one_answer_in_time_over_restarts() {
    let (home, mut server) = home();
    fs::write(home.path.join("asks.pl"), ASKS).unwrap();
    tab(&home, r#"exec perl "$0asks.pl" "$0""#);
    let log = || fs::read_to_string(home.path.join("asked")).unwrap_or_default();
    // Once back at once, in the middle of questions, and once so late that they are too old.
    for (asked, pause) in [(300, 0), (700, 1500)] {
        eventually("it asks", || log().matches("ask").count() > asked);
        server.kill();
        sleep(Duration::from_millis(pause));
        server = home.serve();
    }
    eventually("it is done", || log().contains("done"));
    let (mut asked, mut got) = (BTreeMap::new(), BTreeMap::new());
    for line in log().lines() {
        let words: Vec<_> = line.split(' ').collect();
        let (n, time): (u32, u64) = (words[1].parse().unwrap(), words[2].parse().unwrap());
        match words[0] {
            "ask" => drop(asked.insert(n, time)),
            "got" => assert_eq!(got.insert(n, time), None, "{n} got two answers"),
            "done" => {}
            other => panic!("{other}: {line}"),
        }
    }
    for (n, time) in &got {
        let late = time - asked[n];
        // The server looks at 1 second. The rest is for a busy machine.
        assert!(late < 1500, "the answer to {n} came after {late} ms");
    }
    assert!(got.contains_key(&0) && got.contains_key(&1899));
    let without = asked.len() - got.len();
    assert!((50..1000).contains(&without), "{without} have no answer");
}
