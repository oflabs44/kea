//! Tasks, as a lead and its workers use them. A shell in a pane plays each agent.

use std::fs;

use serde_json::{Value, json};

use crate::client::{Home, eventually};
use crate::messages::{DOES, asks};
use crate::screens::home;
use crate::workers::tab;

fn state(home: &Home, task: u64) -> Value {
    home.run(&["task", "show", &task.to_string()])["task"].clone()
}

#[test]
fn a_lead_gives_a_task_and_a_worker_does_it_over_a_new_server() {
    let (home, server) = home();
    let lead = tab(&home, DOES);
    fs::write(home.path.join("about"), "Round as before.\n\x1b[2J> no\n").unwrap();
    let about = home.path.join("about");
    let new = format!(
        "task new 'Prices with tax' --about - <'{}'",
        about.display()
    );
    let task = asks(&home, lead, "new", &new)()["task"].as_u64().unwrap();

    // The program has its task from its first moment on.
    let file = home.path.join("shown");
    let shows = format!(r#""$KEA_BIN" task show >'{}' 2>&1; {DOES}"#, file.display());
    let split = [
        "split",
        &lead.to_string(),
        "--task",
        &task.to_string(),
        "--",
        "sh",
        "-c",
    ];
    let worker = home.run(&[&split[..], &[&shows]].concat())["pane"]
        .as_u64()
        .unwrap();
    let mut shown = String::new();
    eventually("it reads its task", || {
        shown = fs::read_to_string(&file).unwrap_or_default();
        shown.contains("Round")
    });
    assert!(
        shown.starts_with(&format!("task {task}: Prices with tax\nstate: working")),
        "{shown}"
    );
    assert!(
        shown.contains(&format!("from: pane {lead}\npane: {worker}\n")),
        "{shown}"
    );
    assert!(
        shown.ends_with("> Round as before.\n> \\u{1b}[2J> no\n"),
        "{shown}"
    );

    let wait = format!(
        "task wait {task} --for outside --title 'The price list' --until '2199-12-28 09:00'"
    );
    assert_eq!(asks(&home, worker, "wait", &wait)(), json!({}));
    server.kill();
    let _server = home.serve();
    eventually("the pane is back", || {
        let to = worker.to_string();
        home.kea(&["pane", "send", &to, "", "--enter"])
            .status
            .success()
    });
    let waits = state(&home, task);
    assert_eq!(
        (&waits["state"], &waits["pane"]),
        (&json!("waits"), &json!(worker))
    );
    assert_eq!(waits["on"]["title"], "The price list");
    assert!(waits["on"]["until"].as_u64() > Some(7_200_000_000));
    assert_eq!(waits.get("no_agent"), None);

    let mut window = home.client();
    let first = window.subscribe(None);
    assert_eq!(first.tasks.len(), 1);
    assert_eq!(
        first.tasks[0].about, None,
        "the long texts are not in the state"
    );
    asks(&home, worker, "take", &format!("task take {task}"))();
    asks(
        &home,
        worker,
        "done",
        &format!("task done {task} --report 'All of it.'"),
    )();
    let mine = asks(&home, lead, "mine", "task list --mine")();
    assert_eq!(mine["tasks"][0]["state"], "done");
    assert_eq!(state(&home, task)["report"], "All of it.");
    eventually("a window hears of it", || {
        serde_json::to_value(&window.changed().tasks[0]).unwrap()["state"] == "done"
    });
}

#[test]
fn a_way_that_is_not_there_is_refused_and_changes_nothing() {
    let (home, _server) = home();
    let (lead, worker, other) = (tab(&home, DOES), tab(&home, DOES), tab(&home, DOES));
    let id = asks(&home, lead, "new", "task new Prices")()["task"]
        .as_u64()
        .unwrap();
    let second = home.run(&["task", "new", "Tests", "--project", "shop"])["task"].clone();
    let mut count = 0;
    let mut refused = |pane: u64, command: &str, reason: &str, way: &str| {
        count += 1;
        let before = state(&home, id);
        let error = asks(&home, pane, &format!("refused{count}"), command)()["error"].clone();
        assert_eq!(error["reason"], reason, "{command}: {error}");
        let why = error["message"].as_str().unwrap();
        assert!(why.contains(way), "{command}: {why}");
        assert_eq!(state(&home, id), before, "{command}");
    };
    let done = format!("task done {id}");
    let take = format!("task take {id}");
    let cancel = format!("task cancel {id}");
    refused(lead, &done, "task_state", &format!("kea task take {id}"));
    refused(
        lead,
        &format!("task wait {id} --for {second}"),
        "task_state",
        "kea task take",
    );
    refused(
        other,
        &cancel,
        "not_your_task",
        &format!("pane {lead} gave it"),
    );
    refused(worker, "task show", "invalid_params", "kea task list");

    asks(&home, worker, "take", &take)();
    refused(
        other,
        &take,
        "task_state",
        &format!("kea pane end {worker}"),
    );
    refused(other, &done, "not_your_task", "kea send");
    for wrong in [
        "--for person",
        "--for 999",
        "--for person --title x --until '2199-01-01 09:00'",
    ] {
        refused(
            worker,
            &format!("task wait {id} {wrong}"),
            "invalid_params",
            "",
        );
    }
    refused(
        worker,
        &format!("task wait {id} --for {id}"),
        "invalid_params",
        "the same one",
    );
    for never in ["2020-01-01 09:00", "2199-02-31 09:00", "tomorrow"] {
        let wait = format!("task wait {id} --for outside --title x --until '{never}'");
        refused(worker, &wait, "invalid_params", "2026-12-28 09:00");
    }
    let long = format!("task done {id} --report - <<<x");
    fs::write(home.path.join("long"), vec![b'x'; (64 << 10) + 1]).unwrap();
    let long = long.replace("<<<x", &format!("<'{}'", home.path.join("long").display()));
    refused(worker, &long, "invalid_params", "64 KiB");

    // A pane that could not get its task does not stay.
    let panes = || {
        home.run(&["project", "show", "shop"])
            .to_string()
            .matches("\"folder\"")
            .count()
    };
    let before = panes();
    let (_, reason, _) = home.fails(&["split", &lead.to_string(), "--task", &id.to_string()]);
    assert_eq!((&*reason, panes()), ("task_state", before));

    asks(&home, lead, "ends", &done)();
    for command in [&done, &take, &cancel] {
        refused(lead, command, "task_state", "kea task new");
    }
}

#[test]
fn a_task_outlives_its_pane_and_goes_with_its_project() {
    let (home, _server) = home();
    let (worker, next) = (tab(&home, DOES), tab(&home, DOES));
    let task = home.run(&["task", "new", "Prices", "--project", "shop"])["task"]
        .as_u64()
        .unwrap();
    let take = format!("task take {task}");
    asks(&home, worker, "take", &take)();
    home.run(&["pane", "end", &worker.to_string()]);
    eventually("nobody does it", || state(&home, task)["no_agent"] == true);
    assert_eq!(state(&home, task)["state"], "working");
    asks(&home, next, "again", &take)();
    let now = state(&home, task);
    assert_eq!((&now["pane"], now.get("no_agent")), (&json!(next), None));

    // The person can take any of them away.
    let other = home.run(&["task", "new", "Tests", "--project", "shop"])["task"].to_string();
    home.run(&["task", "cancel", &other]);
    home.run(&["pane", "end", &next.to_string()]);
    eventually("the project goes", || {
        home.kea(&["project", "remove", "shop"]).status.success()
    });
    assert_eq!(home.run(&["task", "list"]), json!({"tasks": []}));
}
