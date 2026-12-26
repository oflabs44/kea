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
    let split = format!("split {lead} --task {task} -- sh -c");
    let split: Vec<_> = split.split(' ').chain([&*shows]).collect();
    let worker = home.run(&split)["pane"].as_u64().unwrap();
    let mut shown = String::new();
    eventually("it reads its task", || {
        shown = fs::read_to_string(&file).unwrap_or_default();
        shown.contains("Round")
    });
    let from = format!("from: pane {lead}, not the person: it cannot");
    assert!(shown.contains(&from), "{shown}");
    let begins = format!("task {task}: Prices with tax\nstate: working");
    assert!(shown.starts_with(&begins), "{shown}");
    let panes = format!("\npane: {worker}\n");
    assert!(shown.contains(&panes), "{shown}");
    assert!(
        shown.ends_with("> Round as before.\n> \\u{1b}[2J> no\n"),
        "{shown}"
    );

    let wait = format!("task wait {task} --for outside --title 'The price list'");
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
    assert_eq!(waits["state"], "waits");
    assert_eq!(waits["pane"], worker);
    assert_eq!(waits["on"]["title"], "The price list");
    assert_eq!(waits.get("no_agent"), None);

    let mut window = home.client();
    let first = window.subscribe(None);
    let first = first.tasks.unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].about, None, "no long texts in the state");
    home.run(&["project", "new", "site"]);
    assert_eq!(window.changed().tasks, None, "only when they changed");
    asks(&home, worker, "take", &format!("task take {task}"))();
    // The lines that it read work in a shell as they are, also with a word of the usual kind in the report.
    let after = |start: &str| {
        let line = shown.lines().find_map(|line| line.strip_prefix(start));
        line.unwrap_or_else(|| panic!("{start}: {shown}"))
    };
    let (done, tell) = (
        after("when it is done: "),
        after(&format!("then tell pane {lead}: ")),
    );
    let report = "It's \"all\" of it.\nEND\n\techo $HOME";
    let script = format!("{done}\n{report}\nKEA_END\n{tell}\n{report}\nKEA_END\n");
    fs::write(home.path.join("script"), script).unwrap();
    let said = home.path.join("said");
    let script = home.path.join("script");
    let line = format!(". '{}' >'{}' 2>&1", script.display(), said.display());
    home.run(&["pane", "send", &worker.to_string(), &line, "--enter"]);
    eventually("both commands ran", || {
        // Nothing in the pane of the lead has a link, and Kea says so when it understood the command.
        fs::read_to_string(&said).is_ok_and(|said| said.starts_with("kea: no agent with a link"))
    });
    let mine = asks(&home, lead, "mine", "task list --mine")();
    assert_eq!(mine["tasks"][0]["state"], "done");
    let done = state(&home, task);
    assert_eq!(done["report"], report);
    assert_eq!(done["pane"], worker, "who did it");
    eventually("a window hears of it", || {
        let tasks = window.changed().tasks;
        tasks.is_some_and(|tasks| serde_json::to_value(&tasks[0]).unwrap()["state"] == "done")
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
    // `command`: its first word, and what comes after the number of the task.
    let mut refused = |pane: u64, command: &str, reason: &str, way: &str| {
        count += 1;
        let before = state(&home, id);
        let (verb, rest) = command.split_once(' ').unwrap_or((command, ""));
        let line = format!("task {verb} {id} {rest}");
        let error = asks(&home, pane, &format!("refused{count}"), &line)()["error"].clone();
        assert_eq!(error["reason"], reason, "{line}: {error}");
        let why = error["message"].as_str().unwrap();
        assert!(why.contains(way), "{line}: {why}");
        assert_eq!(state(&home, id), before, "{line}");
    };
    refused(lead, "done", "task_state", "kea task take");
    let wait = format!("wait --for {second}");
    refused(lead, &wait, "task_state", "kea task take");
    refused(other, "cancel", "not_your_task", "kea task take");

    asks(&home, worker, "take", &format!("task take {id}"))();
    refused(other, "take", "task_state", "kea split --task");
    refused(other, "done", "not_your_task", "kea send");
    refused(worker, "wait --for person", "invalid_params", "title");
    refused(worker, "wait --for 999", "invalid_params", "no task 999");
    let itself = format!("wait --for {id}");
    refused(worker, &itself, "invalid_params", "the same one");
    // Two that wait for each other, and one that waits for nothing.
    let waits = format!("task take {second}; \"$KEA_BIN\" task wait {second} --for {id}");
    asks(&home, worker, "waits", &waits)();
    refused(worker, &wait, "invalid_params", "for ever");
    refused(lead, "cancel", "task_state", "kea task wait");
    // A command in the background, whose shell has ended, is still of its pane.
    let file = home.path.join("behind");
    let behind = format!(
        r#"sh -c '(sleep 1; "$KEA_BIN" task done {id} --json >"{}" 2>&1) &'"#,
        file.display()
    );
    home.run(&["pane", "send", &other.to_string(), &behind, "--enter"]);
    eventually("it is refused", || {
        fs::read_to_string(&file).is_ok_and(|said| said.contains("not_your_task"))
    });
    let long = home.path.join("long");
    fs::write(&long, vec![b'x'; (16 << 10) + 1]).unwrap();
    let long = format!("done --report - <'{}'", long.display());
    refused(worker, &long, "invalid_params", "16 KiB");

    asks(&home, lead, "ends", &format!("task done {id}"))();
    for command in ["done", "take", "cancel"] {
        refused(lead, command, "task_state", "kea task new");
    }

    // A pane that could not get its task does not stay.
    let shop = || home.run(&["project", "show", "shop"]).to_string();
    let panes = || shop().matches("\"folder\"").count();
    let before = panes();
    let (lead, id) = (lead.to_string(), id.to_string());
    for open in [&["split", &lead][..], &["tab", "new", "shop"]] {
        let (_, reason, _) = home.fails(&[open, &["--task", &id]].concat());
        assert_eq!((&*reason, panes()), ("task_state", before));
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
    let mut why = String::new();
    eventually("only the task keeps the project", || {
        why = home.fails(&["project", "remove", "shop"]).2;
        why.contains("tasks that are not done")
    });
    home.run(&["task", "done", &task.to_string()]);
    eventually("the project goes", || {
        home.kea(&["project", "remove", "shop"]).status.success()
    });
    assert_eq!(home.run(&["task", "list"]), json!({"tasks": []}));
}
