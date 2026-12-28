//! `kea notify`: something for the person, from anybody.

use std::fs;

use serde_json::{Value, json};

use crate::client::{Home, eventually};
use crate::screens::home;
use crate::workers::tab;

/// Does each line that it reads.
pub const DOES: &str = r#"while read -r line; do eval "$line"; done"#;

/// What a command of Kea says in this pane.
pub fn says(home: &Home, pane: u64, command: &str) -> Value {
    let file = home.path.join("said");
    let _ = fs::remove_file(&file);
    let to = file.display();
    let line = format!(r#""$KEA_BIN" {command} --json >'{to}.new' 2>&1; mv '{to}.new' '{to}'"#);
    home.run(&["pane", "send", &pane.to_string(), &line, "--enter"]);
    eventually("the command ends", || file.exists());
    serde_json::from_slice(&fs::read(&file).unwrap()).unwrap()
}

pub fn list(home: &Home) -> Vec<Value> {
    let all = home.run(&["notify", "list", "--last", "100"])["notifications"].clone();
    serde_json::from_value(all).unwrap()
}

/// The command of its first action.
pub fn words(one: &Value) -> Vec<String> {
    serde_json::from_value(one["actions"][0]["command"].clone()).unwrap()
}

#[test]
fn the_server_knows_the_sender_and_keeps_the_list_over_a_restart() {
    let (home, server) = home();
    let (build, other) = (tab(&home, DOES), tab(&home, DOES));
    let sent = r#"notify "It failed" --key build --level error --action "Show it = edit /srv/a.rs --line 3""#;
    assert_eq!(says(&home, build, sent)["notification"], 1);
    assert_eq!(
        says(&home, other, "notify Other --key build")["notification"],
        2
    );
    let first = &list(&home)[0];
    assert_eq!(first["from"], json!({"who": "pane", "pane": build}));
    let action = json!([{"label": "Show it", "command": ["edit", "/srv/a.rs", "--line", "3"]}]);
    assert_eq!(
        (&first["actions"], &first["state"]),
        (&action, &json!("new"))
    );

    home.run(&["notify", "mark", "[1,2]"]);
    home.run(&["notify", "mark", "[1]", "--action", "1"]);
    assert_eq!(home.fails(&["notify", "mark", "[2]", "--action", "1"]).0, 1);
    home.run(&["notify", "dismiss", "2"]);

    server.kill();
    let _server = home.serve();
    let states = |home: &Home| -> Vec<Value> {
        let all = list(home).into_iter();
        all.map(|one| json!([one["id"], one["state"], one["title"], one["times"]]))
            .collect()
    };
    let kept = [
        json!([1, "done", "It failed", 1]),
        json!([2, "dismissed", "Other", 1]),
    ];
    assert_eq!(states(&home), kept);
    eventually("the panes are back", || {
        let sent = ["pane", "send", &build.to_string(), "", "--enter"];
        home.kea(&sent).status.success()
    });
    // The same key: the same number, and new again.
    assert_eq!(
        says(&home, build, r#"notify "It failed" --key build"#)["notification"],
        1
    );
    let kept = [
        json!([2, "dismissed", "Other", 1]),
        json!([1, "new", "It failed", 2]),
    ];
    assert_eq!(states(&home), kept);
    assert_eq!(home.run(&["notify", "From outside"])["notification"], 3);
    assert_eq!(list(&home)[2]["from"], json!({"who": "unknown"}));
}

#[test]
fn no_text_hides_something_and_an_action_is_a_command_of_the_server() {
    let (home, _server) = home();
    let long = "x".repeat(2000);
    home.run(&["notify", "a\u{202e}b\x1b[2K\nsecond", "--text", &long]);
    let one = &list(&home)[0];
    assert_eq!(one["title"], "a\u{fffd}b\u{fffd}[2K");
    let text = one["text"].as_str().unwrap();
    assert!(text.chars().count() == 1000 && text.ends_with('…'));

    // The raw output keeps its lines, and is not in what each client gets.
    let output = format!("a\tb\n\x1b[31mred\n{}", "x".repeat(20_000));
    let file = home.path.join("output");
    fs::write(&file, output).unwrap();
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    kea.args(["notify", "It failed", "--details", "-"])
        .stdin(fs::File::open(&file).unwrap());
    assert!(kea.output().unwrap().status.success());
    let details = home.run(&["notify", "show", "2"])["details"].clone();
    let details = details.as_str().unwrap();
    assert!(details.starts_with("a\tb\n\u{fffd}[31mred\nxxx") && details.ends_with("x\n…"));
    assert!(details.len() < 17 << 10);
    let one = &list(&home)[1];
    assert_eq!(
        (&one["has_details"], &one["details"]),
        (&json!(true), &Value::Null)
    );
    home.run(&["notify", "dismiss", "2"]);
    assert_eq!(home.fails(&["notify", "show", "1"]).0, 1);

    let action = |action: &str| home.kea(&["notify", "x", "--action", action]);
    for wrong in [
        "edit 1 /srv/a.rs",
        "= edit 1 /srv/a.rs",
        "Show = ",
        "Show = nothing",
        "Show = settings set font.size 3",
        "Show = edit 1",
        "Show = edit 1 /srv/a.rs --lin 3",
        "Show = send 3 'a\u{202e}b'",
        "A label that is much longer than a button = project list",
        &format!("Show = send 3 {long}"),
    ] {
        let out = action(wrong);
        assert!(!out.status.success(), "{wrong}");
    }
    assert_eq!(list(&home).len(), 2);
    // The window does it later, in another folder.
    let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
    kea.current_dir("/usr")
        .args(["notify", "x", "--action", "Show = edit 1 bin/sh --line 2"]);
    assert!(kea.output().unwrap().status.success());
    let command = json!(["edit", "1", "/usr/bin/sh", "--line", "2"]);
    assert_eq!(list(&home)[2]["actions"][0]["command"], command);
}

#[test]
fn a_loud_sender_takes_nothing_of_another_one_away() {
    let (home, _server) = home();
    let pane = tab(&home, DOES);
    says(&home, pane, "notify quiet");
    let mut client = home.client();
    for at in 0..25 {
        client
            .call("notify.send", json!({"title": format!("loud {at}")}))
            .unwrap();
    }
    let titles: Vec<_> = list(&home)
        .into_iter()
        .map(|one| one["title"].clone())
        .collect();
    assert_eq!(
        (titles.len(), &titles[0], &titles[1]),
        (21, &json!("quiet"), &json!("loud 5"))
    );
    // Who does not ask for more gets the newest ones, and hears that there are others.
    let out = home.kea(&["notify", "list"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("loud 24") && !text.contains("quiet"),
        "{text}"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("the last 20 of 21"));
}

#[test]
fn a_client_gets_the_list_only_when_it_changed() {
    let (home, _server) = home();
    let mut client = home.client();
    home.run(&["notify", "one"]);
    let all = client.subscribe(None);
    assert_eq!(all.notifications.unwrap()[0].title, "one");
    home.run(&["project", "new", "--local", "other"]);
    assert_eq!(client.changed().notifications, None);
    home.run(&["notify", "dismiss", "1"]);
    assert!(client.changed().notifications.is_some());
}

#[test]
fn a_question_that_waits_is_in_the_list_and_a_full_disk_holds_nothing_up() {
    let (home, server) = home();
    let _window = server.client();
    let pane = tab(
        &home,
        "echo yes | \"$KEA_BIN\" pick show --title 'Go on?'; sleep 1000",
    );
    eventually("the question waits", || !list(&home).is_empty());
    let one = &list(&home)[0];
    assert_eq!(
        (&one["pane"], &one["title"]),
        (&json!(pane), &json!("Go on?"))
    );

    let (new, _full) = home.stop_disk();
    fs::hard_link(&new, home.folder().join("notifications.json.new")).unwrap();
    let out = home.kea(&["notify", "The disk is full"]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("not on the disk"),
        "{out:?}"
    );
    assert_eq!(list(&home)[0]["title"], "The disk is full");
    // So that the server can end.
    fs::remove_file(new).unwrap();
    fs::remove_file(home.folder().join("notifications.json.new")).unwrap();
}
