//! What programs say that they do (OSC 7501), and `kea agents`.

use std::fs;

use serde_json::{Value, json};

use crate::client::{Home, eventually};
use crate::remote::Near;
use crate::screens::{home, shows};
use crate::workers::tab;

/// Writes each line that it reads, as `printf` understands it, and then says so on the screen.
const SAYS: &str = r#"stty -echo; n=0; echo ready
while read -r line; do n=$((n+1)); printf "$line"; echo "said $n"; done"#;

fn say(home: &Home, pane: u64, line: &str) {
    home.run(&["pane", "send", &pane.to_string(), line, "--enter"]);
}

/// The agents without the time.
fn agents(home: &Home) -> Vec<Value> {
    let mut agents = home.run(&["agents"])["agents"].as_array().unwrap().clone();
    for agent in &mut agents {
        agent.as_object_mut().unwrap().remove("since");
    }
    agents
}

#[test]
fn each_status_is_listed_until_the_program_ends() {
    let (home, _server) = home();
    tab(&home, "sleep 1000");
    let pane = tab(&home, SAYS);
    shows(&home, pane, "ready");
    assert_eq!(agents(&home), [] as [Value; 0]);
    let long = "x".repeat(100_000);
    let cases = [
        ("state=idle:app=pi", json!({"state": "idle", "app": "pi"})),
        // As the hooks of Claude Code send it.
        (
            "state=working:app=claude-code:title=a2VhQG1haW4=:msg=aGk=",
            json!({"state": "working", "app": "claude-code"}),
        ),
        (
            "state=blocked:app=claude-code:kind=permission:msg=bHMgLWw=",
            json!({"state": "blocked", "kind": "permission", "app": "claude-code", "asks": "ls -l"}),
        ),
        (
            "state=blocked:kind=question",
            json!({"state": "blocked", "kind": "question"}),
        ),
        (
            "state=blocked:kind=auth",
            json!({"state": "blocked", "kind": "auth"}),
        ),
        ("state=blocked", json!({"state": "blocked"})),
        ("state=done", json!({"state": "done"})),
        ("state=error", json!({"state": "error"})),
    ];
    let mut said = 0;
    let mut say = |report: &str| {
        say(&home, pane, &format!(r"\033]7501;{report}\033\\"));
        said += 1;
        shows(&home, pane, &format!("said {said}"));
        agents(&home)
    };
    let mut last = Value::Null;
    for (report, status) in cases {
        let found = say(report);
        assert_eq!(found.len(), 1, "{report}: {found:?}");
        last = found[0].clone();
        assert_eq!(
            (&last["pane"], &last["name"]),
            (&json!(pane), &json!("shop"))
        );
        for (field, value) in status.as_object().unwrap() {
            assert_eq!(&last[field], value, "{report}");
        }
        for optional in ["kind", "app", "asks"] {
            assert_eq!(last.get(optional), status.get(optional), "{report}");
        }
    }
    // A helper of the agent, and what is no report.
    for other in [
        "state=working:id=agent/1",
        "state=dancing",
        "working",
        "",
        "state",
    ] {
        assert_eq!(say(other), [last.clone()], "{other}");
    }
    // One that is far too long. The line of a terminal is shorter, so the program makes it.
    fs::write(
        home.path.join("long"),
        format!("\x1b]7501;state=idle:msg={long}\x1b\\"),
    )
    .unwrap();
    let too_long = tab(&home, r#"cat "$0long"; echo; echo done; sleep 1000"#);
    shows(&home, too_long, "done");
    assert_eq!(agents(&home), [last]);
    assert_eq!(say("state=clear"), [] as [Value; 0]);

    assert_eq!(say("state=working").len(), 1);
    home.run(&["pane", "press", &pane.to_string(), "ctrl+d"]);
    eventually("it goes with its program", || agents(&home).is_empty());
}

#[test]
fn a_model_shows_with_the_status_and_goes_with_it() {
    let (home, _server) = home();
    let pane = tab(&home, SAYS);
    shows(&home, pane, "ready");
    let at = pane.to_string();
    let model = |name: &str| home.kea(&["agent", "model", name, "--pane", &at]);
    let shown = || agents(&home).first().map(|agent| agent["model"].clone());
    let status = |state: &str, said: u64| {
        say(&home, pane, &format!(r"\033]7501;state={state}\033\\"));
        shows(&home, pane, &format!("said {said}"));
    };
    // A link can say it before its program has a status.
    assert!(model("Opus 5.6").status.success());
    status("idle", 1);
    assert_eq!(shown(), Some(json!("Opus 5.6")));
    // What would turn the text of the window, or take the whole card.
    for odd in ["a\u{202e}b", &"x".repeat(41)] {
        assert!(!model(odd).status.success(), "{odd:?}");
    }
    assert!(model("GPT-5.4").status.success());
    assert_eq!(shown(), Some(json!("GPT-5.4")));
    // The next agent in this pane does not have the model of the one before.
    status("clear", 2);
    status("idle", 3);
    assert_eq!(shown(), Some(Value::Null));
}

#[test]
fn how_full_a_conversation_is_goes_with_it_and_is_never_said_as_0() {
    let (home, server) = home();
    let pane = tab(&home, SAYS);
    shows(&home, pane, "ready");
    let at = pane.to_string();
    let context = |more: &[&str]| {
        let out = home.kea(&[&["agent", "context", "--pane", &at], more].concat());
        out.status.success()
    };
    let shown = || agents(&home).first().map(|agent| agent["context"].clone());
    say(&home, pane, r"\033]7501;state=idle\033\\");
    shows(&home, pane, "said 1");
    assert_eq!(shown(), Some(Value::Null));
    assert!(context(&["--tokens", "150000", "--window", "200000"]));
    let full = json!({"tokens": 150_000, "window": 200_000, "percent": 75});
    assert_eq!(shown(), Some(full.clone()));
    // What is no fill changes nothing.
    for odd in [
        &["--tokens", "0", "--window", "200000"][..],
        &["--tokens", "5", "--window", "0"],
        &["--tokens", "18446744073709551615", "--window", "200000"],
        &["--tokens", "5"],
    ] {
        assert!(!context(odd), "{odd:?}");
    }
    assert_eq!(shown(), Some(full));
    // A new conversation of the same agent, and then one that a smaller model has now.
    assert!(context(&[]));
    assert_eq!(shown(), Some(Value::Null));
    assert!(context(&["--tokens", "300000", "--window", "200000"]));
    assert_eq!(shown().unwrap()["percent"], json!(100));

    // The next server does not know it until the link says it again.
    server.kill();
    let _server = home.serve();
    assert_eq!(shown(), Some(Value::Null));
    assert!(context(&["--tokens", "1000", "--window", "200000"]));
    assert_eq!(shown().unwrap()["percent"], json!(1));
    // The next agent in this pane does not have the number of the one before.
    say(&home, pane, r"\033]7501;state=clear\033\\");
    say(&home, pane, r"\033]7501;state=idle\033\\");
    shows(&home, pane, "said 3");
    assert_eq!(shown(), Some(Value::Null));
}

#[test]
fn a_status_in_two_writes_outlives_the_server_and_is_seen_from_another_machine() {
    let (home, server) = home();
    let script = r#"printf '\033]7501;state=blo'; sleep 0.3; printf 'cked:kind=question:app=pi:msg=V2hpY2g/\033\\'
        echo said; until [ -e "$0go" ]; do sleep 0.02; done
        printf '\033]7501;state=done\033\\'; echo > "$0gone"; sleep 1000"#;
    let pane = tab(&home, script);
    shows(&home, pane, "said");
    let before = home.run(&["agents"]);
    assert_eq!(before["agents"][0]["state"], json!("blocked"));
    let since = before["agents"][0]["since"].as_u64().unwrap();
    server.kill();
    // The first answer of the new server already has it.
    let server = home.serve();
    let after = home.run(&["agents"]);
    // The two clocks are read apart, so a second can be between them.
    let again = after["agents"][0]["since"].as_u64().unwrap();
    assert!(again.abs_diff(since) <= 1, "{since} {again}");
    assert_eq!(after["agents"][0]["kind"], json!("question"));
    assert_eq!(after["agents"][0]["app"], json!("pi"));
    assert_eq!(after["agents"][0]["asks"], json!("Which?"));
    server.kill();
    fs::write(home.path.join("go"), "").unwrap();
    eventually("it wrote", || home.path.join("gone").exists());
    let _server = home.serve();
    let near = Near::new(&home, &["pc"]);
    let far = near.run(&["agents"]);
    assert_eq!(far["agents"][0]["state"], json!("done"));
}
