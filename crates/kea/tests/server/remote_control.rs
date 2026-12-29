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
        why.contains("off for the project, but this conversation is still connected: a dialog"),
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
    let (_, reason, why) = home.fails(&["project", "remote-control", "shop", "off"]);
    assert_eq!(reason, "no_link");
    assert!(why.contains("does not know if"), "{why}");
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
