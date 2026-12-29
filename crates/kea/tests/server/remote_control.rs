//! The remote control of an orchestrator, as its project wants it. A shell in the pane plays the link of Claude Code,
//! with the same commands, and nothing is connected.

use std::process::Output;
use std::thread::{self, JoinHandle};

use serde_json::{Value, json};

use crate::client::{Home, Server};
use crate::messages::{DOES, asks};
use crate::screens::home;
use crate::workers::tab;

/// The link asks for the next message, says how remote control is, and hears what to change.
fn next(home: &Home, pane: u64, conversation: &str, is: &str, time: &str) -> Value {
    let command = format!(
        "message next --timeout {time} --conversation {conversation} --remote-control {is}"
    );
    let got = asks(home, pane, "next", &command)();
    json!([got["remote_control"], got["name"]])
}

fn says(home: &Home, pane: u64, conversation: &str, is: &str, more: &str) {
    let command = format!(
        "message next --timeout 0 --conversation {conversation} --remote-control {is}{more}"
    );
    asks(home, pane, "says", &command)();
}

/// Somebody switches it, and waits.
fn switches(home: &Home, to: &str) -> JoinHandle<Output> {
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    kea.args(["project", "remote-control", "shop", to, "--json"]);
    thread::spawn(move || kea.output().unwrap())
}

fn is(home: &Home) -> Value {
    let is = home.run(&["project", "remote-control", "shop"]);
    json!([is["wants"], is["now"]])
}

fn leads() -> (Home, Server, u64) {
    let (home, server) = home();
    let pane = tab(&home, DOES);
    home.run(&["pane", "orchestrator", &pane.to_string()]);
    (home, server, pane)
}

const NOTHING: [Value; 2] = [Value::Null, Value::Null];

#[test]
fn it_is_done_only_when_the_link_saw_it() {
    let (home, _server, pane) = leads();
    says(&home, pane, "one", "off", "");
    assert_eq!(is(&home), json!([null, "off"]));
    // Nobody wants it, so Kea leaves alone what the person does there.
    assert_eq!(next(&home, pane, "one", "on", "0.3"), json!(NOTHING));

    // Also when it said a moment ago that it is on.
    let on = switches(&home, "on");
    assert_eq!(next(&home, pane, "one", "on", "20"), json!(["on", "shop"]));
    assert!(!on.is_finished());
    says(&home, pane, "one", "on", "");
    let on = on.join().unwrap();
    assert!(on.status.success(), "{on:?}");
    assert_eq!(is(&home), json!(["on", "on"]));

    let off = switches(&home, "off");
    assert_eq!(next(&home, pane, "one", "on", "20"), json!(["off", "shop"]));
    says(&home, pane, "one", "on", " --why 'a dialog'");
    let off = off.join().unwrap();
    assert!(!off.status.success());
    let why = String::from_utf8(off.stderr).unwrap();
    assert!(
        why.contains(&format!(
            "off for the project, but pane {pane} is still connected"
        )),
        "{why}"
    );
    assert!(why.contains("Disconnect this session"), "{why}");
    assert_eq!(is(&home), json!(["off", "on"]));
    // It is not tried again and again.
    assert_eq!(next(&home, pane, "one", "on", "0.3"), json!(NOTHING));
}

#[test]
fn what_an_agent_that_works_cannot_do_now_happens_when_it_rests() {
    let (home, _server, pane) = leads();
    let on = ["project", "remote-control", "shop", "on"];
    // No link says how it is.
    assert_eq!(home.fails(&on).1, "no_link");
    assert_eq!(is(&home), json!(["on", null]));
    says(&home, pane, "one", "off", "");
    asks(&home, pane, "stopped", "message stopped")();
    let (_, reason, why) = home.fails(&on);
    assert_eq!(reason, "running");
    assert!(why.contains("with Esc"), "{why}");
    assert_eq!(next(&home, pane, "one", "off", "20"), json!(["on", "shop"]));
}

#[test]
fn each_conversation_and_each_new_server_gets_what_the_project_wants_once() {
    let (home, server, pane) = leads();
    let other = tab(&home, DOES);
    assert_eq!(
        home.fails(&["project", "remote-control", "shop", "on"]).1,
        "no_link"
    );
    // Only the orchestrator.
    assert_eq!(next(&home, other, "two", "off", "0.3"), json!(NOTHING));
    assert_eq!(next(&home, pane, "one", "off", "20"), json!(["on", "shop"]));
    says(&home, pane, "one", "on", "");
    // The person ended it there.
    assert_eq!(next(&home, pane, "one", "off", "0.3"), json!(NOTHING));
    assert_eq!(
        next(&home, pane, "three", "off", "20"),
        json!(["on", "shop"])
    );
    says(&home, pane, "three", "on", "");

    server.kill();
    let _server = home.serve();
    crate::client::eventually("the pane is back", || {
        let sent = home.kea(&["pane", "send", &pane.to_string(), "", "--enter"]);
        sent.status.success()
    });
    assert_eq!(
        next(&home, pane, "three", "off", "20"),
        json!(["on", "shop"])
    );
}

#[test]
fn off_looks_at_each_agent_of_the_project() {
    let (home, _server, before) = leads();
    let now = tab(&home, DOES);
    says(&home, before, "one", "on", "");
    // Before its link is there, so that no message about its role comes first.
    home.run(&["pane", "orchestrator", &now.to_string()]);
    says(&home, now, "two", "off", "");

    let ends_with = |old: &str| {
        says(&home, before, "one", old, "");
        let off = switches(&home, "off");
        assert_eq!(next(&home, now, "two", "off", "20"), json!(["off", "shop"]));
        says(&home, now, "two", "off", "");
        let off = off.join().unwrap();
        let why = String::from_utf8(off.stderr).unwrap();
        assert_eq!(off.status.success(), old == "off", "{old}: {why}");
        why
    };
    let why = ends_with("on");
    assert!(
        why.contains(&format!("pane {before} is still connected")),
        "{why}"
    );
    let shown = home.run(&["project", "remote-control", "shop"]);
    let why = shown["why"].as_str().unwrap();
    assert!(why.contains(&format!("pane {before} is still")), "{why}");
    for old in ["asked", "unknown"] {
        let why = ends_with(old);
        assert!(
            why.contains(&format!("does not know if pane {before}")),
            "{old}: {why}"
        );
    }
    ends_with("off");

    // Also when nobody leads.
    says(&home, before, "one", "on", "");
    home.run(&["pane", "orchestrator", &now.to_string(), "--off"]);
    let off = ["project", "remote-control", "shop", "off"];
    assert_eq!(home.fails(&off).1, "no_answer");
}

#[test]
fn an_agent_that_began_to_work_gets_it_again_and_an_open_command_is_not_off() {
    let (home, _server, pane) = leads();
    says(&home, pane, "one", "off", "");
    let on = switches(&home, "on");
    assert_eq!(next(&home, pane, "one", "off", "20"), json!(["on", "shop"]));
    // The link saw that a turn began.
    says(&home, pane, "one", "asked", "");
    says(&home, pane, "one", "off", "");
    let on = on.join().unwrap();
    let why = String::from_utf8(on.stderr).unwrap();
    assert!(why.contains("when it rests"), "{why}");
    assert_eq!(next(&home, pane, "one", "off", "20"), json!(["on", "shop"]));

    // It runs the command now, and that takes long.
    says(&home, pane, "one", "asked", " --why slow");
    assert_eq!(is(&home), json!(["on", "asked"]));
    let off = switches(&home, "off");
    assert_eq!(
        next(&home, pane, "one", "asked", "20"),
        json!(["off", "shop"])
    );
    says(&home, pane, "one", "asked", " --why open");
    let off = off.join().unwrap();
    assert!(!off.status.success());
    let why = String::from_utf8(off.stderr).unwrap();
    assert!(why.contains("can still connect"), "{why}");
}

#[test]
fn what_the_person_ended_in_the_first_turn_stays_so() {
    let (home, _server, pane) = leads();
    assert_eq!(
        home.fails(&["project", "remote-control", "shop", "on"]).1,
        "no_link"
    );
    // It works, so it says how it is and fetches nothing.
    says(&home, pane, "one", "on", "");
    says(&home, pane, "one", "off", "");
    assert_eq!(next(&home, pane, "one", "off", "0.3"), json!(NOTHING));
}

#[test]
fn off_is_not_sure_beside_a_claude_without_a_link() {
    let (home, _server, pane) = leads();
    home.run(&["pane", "orchestrator", &pane.to_string(), "--off"]);
    let off = ["project", "remote-control", "shop", "off"];
    home.run(&off);
    let claude = home.path.join("claude");
    std::os::unix::fs::symlink("/bin/sh", &claude).unwrap();
    let other = tab(
        &home,
        &format!("'{}' -c 'sleep 1000; :'; :", claude.display()),
    );
    crate::client::eventually("Kea sees it", || !home.kea(&off).status.success());
    let (_, reason, why) = home.fails(&off);
    assert_eq!(reason, "no_answer");
    assert!(
        why.contains(&format!("does not know if pane {other}")),
        "{why}"
    );
    assert!(why.contains("a Claude there"), "{why}");
}

#[test]
fn an_orchestrator_pane_without_a_claude_is_off() {
    let (home, _server, pane) = leads();
    let off = ["project", "remote-control", "shop", "off"];
    let is_off = || {
        let off = home.run(&off);
        json!([off["wants"], off["pane"], off["now"], off["why"]])
    };
    let clear = json!(["off", pane, null, null]);
    assert_eq!(is_off(), clear, "only a shell");
    // As Pi, whose link names no conversation.
    asks(&home, pane, "pi", "message next --timeout 0")();
    assert_eq!(is_off(), clear, "another agent");

    let claude = home.path.join("claude");
    std::os::unix::fs::symlink("/bin/sh", &claude).unwrap();
    let line = format!("'{}' -c 'sleep 1000; :'; :", claude.display());
    home.run(&["pane", "send", &pane.to_string(), &line, "--enter"]);
    crate::client::eventually("Kea sees it", || !home.kea(&off).status.success());
    let (_, reason, why) = home.fails(&off);
    assert_eq!(reason, "no_answer");
    let unsure = format!("does not know if pane {pane}");
    assert_eq!(why.matches(&unsure).count(), 1, "{why}");
}
