//! What a change of the conversation in a pane needs: messages that wait, and another conversation in the same agent. A
//! shell in the pane plays the link of Claude Code, with the same commands.

use std::fs;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::client::{Home, Server, eventually};
use crate::messages::{DOES, asks, is_linked};
use crate::screens::home;
use crate::workers::tab;

fn agent(pane_of: &Home) -> (u64, String) {
    let pane = tab(pane_of, DOES);
    (pane, pane.to_string())
}

/// What a command says to the person beside its result.
fn notice(home: &Home, args: &[&str]) -> String {
    let out = home.kea(args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stderr).unwrap()
}

fn again(home: &Home, server: Server, change: impl FnOnce(&mut Value)) -> Server {
    server.kill();
    let file = home.folder().join("work.json");
    let mut work = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    change(&mut work);
    fs::write(&file, work.to_string()).unwrap();
    let server = home.serve();
    let pane = work["links"][0]["pane"].to_string();
    eventually("the panes are back", || {
        let sent = home.kea(&["pane", "send", &pane, "", "--enter"]);
        sent.status.success()
    });
    server
}

#[test]
fn held_messages_wait_over_a_new_server_and_who_sends_one_hears_why() {
    let (home, server) = home();
    let (pane, at) = agent(&home);
    let (_, reason, _) = home.fails(&["message", "hold", &at, "--why", "a change"]);
    assert_eq!(reason, "no_link");
    asks(&home, pane, "linked", "message next --timeout 0")();
    is_linked(&home, pane);
    let new = home.run(&["task", "create", "Prices", "--project", "shop"]);
    let task = new["task"].to_string();
    asks(&home, pane, "claims", &format!("task claim {task}"))();

    for wrong in ["", " ", &"x".repeat(101)] {
        let (_, reason, _) = home.fails(&["message", "hold", &at, "--why", wrong]);
        assert_eq!(reason, "invalid_params");
    }
    let hold = ["message", "hold", &at, "--why", "a change"];
    home.run(&hold);
    // Who holds them can ask again, and nobody else can take it over.
    home.run(&hold);
    let (_, reason, why) = home.fails(&["message", "hold", &at, "--why", "mine"]);
    assert_eq!(reason, "in_use");
    assert!(why.contains(r#""a change""#), "{why}");

    let is_told = |said: String| assert!(said.contains(r#"are held: "a change""#), "{said}");
    is_told(notice(&home, &["send", &at, "hello"]));
    is_told(notice(&home, &["task", "ask", &task, "Which one?"]));
    is_told(all(&home));
    let gets = |name: &str, time: &str| {
        let command = format!("message next --timeout {time}");
        asks(&home, pane, name, &command)()["text"].clone()
    };
    assert_eq!(gets("held", "0.5"), Value::Null);

    let server = again(&home, server, |_| {});
    assert_eq!(gets("still", "0.5"), Value::Null);
    let waits = asks(&home, pane, "waits", "message next");
    home.run(&["message", "release", &at]);
    let first = waits();
    assert!(first["text"].as_str().unwrap().ends_with("> hello"));
    let taken = format!("message taken {}", first["message"]);
    asks(&home, pane, "taken", &taken)();
    let question = gets("question", "20");
    assert!(question.as_str().unwrap().ends_with("> Which one?"));

    // Nobody ended it: its time is over, or a clock was set back.
    let mut server = server;
    for until in [1_u64, 1 << 40] {
        home.run(&hold);
        server = again(&home, server, |work| {
            work["holds"][0]["until"] = json!(until)
        });
        assert_eq!(gets("over", "20"), question);
    }
}

/// The command that asks ends, and the link has it already. So the conversation can open there at any moment.
#[test]
fn a_conversation_that_a_link_just_opens_goes_to_no_other_pane() {
    let (home, _server) = home();
    let ((page, to), (api, other)) = (agent(&home), agent(&home));
    for (pane, id) in [(page, "one"), (api, "two")] {
        let command = format!("message next --timeout 0 --conversation {id}");
        asks(&home, pane, "has", &command)();
    }
    let fetched_and_left = |id: &str, has: &str| {
        let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
        let mut asker = kea.args(["agent", "open", &to, id]).spawn().unwrap();
        let command = format!("message next --timeout 20 --conversation {has}");
        assert_eq!(asks(&home, page, "got", &command)()["open"], id);
        asker.kill().unwrap();
        asker.wait().unwrap();
        // The server sees that a moment later.
        thread::sleep(Duration::from_millis(300));
        assert_eq!(home.fails(&["agent", "open", &other, id]).1, "in_use");
    };
    // It opened: the link says so, or its answer was lost and it only asks for the next message.
    fetched_and_left("three", "one");
    asks(&home, page, "opened", "agent opened three")();
    let (_, reason, why) = home.fails(&["agent", "open", &other, "three"]);
    assert_eq!(reason, "in_use");
    assert!(why.contains(&format!("pane {page}")), "{why}");
    fetched_and_left("four", "three");
    asks(
        &home,
        page,
        "next",
        "message next --timeout 0.1 --conversation four",
    )();
    let why = home.fails(&["agent", "open", &other, "four"]).2;
    assert!(why.contains(&format!("pane {page}")), "{why}");

    // It did not open, or the agent ended: then it is free. The link of the other pane does not fetch it here.
    fetched_and_left("five", "four");
    asks(&home, page, "no", "agent opened five --why 'a turn runs'")();
    assert_eq!(home.fails(&["agent", "open", &other, "five"]).1, "running");
    fetched_and_left("six", "four");
    home.run(&["pane", "end", &to]);
    assert_eq!(home.fails(&["agent", "open", &other, "six"]).1, "running");
}

fn all(home: &Home) -> String {
    home.run(&["message", "list"]).to_string().replace('\\', "")
}

#[test]
fn another_conversation_opens_only_where_an_agent_rests_and_nobody_else_has_it() {
    let (home, server) = home();
    let ((page, to), (api, _)) = (agent(&home), agent(&home));
    let open = |id: &str| home.fails(&["agent", "open", &to, id]);
    assert_eq!(open("three").1, "no_link");
    // A link from before, as that of Pi, cannot do it.
    asks(&home, page, "old", "message next --timeout 0")();
    assert_eq!(open("three").1, "no_link");
    let has = |pane: u64, id: &str| {
        let command = format!("message next --timeout 0 --conversation {id}");
        asks(&home, pane, "has", &command)();
    };
    has(page, "one");
    has(api, "two");
    let (_, reason, why) = open("two");
    assert_eq!(reason, "in_use");
    assert!(why.contains(&format!("pane {api}")), "{why}");
    for wrong in ["", "a b", "../x", "--help"] {
        let id = format!("--conversation={wrong}");
        assert_eq!(home.fails(&["agent", "open", &to, &id]).1, "invalid_params");
    }

    // The conversation comes before a message that waits, and once.
    let opens = |id: &str| {
        let (kea, id) = (home.command(env!("CARGO_BIN_EXE_kea")), id.to_owned());
        let (mut kea, to) = (kea, to.clone());
        thread::spawn(move || {
            let out = kea.args(["agent", "open", &to, &id, "--json"]).output();
            let out = out.unwrap();
            let said = if out.status.success() {
                out.stdout
            } else {
                out.stderr
            };
            serde_json::from_slice::<Value>(&said).unwrap()
        })
    };
    let next = |name: &str, has: &str| {
        let command = format!("message next --timeout 20 --conversation {has}");
        asks(&home, page, name, &command)()
    };
    home.run(&["message", "hold", &to, "--why", "a change"]);
    notice(&home, &["send", &to, "hello"]);
    let opening = opens("three");
    let got = next("got", "one");
    assert_eq!(
        (&got["open"], &got["message"]),
        (&json!("three"), &Value::Null)
    );
    asks(&home, page, "opened", "agent opened three")();
    assert_eq!(opening.join().unwrap(), json!({"before": "one"}));
    home.run(&["message", "release", &to]);
    assert_eq!(next("message", "three")["message"], 1);
    asks(&home, page, "taken", "message taken 1")();
    // It has it already, so whoever is not sure can ask again.
    let same = home.run(&["agent", "open", &to, "three"]);
    assert_eq!(same, json!({"before": "three"}));

    let opening = opens("four");
    assert_eq!(next("four", "three")["open"], "four");
    asks(
        &home,
        page,
        "no",
        "agent opened four --why 'no such session'",
    )();
    let said = opening.join().unwrap();
    assert_eq!(said["error"]["reason"], "invalid_params");
    let why = said["error"]["message"].as_str().unwrap();
    assert!(why.ends_with("no such session"), "{why}");
    assert_eq!(home.run(&["agent", "open", &to, "three"]), same);

    // Esc. The next question of the link says that somebody typed there.
    asks(&home, page, "stopped", "message stopped")();
    assert_eq!(open("four").1, "running");
    assert!(notice(&home, &["send", &to, "are you there?"]).contains("with Esc"));
    has(page, "three");
    assert!(!notice(&home, &["send", &to, "and now?"]).contains("with Esc"));
    let says = |state: &str| {
        let line = format!(r"printf '\033]7501;state={state}\033\\'");
        home.run(&["pane", "send", &to, &line, "--enter"]);
        eventually("it says so", || {
            let agents = home.run(&["agent", "list"]);
            agents["agents"][0]["state"] == state
        });
    };
    says("working");
    assert_eq!(open("four").1, "running");
    says("idle");

    // Nobody waits for it any more when the server is gone, so it does not open later.
    let opening = opens("four");
    // No command says that it waits, and one that asks for the same would take its place.
    thread::sleep(Duration::from_millis(500));
    assert!(!opening.is_finished(), "it waits for the link");
    server.kill();
    opening.join().unwrap();
    let _server = home.serve();
    eventually("the pane is back", || {
        home.kea(&["pane", "send", &to, "", "--enter"])
            .status
            .success()
    });
    let later = next("later", "three");
    assert_eq!(
        (&later["open"], &later["message"]),
        (&Value::Null, &json!(2))
    );
}
