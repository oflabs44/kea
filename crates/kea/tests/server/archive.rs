//! Putting a project away, and bringing it back whole.

use std::fs;

use serde_json::{Value, json};

use crate::client::{Home, eventually};
use crate::editor::{Editors, neovims};
use crate::messages::DOES;
use crate::screens::home;
use crate::tasks::{agent, between, lines, says};

fn ids(home: &Home, more: &[&str]) -> Vec<Value> {
    let list = home.run(&[&["project", "list"], more].concat())["projects"].take();
    let all = list.as_array().unwrap().iter();
    all.map(|one| one["name"].clone()).collect()
}

fn tasks(home: &Home, more: &[&str]) -> Vec<Value> {
    let list = home.run(&[&["task", "list"], more].concat())["tasks"].take();
    list.as_array().unwrap().clone()
}

fn stage(home: &Home) -> Value {
    home.run(&["project", "show", "shop"])["project"]["stage"].take()
}

#[test]
fn an_archived_project_comes_back_whole() {
    let (home, _server) = home();
    home.run(&["project", "new", "--local", "bar"]);
    home.run(&["project", "move", "shop", "--after", "bar"]);
    let (lead, helper) = (agent(&home), agent(&home));
    home.run(&["pane", "orchestrator", &lead.to_string()]);
    let prices = between(&home, lead, helper, "Prices");
    home.run(&["task", "reply", &prices.to_string(), "Half of them"]);
    home.run(&["task", "create", "Later", "--project", "shop"]);
    // One of another project does a task of this one.
    let far = home.run(&["tab", "new", "bar", "--", "sh", "-c", DOES, &home.mark()]);
    let far = far["pane"].as_u64().unwrap();
    crate::tasks::does(&home, far, "message next --timeout 0");
    crate::messages::is_linked(&home, far);
    between(&home, lead, far, "Far");
    let notes = home.run(&["project", "notes", "shop"])["notes_folder"].take();
    let before = tasks(&home, &["--project", "shop"]);

    let (_, reason, why) = home.fails(&["project", "archive", "shop"]);
    assert_eq!(reason, "not_empty", "{why}");
    let asked = home.run(&["project", "archive", "shop", "--open", "ask"]);
    assert_eq!(asked["panes"], json!([lead, helper]));
    assert_eq!(stage(&home), Value::Null);

    // The orchestrator does it from its own pane, and is one of those that end.
    let own = "\"$KEA_BIN\" project archive shop --open end";
    home.run(&["pane", "send", &lead.to_string(), own, "--enter"]);
    eventually("it is archived", || stage(&home) == "archived");
    assert_eq!(ids(&home, &[]), ["bar"]);
    assert_eq!(ids(&home, &["--archived"]), ["shop"]);
    assert_eq!(tasks(&home, &[]), [] as [Value; 0]);
    let heard = lines(&home, far);
    assert!(
        heard
            .iter()
            .any(|line| line.contains("archived now, so stop")),
        "{heard:?}"
    );

    // What is in it can be read.
    let shown = home.run(&["project", "show", "shop"])["project"].take();
    assert_eq!((&shown["tabs"], &shown["hidden"]), (&json!([]), &json!([])));
    assert_eq!(shown["notes_folder"], notes);
    let kept = tasks(&home, &["--project", "shop"]);
    let states = |all: &[Value]| {
        let all = all.iter();
        all.map(|one| {
            (
                one["id"].clone(),
                one["state"].clone(),
                one["entries"].clone(),
            )
        })
        .collect::<Vec<_>>()
    };
    assert_eq!(states(&kept), states(&before));
    let read = home.run(&["task", "read", &prices.to_string()]);
    assert_eq!(read["thread"][0]["text"], "Half of them");
    home.run(&["conversation", "list", "shop"]);

    // Nothing begins or changes in it, and nothing makes a second one.
    let folder = home.mark();
    let prices = prices.to_string();
    for refused in [
        &["project", "open", &folder][..],
        &["tab", "new", "shop"],
        &["task", "create", "New", "--project", "shop"],
        &["task", "reply", &prices, "Hello"],
        &["task", "cancel", &prices],
        &["project", "local", "shop", "--off"],
    ] {
        let (_, reason, why) = home.fails(refused);
        assert_eq!(reason, "archived", "{refused:?}: {why}");
        assert!(why.contains("kea project unarchive \"shop\""), "{why}");
    }
    let (_, reason, why) = home.fails(&["project", "new", "--local", "shop"]);
    assert_eq!(reason, "name_taken");
    assert!(why.contains("kea project unarchive"), "{why}");

    let back = home.run(&["project", "unarchive", "shop"]);
    assert_eq!(ids(&home, &[]), ["bar", "shop"]);
    assert_eq!(
        states(&tasks(&home, &["--project", "shop"])),
        states(&before)
    );
    let shown = home.run(&["project", "show", "shop"])["project"].take();
    assert_eq!(shown["orchestrator"], back["pane"]);
    assert_eq!(shown["tabs"].as_array().unwrap().len(), 1);
    home.run(&[
        "pane",
        "start",
        &back["pane"].to_string(),
        "--",
        "sh",
        "-c",
        DOES,
        &home.mark(),
    ]);
    let (_, reason, _) = home.fails(&["project", "unarchive", "shop"]);
    assert_eq!(reason, "invalid_params");
    // Nobody hears that the agents ended.
    let told = home.run(&["notify", "list"])["notifications"].take();
    assert_eq!(told, json!([]));
}

#[test]
fn what_nobody_knew_of_stays_open() {
    let (home, _server) = home();
    let first = agent(&home);
    says(&home, first, "working");
    eventually("it works", || {
        let asked = home.run(&["project", "archive", "shop", "--open", "ask"]);
        asked["why"] == json!(["is working"])
    });
    let mut client = home.client();
    let known = json!({"project": "shop", "open": "end", "panes": [first], "seen": []});
    let kept = client.call("project.archive", known).unwrap().result;
    assert_eq!(kept["busy"], json!([first]));
    assert_eq!(stage(&home), Value::Null);
}

/// The computer went off in the middle of it, or another one put the project away while this one was off.
#[test]
fn a_project_on_its_way_is_archived_after_a_new_start() {
    let (home, server) = home();
    agent(&home);
    server.kill();
    home.change_state(|state| state["projects"][0]["stage"] = json!("archiving"));
    let _server = home.serve();
    eventually("it is archived", || stage(&home) == "archived");
    assert_eq!(ids(&home, &[]), [] as [Value; 0]);
}

#[test]
fn text_that_is_not_saved_keeps_a_project_here() {
    for folder in neovims() {
        let mut editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        editors.press(&pane, &["i", "h", "i", "escape"]);
        let archive = |editors: &Editors, more: &[&str]| {
            (editors.home).call(&[&["project", "archive", "shop", "--open"], more].concat())
        };
        let mut asked = Value::Null;
        eventually("the text is not saved", || {
            asked = archive(&editors, &["ask"]);
            asked["buffers"].is_array()
        });
        // Nobody named it.
        assert_eq!(archive(&editors, &["end"])["files"], asked["files"]);
        assert_eq!(stage(&editors.home), Value::Null);

        // Another computer did it. The text is safe, and the person hears why the project is still here.
        editors.kill_server();
        (editors.home).change_state(|state| state["projects"][0]["stage"] = json!("archiving"));
        editors.serve(env!("CARGO_BIN_EXE_kea"));
        let home = &editors.home;
        eventually("the person hears it", || {
            let told = home.run(&["notify", "list"])["notifications"].to_string();
            told.contains("shop is archived, but not here yet") && told.contains("a.txt")
        });
        assert_eq!(ids(home, &[]), ["shop"]);
        editors.type_text(&pane, ":w");
        editors.press(&pane, &["enter"]);
        eventually("it is archived", || stage(home) == "archived");
        let file = fs::read_to_string(home.path.join("shop/a.txt")).unwrap();
        assert!(file.starts_with("hiline 1\n"), "{file}");
    }
}
