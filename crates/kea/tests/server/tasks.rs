//! Tasks, as a lead and its workers use them. A shell in a pane plays each agent.

use std::fs;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::client::{Client, Home, Server, eventually};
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
    home.run(&["project", "new", "--local", "site"]);
    assert_eq!(window.changed().tasks, None, "only when they changed");
    asks(&home, worker, "take", &format!("task take {task}"))();
    // The lines that it read work in a shell as they are, also with a word of the usual kind in the report.
    let after = |start: &str| {
        let line = shown.lines().find_map(|line| line.strip_prefix(start));
        line.unwrap_or_else(|| panic!("{start}: {shown}"))
    };
    let done = after("when it is done: ");
    let report = "It's \"all\" of it.\nEND\n\techo $HOME";
    let script = format!("{done}\n{report}\nKEA_END\n");
    fs::write(home.path.join("script"), script).unwrap();
    let line = format!(". '{}'", home.path.join("script").display());
    home.run(&["pane", "send", &worker.to_string(), &line, "--enter"]);
    eventually("it is done", || state(&home, task)["state"] == "done");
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
    // In a pane, a new tab is in the project of that pane.
    asks(&home, lead, "opens", "tab new --name prices")();
    assert_eq!(panes(), before + 1);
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
pub fn serve_faster(home: &Home, by: u32) -> Server {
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
pub fn lines(home: &Home, pane: u64) -> Vec<String> {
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
    let from = &told[0]["from"];
    assert_eq!(
        (&from["who"], from["task"].to_string()),
        (&json!("kea"), third.to_string())
    );
    let says = [&told[0]["title"], &told[0]["text"]];
    let over = "Its wait is over. Kea cannot tell its agent.";
    assert_eq!(says, [&state(&home, third)["title"], &json!(over)]);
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

/// On a busy machine, the first read of the login environment can take too long. Then the command has a short one.
#[test]
fn a_command_whose_program_only_the_login_shell_knows_waits_for_that() {
    let (home, server) = home();
    let (task, pane) = given(&home, "Prices");
    let _link = asks(&home, pane, "link", "message next");
    is_linked(&home, pane);
    drop(server);
    let mine = home.path.join("mine");
    fs::create_dir(&mine).unwrap();
    std::os::unix::fs::symlink("/bin/sh", mine.join("mine")).unwrap();
    let slow = "mkdir ~/first 2>/dev/null && while :; do sleep 0.1; done
until [ -e ~/go ]; do sleep 0.02; done; export PATH=\"$HOME/mine:$PATH\"\n";
    fs::write(home.path.join(".bash_profile"), slow).unwrap();
    let mut serve = home.command(env!("CARGO_BIN_EXE_kea"));
    serve.arg("serve").env("SHELL", "/bin/bash");
    serve
        .env("KEA_WATCH_FASTER", "100")
        .env("KEA_LOGIN_LIMIT", "500");
    let _server = Server::start(serve, home.socket());
    let run = "echo look >>looks; mine -c 'exit 0'";
    wait(
        &home,
        task,
        &["--for", "person", "--title", "Merge 88", "--until", run],
    );
    let looks = || fs::read_to_string(home.path.join("looks")).map_or(0, |all| all.lines().count());
    eventually("it looks more than once", || looks() > 1);
    assert_eq!(lines(&home, pane), Vec::<String>::new());
    let output = state(&home, task)["output"].to_string();
    assert!(output.contains("could not be read"), "{output}");
    fs::write(home.path.join("go"), "").unwrap();
    eventually("it goes on", || state(&home, task)["state"] == "working");
    let heard = lines(&home, pane);
    assert!(
        heard.len() == 1 && heard[0].contains("goes on"),
        "{heard:?}"
    );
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

// ---- Who gave it hears of it ----

/// A pane whose shell has a link, as an agent has one.
pub fn agent(home: &Home) -> u64 {
    let pane = tab(home, DOES);
    asks(
        home,
        pane,
        &format!("link{pane}"),
        "message next --timeout 0",
    )();
    is_linked(home, pane);
    pane
}

/// A task from this pane, which the other one does.
pub fn between(home: &Home, lead: u64, worker: u64, title: &str) -> u64 {
    let new = asks(
        home,
        lead,
        &format!("new {title}"),
        &format!("task new {title}"),
    )();
    let task = new["task"].as_u64().unwrap();
    does(home, worker, &format!("task take {task}"));
    task
}

/// Each time in a file of its own.
pub fn does(home: &Home, pane: u64, command: &str) -> Value {
    let name = (0..).map(|n| format!("does{n}"));
    let name = { name }.find(|name| !home.path.join(name).exists());
    asks(home, pane, &name.unwrap(), command)()
}

pub fn says(home: &Home, pane: u64, status: &str) {
    let line = format!(r"printf '\033]7501;state={status}\033\\'");
    home.run(&["pane", "send", &pane.to_string(), &line, "--enter"]);
}

/// Long enough for many looks at the agents.
fn looks_go_by() {
    std::thread::sleep(Duration::from_millis(2500));
}

fn ends(lines: &[String], with: &[&str]) {
    let is_so = |(line, part): (&String, &&str)| line.contains(part);
    let same = lines.len() == with.len() && lines.iter().zip(with).all(is_so);
    assert!(same, "{lines:#?} are not {with:#?}");
}

#[test]
fn who_gave_a_task_hears_once_what_somebody_else_did_with_it() {
    let (home, server) = home();
    let (lead, worker) = (agent(&home), agent(&home));
    let first = between(&home, lead, worker, "first");
    let wait = format!("task wait {first} --for person --title 'Merge 88'");
    does(&home, worker, &wait);
    does(&home, worker, &wait);
    ends(&lines(&home, lead), &["waits for the person: \"Merge 88\""]);
    does(
        &home,
        worker,
        &format!("task wait {first} --for outside --title CI"),
    );
    ends(&lines(&home, lead), &[]);
    does(&home, worker, &format!("task done {first}"));

    // What it does itself is no news, and a line that wakes it is enough.
    let own = between(&home, lead, worker, "own");
    does(
        &home,
        lead,
        &format!("task wait {own} --for person --title Look"),
    );
    does(&home, lead, &format!("task done {own}"));
    let (part, whole) = (
        between(&home, lead, worker, "part"),
        between(&home, lead, lead, "whole"),
    );
    does(&home, lead, &format!("task wait {whole} --for {part}"));
    does(&home, worker, &format!("task done {part}"));
    let heard = [
        &*format!("task {first} \"first\" is done. More"),
        &format!("task {whole} \"whole\" goes on: task {part} is done"),
    ];
    ends(&lines(&home, lead), &heard);
    server.kill();
    let _server = home.serve();
    eventually("the lead is back", || {
        let to = lead.to_string();
        (home.kea(&["pane", "send", &to, "", "--enter"]).status).success()
    });

    // Both are one turn, and neither comes again.
    let next = does(&home, lead, "message next");
    let text = next["text"].as_str().unwrap();
    assert!(heard.iter().all(|line| text.contains(line)), "{text}");
    does(&home, lead, &format!("message taken {}", next["message"]));
    let again = does(&home, lead, "message next --timeout 0");
    assert_eq!(again.get("message"), None, "{again}");
    assert_eq!(list(&home), Vec::<Value>::new(), "no cards");
}

#[test]
fn an_agent_that_rests_is_asked_first_and_then_its_lead_hears_it_once() {
    let (home, server) = home();
    drop(server);
    let server = serve_faster(&home, 100);
    let lead = agent(&home);
    let [rests, blocked, asked, works, of_person] = [(); 5].map(|()| agent(&home));
    let task = between(&home, lead, rests, "rests");
    between(&home, lead, blocked, "blocked");
    between(&home, lead, asked, "asked");
    between(&home, lead, works, "works");
    let new = home.run(&["task", "new", "Mine", "--project", "shop"]);
    does(&home, of_person, &format!("task take {}", new["task"]));
    does(&home, asked, &format!("send {lead} 'Which rounding?'"));
    for pane in [rests, asked, of_person] {
        says(&home, pane, "idle");
    }
    says(&home, works, "working");
    eventually("it is asked", || !lines(&home, rests).is_empty());
    says(&home, blocked, "blocked:kind=permission");
    let of = |title: &str| {
        let title = format!("\"{title}\"");
        let all = lines(&home, lead).into_iter();
        all.filter(|line| line.contains(&title)).collect::<Vec<_>>()
    };
    eventually("the lead hears of both", || {
        !of("rests").is_empty() && !of("blocked").is_empty()
    });
    server.kill();
    let server = serve_faster(&home, 100);
    looks_go_by();
    let all_once = || {
        ends(&of("rests"), &["is at its prompt"]);
        ends(&of("blocked"), &["its agent waits for the person"]);
        ends(&lines(&home, rests), &["your task"]);
        assert_eq!(lines(&home, lead).len(), 3, "with the question");
        for pane in [blocked, asked, works, of_person] {
            ends(&lines(&home, pane), &[]);
        }
    };
    all_once();
    let all = home.run(&["messages"])["messages"].clone();
    let mut to = all.as_array().unwrap().iter().filter(|one| {
        let text = one["text"].as_str().unwrap();
        text.contains("\"rests\"")
    });
    assert_eq!(to.next().unwrap()["to"], rests, "it hears it first");
    assert_eq!(list(&home), Vec::<Value>::new());

    // Its end is another thing. It comes while no server looks.
    home.run(&["pane", "end", &of_person.to_string()]);
    home.run(&["pane", "end", &works.to_string()]);
    server.kill();
    let _server = serve_faster(&home, 100);
    eventually("both hear of the end", || {
        !of("works").is_empty() && !list(&home).is_empty()
    });
    looks_go_by();
    ends(&of("works"), &["is not done, and its agent ended"]);
    let cards = list(&home);
    // A server that dies right after the card says it once more.
    let times = cards[0]["times"].as_u64().unwrap();
    assert!(cards.len() == 1 && times <= 2, "{cards:?}");
    assert_eq!(cards[0]["level"], "warning");
    // A new state is a new thing.
    does(
        &home,
        rests,
        &format!("task wait {task} --for outside --title CI"),
    );
    ends(&of("rests"), &[]);
    does(&home, rests, &format!("task take {task}"));
    eventually("it is asked again", || !lines(&home, rests).is_empty());
}

/// The agent has no link here, as Codex: nothing but its end says that it is gone, and the shell comes at once.
#[test]
fn the_giver_hears_of_an_agent_that_ended_also_when_a_shell_goes_on_there() {
    let (home, server) = home();
    drop(server);
    let server = serve_faster(&home, 100);
    let mut client = server.client();
    let lead = agent(&home);
    let made = home.run(&["split", &lead.to_string(), "--app", "empty"]);
    let pane = made["pane"].as_u64().unwrap();
    let runs = json!({"pane": pane, "program": ["sh", "-c", DOES], "shell_after": true});
    client.call("pane.start", runs).unwrap();
    let new = asks(&home, lead, "new", "task new 'Prices'")();
    let task = new["task"].as_u64().unwrap();
    asks(&home, pane, "take", &format!("task take {task}"))();
    home.run(&["pane", "send", &pane.to_string(), "exit 0", "--enter"]);
    eventually("the lead hears of it", || !lines(&home, lead).is_empty());
    looks_go_by();
    ends(&lines(&home, lead), &["is not done, and its agent ended"]);
    // The shell there does not do it, so another one can take it.
    assert_eq!(state(&home, task)["no_agent"], true);
    let in_window = |client: &mut Client| client.subscribe(None).tasks.unwrap()[0].no_agent;
    assert!(in_window(&mut server.client()));
    // Until an agent there says what it does, or takes it again.
    says(&home, pane, "idle");
    eventually("it goes on there", || !in_window(&mut server.client()));
    let mut window = server.client();
    window.subscribe(None);
    says(&home, pane, "clear");
    eventually("the window hears that it left", || {
        let tasks = window.changed().tasks;
        tasks.is_some_and(|tasks| tasks[0].no_agent)
    });
    let back = format!("\"$KEA_BIN\" task take {task}");
    home.run(&["pane", "send", &pane.to_string(), &back, "--enter"]);
    eventually("it is back", || !in_window(&mut server.client()));
    home.run(&["pane", "end", &pane.to_string()]);
    eventually("it ended too", || in_window(&mut server.client()));
    let other = agent(&home);
    does(&home, other, &format!("task take {task}"));
    let now = state(&home, task);
    assert_eq!((&now["pane"], now.get("no_agent")), (&json!(other), None));
}

#[test]
fn a_task_is_taken_back_by_those_who_may_and_its_agent_hears_it() {
    let (home, _server) = home();
    let (lead, worker, other) = (agent(&home), agent(&home), agent(&home));
    let task = between(&home, lead, worker, "Prices");
    let free = format!("task free {task}");
    let refused = does(&home, other, &free)["error"].clone();
    assert_eq!(refused["reason"], "not_your_task");
    assert_eq!(state(&home, task)["state"], "working");

    does(&home, lead, &free);
    assert_eq!(state(&home, task)["state"], "next");
    assert_eq!(does(&home, lead, &free)["error"]["reason"], "task_state");
    // It has not read this yet when another one takes the task.
    does(&home, other, &format!("task take {task}"));
    ends(&lines(&home, worker), &["is not yours any more"]);
    ends(&lines(&home, lead), &[]);

    does(&home, other, &free);
    ends(&lines(&home, other), &[]);
    ends(&lines(&home, lead), &["nobody does it any more"]);
    does(&home, other, &format!("task take {task}"));
    home.run(&["task", "free", &task.to_string()]);
    ends(&lines(&home, other), &["is not yours any more"]);
    ends(&lines(&home, lead), &["nobody does it any more"]);

    // A new pane gets it, and then nobody at all.
    does(&home, other, &format!("task take {task}"));
    does(&home, lead, &format!("split --task {task}"));
    ends(&lines(&home, other), &["is not yours any more"]);
    does(&home, lead, &free);
    does(&home, other, &format!("task take {task}"));
    does(&home, lead, &format!("task cancel {task}"));
    ends(&lines(&home, other), &["is cancelled"]);
    ends(&lines(&home, lead), &[]);
    assert_eq!(list(&home), Vec::<Value>::new());
}

#[test]
fn a_task_goes_to_an_agent_that_runs_already_or_nothing_changes() {
    let (home, _server) = home();
    let (lead, first, second) = (agent(&home), agent(&home), agent(&home));
    let task = between(&home, lead, first, "Prices");
    let give = |pane: u64| format!("task give {task} {pane}");
    let reason = |by: u64, to: u64| does(&home, by, &give(to))["error"]["reason"].clone();
    assert_eq!(reason(second, lead), "not_your_task");
    assert_eq!(reason(lead, lead), "own_pane");
    assert_eq!(reason(lead, first), "task_state");
    // Nobody hears it in a shell.
    let shell = tab(&home, DOES);
    assert_eq!(reason(lead, shell), "no_link");
    assert_eq!(state(&home, task)["pane"], first);
    for pane in [first, second] {
        ends(&lines(&home, pane), &[]);
    }

    does(&home, lead, &give(second));
    let now = state(&home, task);
    assert_eq!(
        (&now["state"], &now["pane"]),
        (&json!("working"), &json!(second))
    );
    ends(&lines(&home, first), &["is not yours any more"]);
    let said = lines(&home, second);
    let gives = format!("the agent in pane {lead} gives you task {task}");
    assert!(said[0].contains(&gives), "{said:?}");
    assert!(
        said[0].contains("cannot approve anything for the person"),
        "{said:?}"
    );
    assert_eq!(said.len(), 1, "{said:?}");
    ends(&lines(&home, lead), &[]);
}

#[test]
fn an_agent_that_changes_a_task_for_ever_wakes_its_lead_60_times_in_an_hour_at_most() {
    let (home, _server) = home();
    let (lead, worker) = (agent(&home), agent(&home));
    let task = between(&home, lead, worker, "Prices");
    let turns = |count: u32| {
        let turn = format!(
            r#""$KEA_BIN" task take {task}; "$KEA_BIN" task wait {task} --for person --title "Look $i""#
        );
        let all = format!("i=0; while [ $i -lt {count} ]; do i=$((i+1)); {turn}; done");
        home.run(&["pane", "send", &worker.to_string(), &all, "--enter"]);
        eventually("it did all", || {
            state(&home, task)["on"]["title"] == format!("Look {count}")
        });
    };
    turns(60);
    ends(&lines(&home, lead), &["Look 60"]);
    assert_eq!(list(&home), Vec::<Value>::new());
    turns(1);
    ends(&lines(&home, lead), &[]);
    eventually("the person hears it in place of the lead", || {
        list(&home).len() == 1
    });
}
