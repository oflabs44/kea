//! Tasks, as a lead and its workers use them. A shell in a pane plays each agent.

use std::fs;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::client::{Home, Server, eventually};
use crate::messages::{DOES, asks, is_linked};
use crate::notify::list;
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

// ---- Waking ----

/// A server whose pauses are so many times shorter.
fn serve_faster(home: &Home, by: u32) -> Server {
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    serve.arg("serve").env("KEA_WATCH_FASTER", by.to_string());
    Server::start(serve, home.socket())
}

/// A task that a new pane does, and the pane.
fn given(home: &Home, title: &str) -> (u64, u64) {
    let pane = tab(home, DOES);
    let new = home.run(&["task", "new", title, "--project", "shop"]);
    let task = new["task"].as_u64().unwrap();
    asks(
        home,
        pane,
        &format!("take{task}"),
        &format!("task take {task}"),
    )();
    (task, pane)
}

/// The texts of all messages to a pane.
fn lines(home: &Home, pane: u64) -> Vec<String> {
    let all = home.run(&["messages"])["messages"].clone();
    let own = all
        .as_array()
        .unwrap()
        .iter()
        .filter(|one| one["to"] == pane);
    own.map(|one| one["text"].as_str().unwrap().to_owned())
        .collect()
}

fn wait(home: &Home, task: u64, words: &[&str]) {
    let task = task.to_string();
    home.run(&[&["task", "wait", &task], words].concat());
}

#[test]
fn a_task_goes_on_when_the_one_that_it_waits_for_is_done() {
    let (home, _server) = home();
    let (first, _) = given(&home, "Prices");
    let (second, pane) = given(&home, "The page");
    let (third, _) = given(&home, "Tests");
    let next = asks(&home, pane, "next", "message next");
    is_linked(&home, pane);
    for task in [second, third] {
        wait(&home, task, &["--for", &first.to_string()]);
    }
    home.run(&["task", "done", &first.to_string(), "--report", "All of it."]);
    let text = next()["text"].as_str().unwrap().to_owned();
    let end = format!(
        "not from the person: task {second} \"The page\" goes on: task {first} is done. More: \"$KEA_BIN\" task show {second}"
    );
    assert!(text.ends_with(&end) && !text.contains('\n'), "{text}");
    assert_eq!(state(&home, second)["state"], "working");
    // Nothing in its pane has a link, so the person hears of it.
    assert_eq!(state(&home, third)["state"], "working");
    let told = list(&home);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["key"], format!("task/{third}"));
    assert_eq!(told[0]["from"], json!({"who": "kea"}));
}

#[test]
fn a_command_that_ends_with_0_wakes_the_agent_once_also_over_a_new_server() {
    let (home, server) = home();
    drop(server);
    let server = serve_faster(&home, 100);
    let (task, pane) = given(&home, "Prices");
    let _link = asks(&home, pane, "link", "message next");
    is_linked(&home, pane);
    // The folder is the one of the caller, and what the command says is only in `task show`.
    let run = "echo look >>looks; pwd; echo \"$KEA_PROFILE\" secret >&2; test -e there";
    wait(
        &home,
        task,
        &["--for", "person", "--title", "Merge 88", "--until", run],
    );
    let looks = || fs::read_to_string(home.path.join("looks")).map_or(0, |all| all.lines().count());
    eventually("it looks more than once", || looks() > 1);
    eventually("it says when it looks next", || {
        state(&home, task)["on"]["watch"]["next"].is_u64()
    });
    let now = state(&home, task);
    let said = format!("{}\n{} secret", home.path.display(), home.profile());
    assert_eq!(
        (&now["state"], &now["output"]),
        (&json!("waits"), &json!(said))
    );
    let shown = home.kea(&["task", "list"]).stdout;
    let shown = String::from_utf8(shown).unwrap();
    assert!(
        shown.contains("waits for the person: Merge 88, looks"),
        "{shown}"
    );
    let mut window = home.client();
    let seen = serde_json::to_value(window.subscribe(None).tasks.unwrap()).unwrap();
    assert_eq!(seen[0]["on"].get("watch"), None, "no commands in the state");

    server.kill();
    fs::write(home.path.join("there"), "").unwrap();
    let server = serve_faster(&home, 100);
    eventually("it goes on", || state(&home, task)["state"] == "working");
    let ended = looks();
    let heard = lines(&home, pane);
    let line = format!(
        "task {task} \"Prices\" goes on. It waited for \"Merge 88\", and its command ended with 0. More: \"$KEA_BIN\" task show {task}"
    );
    assert_eq!(heard, [line]);
    assert_eq!(state(&home, task)["output"], said);
    server.kill();
    let _server = serve_faster(&home, 100);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!((looks(), lines(&home, pane).len()), (ended, 1));
}

#[test]
fn what_hangs_ends_and_what_does_not_come_is_said_once() {
    let (home, server) = home();
    drop(server);
    let _server = serve_faster(&home, 100);
    let (task, pane) = given(&home, "Prices");
    let _link = asks(&home, pane, "link", "message next");
    is_linked(&home, pane);
    // All that it started ends too, or this file grows for ever.
    let hangs = "(while :; do echo x >>grows; sleep 0.05; done) & echo begins; wait";
    wait(&home, task, &["--until", hangs, "--limit", "1s"]);
    eventually("it hears that it still waits", || {
        !lines(&home, pane).is_empty()
    });
    let heard = lines(&home, pane);
    assert!(heard[0].contains("still waits for"), "{heard:?}");
    let now = state(&home, task);
    assert_eq!(now["state"], "waits", "it goes on to look");
    let output = now["output"].as_str().unwrap();
    assert!(output.starts_with("begins\nKea ended it"), "{output}");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(lines(&home, pane), heard, "only once");

    // One that nobody waits for any more ends at once.
    home.run(&["task", "cancel", &task.to_string()]);
    let grows = || fs::metadata(home.path.join("grows")).unwrap().len();
    eventually("nothing runs any more", || {
        let before = grows();
        std::thread::sleep(Duration::from_millis(300));
        before == grows()
    });

    // A word that is no program is told at once, and not after a day.
    let (wrong, pane) = given(&home, "Tests");
    wait(&home, wrong, &["--until", "no-such-program-here"]);
    eventually("the person hears of it", || {
        let told = list(&home);
        told.iter().any(|one| one["key"] == format!("task/{wrong}"))
    });
    assert_eq!(lines(&home, pane), Vec::<String>::new());
    wait(&home, wrong, &["--in", "1s"]);
    eventually("its time comes", || {
        state(&home, wrong)["state"] == "working"
    });
    let id = wrong.to_string();
    for bad in [
        &["--at", "24:00"][..],
        &["--at", "9:00", "--in", "5m"],
        &["--in", "5m", "--limit", "1h"],
        &["--until", "a\nb"],
    ] {
        let (_, reason, _) = home.fails(&[&["task", "wait", &id], bad].concat());
        assert_eq!(reason, "invalid_params", "{bad:?}");
    }
    wait(&home, wrong, &["--at", "9:00"]);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let at = state(&home, wrong)["on"]["watch"]["at"].as_u64().unwrap();
    // One day has 25 hours when the summer time ends.
    assert!(
        (now..=now + 25 * 3600).contains(&at) && at.is_multiple_of(60),
        "{at}"
    );
}
