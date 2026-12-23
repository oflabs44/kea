//! `kea attach`, run in a pane of the same Kea: that pane is the terminal of the person.

use std::fs;
use std::time::Duration;

use kea_client::{Connection, PaneId, PaneName};
use kea_protocol::client::{Ask, FromServer, StreamId, Tell, encode_input};
use tokio::time::sleep;

use crate::client::{Home, eventually};
use crate::screens::{capture, home, screen, shows, signal, texts};
use crate::streams::{SIZES, View, block_on, open, size};
use crate::workers::tab;

/// `Ctrl+Q` twice.
const DETACH: &[u8] = b"\x11\x11";

/// A pane that attaches to another one, and then says how that ended and whether its terminal is
/// as before. With job control, as a shell of a person, so that a signal can stop it.
fn attaches(home: &Home, kea: &str, pane: u64) -> u64 {
    let script = format!(
        r#"set -m; before=$(stty -g)
        sh -c 'echo $$ > "$0attach"; exec "$1" attach {pane}' "$0" "{kea}"; code=$?
        [ "$before" = "$(stty -g)" ] || echo changed
        echo "code $code"; exec sleep 1000"#
    );
    tab(home, &script)
}

async fn person(connection: &Connection, pane: u64) -> View {
    View::attach(connection, pane, None).await
}

/// Changes all that a full-screen program changes, and a question, which only the server answers.
/// `dd` and not `head -c 1`, which reads more than one byte on macOS and throws the rest away.
const FULL_SCREEN: &str = r#"stty raw -echo
    printf '\033[?1049h\033[?1002h\033[?1006h\033[?2004h\033[?1h\033[?25l\033[>5u\033[3;9r\033[4 q\033[41m'
    printf 'ready\033[6n\033[c'; dd bs=1 count=1 > /dev/null 2>&1; exec cat > "$0typed""#;

#[test]
fn a_person_attaches_types_and_detaches() {
    let (home, _server) = home();
    let kea = home.own_kea();
    let inner = tab(&home, FULL_SCREEN);
    shows(&home, inner, "ready");
    block_on(async {
        let connection = open(&home).await;
        let fresh = person(&connection, tab(&home, "exec sleep 1000")).await;
        let outer = attaches(&home, &kea, inner);
        let mut person = person(&connection, outer).await;
        person.shows("ready").await;
        assert_ne!(person.modes(), fresh.modes());
        person.input.send("aé\x1b[A\x11b".as_bytes()).await;
        let typed = home.path.join("typed");
        let has = async |text: &str| {
            while !fs::read(&typed).unwrap().ends_with(text.as_bytes()) {
                sleep(Duration::from_millis(5)).await;
            }
        };
        has("é\x1b[A\x11b").await;
        // A single one goes to the program after its time.
        person.input.send(b"\x11").await;
        has("\x11b\x11").await;
        person.input.send(DETACH).await;
        person.shows("code 0").await;
        person.shows("Detached. The program goes on.").await;
        assert!(!person.rows().contains(&"changed".to_owned()));
        assert_eq!(person.modes(), fresh.modes());
        let found = capture(&home, outer, &[]);
        assert_eq!(found["alternate"], serde_json::json!(false));
        assert!(found.get("cursor_row").is_some());
        // The program noticed nothing.
        shows(&home, inner, "ready");
        let typed = fs::read(&typed).unwrap();
        assert!(!typed.windows(2).any(|two| two == b"\x11\x11"), "{typed:?}");
        let answers = typed.iter().filter(|byte| **byte == b'R').count();
        assert_eq!(answers, 1, "{typed:?}");
    });
}

#[test]
fn an_attach_ends_as_the_program_does() {
    let (home, _server) = home();
    let kea = home.own_kea();
    for (end, code, text) in [
        ("exit 7", 7, "The program ended with code 7."),
        ("kill -9 $$", 137, "The program ended by signal 9."),
    ] {
        let inner = tab(&home, &format!("echo in; read line; echo out; {end}"));
        let outer = attaches(&home, &kea, inner);
        block_on(async {
            let connection = open(&home).await;
            let mut person = person(&connection, outer).await;
            person.shows("in").await;
            person.input.send(b"\r").await;
            person.shows(&format!("code {code}")).await;
            let found = capture(&home, outer, &["--lines", "100"]);
            let rows = [texts(&found["lines"]), texts(&found["screen"])].concat();
            assert!(rows.contains(&"out".to_owned()), "{rows:?}");
            assert!(rows.contains(&text.to_owned()), "{rows:?}");
            assert!(!rows.contains(&"changed".to_owned()));
        });
        // One that ended before is shown, and ends at once.
        let later = attaches(&home, &kea, inner);
        shows(&home, later, &format!("code {code}"));
    }
}

#[test]
fn a_signal_or_a_lost_server_puts_the_terminal_back() {
    let (home, server) = home();
    let kea = home.own_kea();
    let inner = tab(&home, FULL_SCREEN);
    let outer = attaches(&home, &kea, inner);
    shows(&home, outer, "ready");
    let attach = fs::read_to_string(home.path.join("attach")).unwrap();
    // This one does nothing, or the shell would get a terminal in raw mode.
    signal(attach.trim(), "-TSTP");
    signal(attach.trim(), "-TERM");
    shows(&home, outer, "code 143");
    assert!(!screen_has(&home, outer, "changed"));

    let outer = attaches(&home, &kea, inner);
    shows(&home, outer, "ready");
    server.kill();
    // The worker keeps what the pane shows until there is a server again.
    let _server = home.serve();
    shows(&home, outer, "code 125");
    assert!(!screen_has(&home, outer, "changed"));
    assert!(screen_has(&home, outer, "kea: lost the Kea server"));
    // And when somebody ends the pane meanwhile.
    let outer = attaches(&home, &kea, inner);
    shows(&home, outer, "ready");
    home.run(&["pane", "end", &inner.to_string()]);
    eventually("it ended", || {
        screen_has(&home, outer, "code 129") || screen_has(&home, outer, "code 137")
    });
}

fn screen_has(home: &Home, pane: u64, begin: &str) -> bool {
    let rows = screen(home, pane);
    rows.iter().any(|row| row.starts_with(begin))
}

#[test]
fn an_attached_pane_follows_the_terminal() {
    let (home, _server) = home();
    let kea = home.own_kea();
    let inner = tab(&home, SIZES);
    let outer = attaches(&home, &kea, inner);
    shows(&home, outer, "24 80");
    block_on(async {
        let connection = open(&home).await;
        let mut person = View::attach(&connection, outer, Some(size(70, 22))).await;
        person.shows("22 70").await;
        // Another client takes the pane, and this one says so.
        let other = View::attach(&connection, inner, Some(size(120, 40))).await;
        let elsewhere = "Another client uses this pane, with another size.";
        person.shows(elsewhere).await;
        // The key that takes it back does not reach the program.
        person.input.send(b"x").await;
        // Its output can come some ms before the picture that removes the message.
        person
            .until(|rows| {
                rows.last().is_some_and(|row| row == "22 70")
                    && !rows.iter().any(|row| row == elsewhere)
            })
            .await;
        let rows = person.rows();
        assert!(!rows.iter().any(|row| row.contains('x')), "{rows:?}");
        drop(other);
        person.input.send(DETACH).await;
        person.shows("code 0").await;
    });
}

/// It can be the first of two, so it takes the pane from nobody.
#[test]
fn one_ctrl_q_does_nothing_while_another_client_has_the_pane() {
    let (home, _server) = home();
    let kea = home.own_kea();
    let inner = tab(&home, r#"stty raw -echo; echo ready; exec cat > "$0typed""#);
    let outer = attaches(&home, &kea, inner);
    shows(&home, outer, "ready");
    block_on(async {
        let connection = open(&home).await;
        let mut person = person(&connection, outer).await;
        let _other = View::attach(&connection, inner, Some(size(120, 40))).await;
        let elsewhere = "Another client uses this pane, with another size.";
        person.shows(elsewhere).await;
        person.input.send(b"\x11").await;
        // Longer than the second one can take.
        sleep(Duration::from_millis(800)).await;
        assert_eq!(capture(&home, inner, &[])["cols"], 120);
        // A key takes the pane back, and what was held before it goes nowhere either.
        person.input.send(b"\x11").await;
        sleep(Duration::from_millis(50)).await;
        person.input.send(b"x").await;
        person.shows("ready").await;
        assert_eq!(capture(&home, inner, &[])["cols"], 80);
        person.input.send(b"y").await;
        let typed = || fs::read(home.path.join("typed")).unwrap();
        while typed().is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(typed(), b"y");
    });
}

/// A copy of more than one frame in the pane of a person who is attached. A question for the
/// clipboard, just before it, does not arrive.
#[test]
fn a_copy_reaches_the_terminal_of_the_person() {
    let (home, server) = home();
    let kea = home.own_kea();
    let script = r#"stty raw -echo; echo ready; dd bs=1 count=1 > /dev/null 2>&1; printf '\033]52;c;?\007'
        perl -e 'print "\e]52;c;", "a2Vh" x 30000, "\a"'; echo copied; exec sleep 1000"#;
    let inner = tab(&home, script);
    shows(&home, inner, "ready");
    let outer = attaches(&home, &kea, inner);
    shows(&home, outer, "ready");
    let mut client = server.client();
    let stream = StreamId(1);
    let attach = Ask::Attach {
        stream,
        pane: PaneName::Id(PaneId(outer)),
        size: None,
        from: None,
    };
    client.ask(&attach).unwrap();
    client.send(&encode_input(stream, b"x").unwrap());
    let mut seen = Vec::new();
    while !seen
        .windows(6)
        .rev()
        .take(20_000)
        .any(|end| end == b"copied")
    {
        if let FromServer::Output(output) = client.next().expect("the server is there") {
            seen.extend(output.bytes);
            let bytes = seen.len() as u64;
            client.send(&Tell::Taken { stream, bytes }.encode().unwrap());
        }
    }
    let seen = String::from_utf8(seen).unwrap();
    let copy = format!("\x1b]52;c;{}\x1b\\", "a2Vh".repeat(30_000));
    assert!(seen.contains(&copy), "{} bytes", seen.len());
    assert_eq!(seen.matches("]52;").count(), 1);
}

/// What a terminal answers just after a detach must not look typed to the shell.
#[test]
fn an_answer_that_comes_late_is_not_typed_into_the_shell() {
    let (home, _server) = home();
    let kea = home.own_kea();
    let inner = tab(&home, "echo ready; exec sleep 1000");
    let script = format!(r#"stty -echo; "{kea}" attach {inner}; echo over; exec cat"#);
    let outer = tab(&home, &script);
    shows(&home, outer, "ready");
    block_on(async {
        let connection = open(&home).await;
        let mut person = person(&connection, outer).await;
        person.shows("ready").await;
        person.input.send(DETACH).await;
        sleep(Duration::from_millis(10)).await;
        // Text, so that it would be seen.
        person.input.send(b"late").await;
        person.shows("over").await;
        person.input.send(b"end\r").await;
        person.shows("end").await;
    });
}

#[test]
fn what_attach_cannot_do_is_said() {
    let (home, _server) = home();
    let kea = home.own_kea();
    // A pane does not show itself: without a number it means its own one.
    let own = tab(
        &home,
        &format!(r#""{kea}" attach; echo "code $?"; exec sleep 1000"#),
    );
    shows(&home, own, "code 125");
    assert!(screen_has(&home, own, "kea: a pane cannot show itself"));
    let gone = tab(
        &home,
        &format!(r#""{kea}" attach 99; echo "code $?"; exec sleep 1000"#),
    );
    shows(&home, gone, "code 125");
    // Without a terminal, and outside of Kea.
    let out = home.kea(&["attach", &own.to_string()]);
    let error = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(125));
    assert!(error.contains("needs a terminal"), "{error}");
    let error = String::from_utf8(home.kea(&["attach"]).stderr).unwrap();
    assert!(error.contains("not a pane of Kea"), "{error}");
    assert!(home.kea(&["attach", "--help"]).status.success());
}
