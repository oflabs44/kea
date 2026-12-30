//! Closing a pane, a tab, or a project for good, and what one hears before.

use serde_json::{Value, json};

use crate::client::{Home, eventually};
use crate::editor::{Editors, neovims};
use crate::messages::DOES;
use crate::screens::home;
use crate::tasks::{agent, between, lines, says};
use crate::workers::tab;

fn state(home: &Home, pane: u64) -> Option<Value> {
    let all = home.run(&["agent", "list"])["agents"].take();
    let all = all.as_array().unwrap().iter();
    let own = all.filter(|one| one["pane"] == pane);
    own.map(|one| one["state"].clone()).next()
}

/// The pane says this of itself, and the server knows it.
fn is(home: &Home, pane: u64, status: &str) {
    says(home, pane, status);
    let status = status.split(':').next().unwrap();
    eventually("the server knows it", || {
        state(home, pane) == Some(json!(status))
    });
}

fn close(home: &Home, pane: u64, busy: &str) -> Value {
    home.run(&["pane", "close", &pane.to_string(), "--busy", busy])
}

fn is_there(home: &Home, pane: u64) -> bool {
    let state = home.client().state();
    let mut projects = state.projects.iter();
    projects.any(|project| {
        let tabs = project.tabs.iter();
        let mut shown = tabs.flat_map(|tab| crate::panes(&tab.layout, None));
        let mut hidden = project.hidden.iter();
        shown.any(|one| one.id.0 == pane) || hidden.any(|one| one.pane.id.0 == pane)
    })
}

#[test]
fn an_agent_that_rests_ends_and_one_that_does_something_is_named_first() {
    let (home, _server) = home();
    let rests = agent(&home);
    is(&home, rests, "done");
    assert_eq!(close(&home, rests, "ask"), json!({"closed": "ended"}));
    assert!(!is_there(&home, rests));

    let works = agent(&home);
    for (status, why) in [("working", "is working"), ("blocked", "waits for you")] {
        is(&home, works, status);
        let kept = json!({"closed": "kept", "panes": [works], "busy": [works], "why": [why]});
        assert_eq!(close(&home, works, "ask"), kept);
        assert!(is_there(&home, works));
    }
    assert_eq!(close(&home, works, "hide"), json!({"closed": "hidden"}));
    // A hidden one has no tab that could go, and ends as well.
    assert_eq!(close(&home, works, "ask")["closed"], "kept");
    assert_eq!(close(&home, works, "end"), json!({"closed": "ended"}));
    assert!(!is_there(&home, works));
}

#[test]
fn who_has_an_open_task_or_helpers_does_not_rest() {
    let (home, _server) = home();
    let (lead, helper) = (agent(&home), agent(&home));
    between(&home, lead, helper, "Prices");
    is(&home, lead, "done");
    is(&home, helper, "done");
    let why = |pane| close(&home, pane, "ask")["why"].take();
    assert_eq!(why(lead), json!(["has a helper, which goes on"]));
    assert_eq!(why(helper), json!(["has a task that is not done"]));
    assert_eq!(close(&home, lead, "end"), json!({"closed": "ended"}));
    assert!(is_there(&home, helper));
}

#[test]
fn a_tab_closes_whole_or_not_at_all() {
    let (home, _server) = home();
    let pane = tab(&home, DOES);
    let state = home.client().state();
    let id = state.projects[0].tabs.last().unwrap().id.0.to_string();
    let empty = home.run(&["split", &pane.to_string(), "--app", "empty"])["pane"]
        .as_u64()
        .unwrap();
    let kept = home.run(&["tab", "close", &id, "--busy", "ask"]);
    let nothing = json!({"ended": [], "hidden": [], "busy": [pane], "why": ["still runs"]});
    assert_eq!(kept, nothing);
    assert!(is_there(&home, empty));
    let closed = home.run(&["tab", "close", &id, "--busy", "end"]);
    assert_eq!(closed, json!({"ended": [pane, empty], "hidden": []}));
}

#[test]
fn text_that_is_not_saved_goes_only_when_it_was_named() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        editors.press(&pane, &["i", "h", "i", "escape"]);
        let close = |more: &[&str]| {
            let args = [&["pane", "close", &pane[..], "--busy"], more].concat();
            editors.home.call(&args)
        };
        let mut kept = Value::Null;
        eventually("the text is not saved", || {
            kept = close(&["ask"]);
            kept["closed"] == "kept"
        });
        let why = kept["why"][0].as_str().unwrap();
        assert!(why.starts_with("has text that is not saved: "), "{why}");
        assert_eq!(kept["files"].as_array().unwrap().len(), 1);
        // Nobody named it.
        assert_eq!(close(&["end"])["closed"], "kept");
        let project = [
            "project",
            "remove",
            "shop",
            "--delete-all-data",
            "--open",
            "end",
        ];
        assert_eq!(editors.home.call(&project)["files"], kept["files"]);
        assert!(is_there(&editors.home, pane.parse().unwrap()));

        let buffer = kept["buffers"].to_string();
        let ended = close(&["end", "--unsaved", "drop", "--buffers", &buffer]);
        assert_eq!(ended, json!({"closed": "ended"}));
        let file = std::fs::read_to_string(editors.home.path.join("shop/a.txt"));
        assert!(file.unwrap().starts_with("line 1\n"));
    }
}

#[test]
fn a_project_goes_with_its_panes_its_tasks_and_its_notes() {
    let (home, _server) = home();
    // Else its notes are in a folder with code, and stay.
    home.run(&["folder", "remove", "shop", &home.mark()]);
    let (lead, helper) = (agent(&home), agent(&home));
    is(&home, lead, "working");
    between(&home, lead, helper, "Prices");
    home.run(&["task", "new", "Tests", "--project", "shop"]);
    home.run(&["pane", "hide", &helper.to_string()]);
    // One of another project does a task of this one.
    home.run(&["project", "new", "--local", "bar"]);
    let far = home.run(&["tab", "new", "bar", "--", "sh", "-c", DOES, &home.mark()]);
    let far = far["pane"].as_u64().unwrap();
    crate::tasks::does(&home, far, "message next --timeout 0");
    crate::messages::is_linked(&home, far);
    between(&home, lead, far, "Far");
    let notes = home.run(&["project", "notes", "shop"])["notes_folder"].take();

    let asked = home.run(&["project", "remove", "shop", "--open", "ask"]);
    let why = asked["why"].as_array().unwrap();
    // The helper in the project goes too, so only the other one goes on.
    assert!(
        why.contains(&json!("is working, and has a helper, which goes on")),
        "{asked}"
    );
    assert_eq!(
        home.run(&["task", "list"])["tasks"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(is_there(&home, lead) && is_there(&home, helper));

    let gone = home.run(&[
        "project",
        "remove",
        "shop",
        "--delete-all-data",
        "--open",
        "end",
    ]);
    assert_eq!(gone, json!({}));
    let state = home.client().state();
    assert_eq!(state.projects.len(), 1);
    assert_eq!(home.run(&["task", "list"]), json!({"tasks": []}));
    assert!(!std::path::Path::new(notes.as_str().unwrap()).exists());
    let heard = lines(&home, far);
    assert!(
        heard.iter().any(|line| line.contains("is cancelled")),
        "{heard:?}"
    );
}

#[test]
fn a_project_whose_editor_does_not_end_keeps_its_tasks() {
    for folder in neovims() {
        let editors = Editors::new(&folder);
        let pane = editors.edit("shop/a.txt", &[]);
        editors.type_text(&pane, ":execute 'terminal echo runs-here; sleep 1000'");
        editors.press(&pane, &["enter"]);
        eventually("the terminal is there", || {
            let captured = editors.capture(&pane);
            let rows = crate::editor::rows(&captured);
            rows.iter()
                .any(|row| row.contains("runs-here") && !row.contains("sleep"))
        });
        let home = &editors.home;
        home.call(&["task", "new", "Tests", "--project", "shop"]);
        home.fails(&[
            "project",
            "remove",
            "shop",
            "--delete-all-data",
            "--open",
            "end",
        ]);
        let tasks = home.call(&["task", "list"])["tasks"].take();
        assert_eq!(tasks.as_array().unwrap().len(), 1);
        assert_eq!(home.client().state().projects.len(), 1);
    }
}

#[test]
fn what_came_since_the_question_ends_only_after_a_new_one() {
    let (home, _server) = home();
    let first = agent(&home);
    is(&home, first, "done");
    let asked = home.run(&["project", "remove", "shop", "--open", "ask"]);
    assert_eq!(
        (&asked["panes"], &asked["busy"]),
        (&json!([first]), &json!([]))
    );
    let mut client = home.client();
    let mut end = |command: &str, args: Value| {
        let answer = client.call(command, args).unwrap();
        Value::Object(answer.result)
    };

    // It began to work.
    is(&home, first, "working");
    let known = json!({"project": "shop", "delete_all_data": true, "open": "end", "panes": [first], "seen": []});
    assert_eq!(end("project.remove", known)["why"], json!(["is working"]));
    let known = json!({"pane": first, "busy": "end", "seen": []});
    assert_eq!(end("pane.close", known)["closed"], "kept");

    // Another one opened.
    let second = tab(&home, DOES);
    let known = json!({"project": "shop", "delete_all_data": true, "open": "end", "panes": [first], "seen": [first, second]});
    assert_eq!(
        end("project.remove", known)["panes"],
        json!([first, second])
    );
    assert!(is_there(&home, first) && is_there(&home, second));
    let known = json!({
        "project": "shop", "delete_all_data": true, "open": "end", "panes": [first, second], "seen": [first, second],
    });
    assert_eq!(end("project.remove", known), json!({}));
}
