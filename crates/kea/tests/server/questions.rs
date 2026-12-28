//! `kea pick show`: a program asks, and a person answers.

use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use kea_protocol::client::{Ask, Event, FromServer, PickSource, PickState, Picked, Query, Tell};
use kea_protocol::rpc::Reason;
use kea_protocol::state::Question;
use serde_json::{Value, json};

use crate::client::{Client, Home, Server, eventually};

/// A home with a window, and two panes in which something runs.
fn asked() -> (Home, Server, Client, [String; 2]) {
    let home = Home::new();
    let server = home.serve();
    let window = server.client();
    home.call(&["project", "new", "--local", "shop"]);
    let tab = home.call(&["tab", "new", "shop", "--", "sleep", "1000"]);
    let first = tab["pane"].to_string();
    let second = home.call(&["split", &first, "--", "sleep", "1000"])["pane"].to_string();
    (home, server, window, [first, second])
}

/// `kea pick show` with these rows in this pane, which goes on.
struct Asks(std::process::Child);

impl Asks {
    fn new(home: &Home, pane: &str, rows: &str, args: &[&str]) -> Asks {
        let mut kea: Command = home.command(env!("CARGO_BIN_EXE_kea"));
        kea.args(["pick", "show", "--pane", pane]).args(args);
        kea.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = kea.stderr(Stdio::piped()).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(rows.as_bytes()).unwrap();
        Asks(child)
    }

    fn ends(self) -> (i32, String, String) {
        said(&self.0.wait_with_output().unwrap())
    }
}

fn said(out: &Output) -> (i32, String, String) {
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    (
        out.status.code().unwrap(),
        text(&out.stdout),
        text(&out.stderr),
    )
}

/// All that wait, as soon as there are so many.
fn waiting(window: &mut Client, count: usize) -> Vec<Question> {
    let mut found = Vec::new();
    eventually("the questions wait", || {
        found = window.state().questions;
        found.len() == count
    });
    found
}

fn answer(home: &Home, question: &Question, args: &[&str]) {
    let id = question.id.0.to_string();
    home.call(&[&["pick", "answer", &id], args].concat());
}

#[test]
fn a_choice_a_no_and_no_answer_end_in_their_own_ways() {
    let (home, _server, mut window, [first, _]) = asked();
    // The value is as it was given, also when nobody could show it.
    let rows = "{\"text\": \"first\"}\n\n{\"text\": \"sec\\u001bond\", \"value\": \"a\\tb\", \"recommended\": true}\n";
    let asks = Asks::new(&home, &first, rows, &["--title", "Which\none?"]);
    let question = waiting(&mut window, 1)[0];
    assert_eq!(
        (question.pane.0.to_string(), question.typed),
        (first.clone(), false)
    );
    let shown = home.call(&["pick", "question", &question.id.0.to_string()]);
    assert_eq!(shown["title"], "Which\none?");
    assert_eq!(
        (&shown["recommended"], &shown["total"]),
        (&json!(2), &json!(2))
    );
    assert_eq!(shown["rows"][1]["text"], "sec\u{fffd}ond");
    answer(&home, &question, &["--row", "2"]);
    assert_eq!(asks.ends(), (0, "a\tb\n".into(), String::new()));

    let asks = Asks::new(&home, &first, "a\nb\n", &["--own-words"]);
    let question = waiting(&mut window, 1)[0];
    answer(&home, &question, &["--words", "neither"]);
    assert_eq!(asks.ends(), (0, "neither\n".into(), String::new()));

    let asks = Asks::new(&home, &first, "a\nb\n", &["--json"]);
    let question = waiting(&mut window, 1)[0];
    let id = question.id.0.to_string();
    // It takes only its rows, and a wrong answer does not end it.
    for wrong in [&["--words", "c"][..], &["--row", "3"], &["--row", "0"], &[]] {
        let (code, reason, _) = home.fails(&[&["pick", "answer", &id], wrong].concat());
        assert_eq!((code, &*reason), (1, "invalid_params"), "{wrong:?}");
    }
    answer(&home, &question, &["--no"]);
    let (code, out, _) = asks.ends();
    let out: Value = serde_json::from_str(&out).unwrap();
    assert_eq!((code, out), (4, json!({ "answer": "no" })));

    let asks = Asks::new(&home, &first, "a\n", &["--timeout", "0.1"]);
    let (code, out, error) = asks.ends();
    assert_eq!((code, &*out), (124, ""), "{error}");
    // Who asks in no pane is refused.
    let (code, _, error) = home.fails(&["pick", "show"]);
    assert_eq!(code, 2, "{error}");
    drop(window);
    eventually("no window is open", || {
        Asks::new(&home, &first, "a\n", &["--timeout", "0.1"])
            .ends()
            .0
            == 3
    });
}

#[test]
fn a_question_outlives_its_command_and_ends_with_its_pane() {
    let (home, _server, mut window, [first, second]) = asked();
    let late = |pane: &str, rows: &str| {
        let asks = Asks::new(&home, pane, rows, &["--timeout", "0.1"]);
        let (code, _, error) = asks.ends();
        assert_eq!(code, 124, "{error}");
        error
    };
    let error = late(&first, "a\nb\n");
    let one = waiting(&mut window, 1)[0];
    assert!(
        error.contains(&format!("kea pick wait {}", one.id.0)),
        "{error}"
    );
    // The pane needs the person, also for `kea agent list`.
    let state = window.state();
    let status = serde_json::to_value(&state.statuses[0]).unwrap();
    assert_eq!(status["pane"].to_string(), first);
    assert_eq!(
        (&status["state"], &status["kind"]),
        (&json!("blocked"), &json!("question"))
    );
    answer(&home, &one, &["--row", "2"]);
    assert!(window.state().statuses.is_empty());
    // The answer was there before somebody asked for it, and again.
    let id = one.id.0.to_string();
    for args in [
        &["pick", "wait", &id][..],
        &["pick", "wait", "--pane", &first],
    ] {
        assert_eq!(said(&home.kea(args)), (0, "b\n".into(), String::new()));
    }
    // Two of one pane, one of the other. The one that asked takes its own back.
    late(&first, "a\n");
    late(&first, "b\n");
    late(&second, "c\n");
    let all = waiting(&mut window, 3);
    home.call(&["pick", "cancel", &all[0].id.0.to_string()]);
    home.call(&["pane", "end", &first]);
    assert_eq!(waiting(&mut window, 1), all[2..]);
    let (code, reason, _) = home.fails(&["pick", "wait", &all[1].id.0.to_string()]);
    assert_eq!((code, &*reason), (1, "no_such_question"));
}

#[test]
fn a_question_that_nobody_can_fetch_goes_with_its_command() {
    let (home, _server, mut window, [first, _]) = asked();
    // Only a process of the terminal of the pane itself counts, and not one in a terminal inside of it.
    let own = std::process::id().to_string();
    Asks::new(&home, &first, "a\n", &["--typed", &own, "--timeout", "0"]).ends();
    let waits = waiting(&mut window, 1)[0];
    assert!(!waits.typed);
    answer(&home, &waits, &["--no"]);
    let process = crate::claude::process(&home, first.parse().unwrap()).to_string();
    let mut asks = Asks::new(&home, &first, "a\n", &["--typed", &process]);
    assert!(waiting(&mut window, 1)[0].typed);
    asks.0.kill().unwrap();
    asks.0.wait().unwrap();
    waiting(&mut window, 0);
}

#[test]
fn a_number_is_never_of_two_questions() {
    let (home, server, mut window, [first, _]) = asked();
    let late = ["--timeout", "0.1"];
    Asks::new(&home, &first, "a\n", &late).ends();
    let before = waiting(&mut window, 1)[0].id;
    // The programs go on, and only the server is new.
    server.kill();
    let server = home.serve();
    let mut window = server.client();
    assert!(window.state().questions.is_empty());
    let mut asks = Asks::new(&home, &first, "a\n", &[]);
    assert!(waiting(&mut window, 1)[0].id > before);
    asks.0.kill().unwrap();
    asks.0.wait().unwrap();
}

/// The next server would give a number that is not on the disk to another question, and `kea pick wait` would then have
/// the answer to that one.
#[test]
fn a_command_names_the_number_of_its_question_only_when_it_is_on_the_disk() {
    let (home, server, mut window, [first, _]) = asked();
    let (new, full) = home.stop_disk();
    let mut asks = Asks::new(&home, &first, "a\n", &["--timeout", "0.1"]);
    waiting(&mut window, 1);
    std::thread::sleep(Duration::from_secs(1));
    assert!(asks.0.try_wait().unwrap().is_none());
    server.kill();
    fs::remove_file(new).unwrap();
    drop(full);
    let (_, _, error) = asks.ends();
    assert!(!error.contains("pick wait"), "{error}");
}

#[test]
fn a_wrong_row_is_named_by_its_line_and_nothing_is_asked() {
    let (home, _server, mut window, [first, _]) = asked();
    // Each has two bytes in the message.
    let big = "\"".repeat(3 << 20);
    let many = "x\n".repeat(100_001);
    for (rows, says) in [
        ("{\"text\": \"a\"}\nnot json\n", "line 2 is no row"),
        (
            "{\"text\": \"a\"}\n\n{\"value\": \"b\"}\n",
            "line 3 is no row",
        ),
        ("", "there is no row to pick"),
        (&many, "100000 rows"),
    ] {
        let (code, _, error) = Asks::new(&home, &first, rows, &[]).ends();
        assert_eq!(code, 1, "{error}");
        assert!(error.contains(says), "{error}");
    }
    let (code, _, error) = Asks::new(&home, &first, &big, &[]).ends();
    assert_eq!(code, 2, "{error}");
    assert!(error.contains("too long"), "{error}");
    assert!(window.state().questions.is_empty());
}

fn rows(window: &mut Client, number: u64, text: &str) -> Picked {
    let query = Query {
        number,
        text: text.to_owned(),
        first: 0,
        rows: 3,
    };
    window.send(&Tell::Query(query).encode().unwrap());
    loop {
        if let Some(FromServer::Event(Event::Picked(picked))) = window.next()
            && picked.number == number
            && picked.state != PickState::Runs
        {
            return picked;
        }
    }
}

/// The window has the rows in the order of the program, and finds them as it finds files.
#[test]
fn a_window_searches_in_the_rows_and_shows_what_they_have() {
    let (home, _server, mut window, [first, _]) = asked();
    let text = home.path.join("notes");
    std::fs::write(&text, "one\ntwo\n").unwrap();
    let given = [
        json!({ "text": "zebra", "detail": "last", "preview": "a\tb\nc" }),
        json!({ "text": "ant", "file": "notes", "line": 2 }),
        json!({ "text": "bee" }),
    ];
    let given: Vec<_> = given.iter().map(Value::to_string).collect();
    let asks = Asks::new(&home, &first, &given.join("\n"), &[]);
    let id = waiting(&mut window, 1)[0].id;
    let open = |source| Ask::OpenPick {
        source,
        project: None,
        all: false,
    };
    assert_eq!(
        window.ask(&open(PickSource::Files)),
        Err(Reason::InvalidParams)
    );
    window.ask(&open(PickSource::Question(id))).unwrap();
    let all = rows(&mut window, 1, "");
    let names: Vec<_> = all.rows.iter().map(|row| &row.text[..]).collect();
    assert_eq!(names, ["zebra", "ant", "bee"]);
    assert_eq!((&all.rows[0].preview, &all.rows[0].value), (&None, &None));
    let found = rows(&mut window, 2, "an");
    assert_eq!((found.total, found.rows[0].row), (1, Some(2)));
    assert_eq!(found.rows[0].marks, [(0, 2)]);
    // Two windows can look at it, and it ends for both.
    let mut other = home.client();
    other.ask(&open(PickSource::Question(id))).unwrap();
    let first = home.call(&["pick", "question", &id.0.to_string(), "--limit", "2"]);
    assert_eq!(first["rows"][0]["preview"], "a   b\nc");
    assert_eq!(first["rows"][1]["file"], text.display().to_string());
    answer(&home, &waiting(&mut window, 1)[0], &["--row", "1"]);
    assert_eq!(asks.ends().1, "zebra\n");
    assert!(other.state().questions.is_empty());
    let gone = window.ask(&open(PickSource::Question(id)));
    assert_eq!(gone, Err(Reason::NoSuchQuestion));
}

/// One that waited long is answered after many others, and its answer is not the oldest one that goes.
#[test]
fn an_answer_stays_until_its_program_has_it() {
    let (home, _server, mut window, [first, second]) = asked();
    let late = |pane: &str| Asks::new(&home, pane, "a\n", &["--timeout", "0"]).ends();
    late(&first);
    let old = waiting(&mut window, 1)[0];
    for _ in 0..32 {
        late(&second);
        answer(&home, &waiting(&mut window, 2)[1], &["--row", "1"]);
    }
    answer(&home, &old, &["--row", "1"]);
    let said = said(&home.kea(&["pick", "wait", &old.id.0.to_string()]));
    assert_eq!(said, (0, "a\n".into(), String::new()));
}

/// Who typed the next line already goes on typing, and gets no question in the way.
#[test]
fn a_command_with_a_line_behind_it_does_not_count_as_typed() {
    let (home, _server, mut window, [first, _]) = asked();
    let shell = home.call(&["split", &first, "--", "/bin/sh"])["pane"].to_string();
    let ask = r#"echo a | "$KEA_BIN" pick show"#;
    let mut typed = |lines: &[&str]| {
        for line in lines {
            home.call(&["pane", "send", &shell, line, "--enter"]);
        }
        let question = waiting(&mut window, 1)[0];
        home.call(&["pick", "cancel", &question.id.0.to_string()]);
        waiting(&mut window, 0);
        question.typed
    };
    assert!(typed(&[ask]));
    assert!(!typed(&[&format!("sleep 1; {ask}"), "echo next"]));
}

/// An agent asks for a permission, and a helper of it asks something else.
#[test]
fn a_question_does_not_hide_that_the_agent_waits_for_a_permission() {
    let (home, _server, mut window, [first, _]) = asked();
    let says = r"printf '\033]7501;state=blocked:app=pi:kind=permission\033\\'; sleep 1000";
    let agent = home.call(&["split", &first, "--", "sh", "-c", says])["pane"].to_string();
    eventually("it says so", || !window.state().statuses.is_empty());
    let before = window.state().statuses;
    Asks::new(&home, &agent, "a\n", &["--timeout", "0"]).ends();
    waiting(&mut window, 1);
    assert_eq!(window.state().statuses, before);
}
