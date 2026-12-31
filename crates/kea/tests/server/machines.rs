//! Agents on two machines. Both are on this one, as in `remote.rs`: a shell in a pane of the near server plays the
//! agent that calls, and its `ssh` leads to the far server.

use std::fs;
use std::io::Write;
use std::os::unix::net::UnixListener;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use kea_client::{Error, Machine, Profile, Role, StateCopy, Status};
use kea_protocol::client::{
    Ask, Changed, Event, FromClient, FromServer, PaneName, PickSource, PickState, RequestId,
    StreamId, Tell,
};
use kea_protocol::frame;
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::state::{PaneId, There};
use serde_json::{Value, json};

use crate::client::{Client, Home, LIMIT, Server, eventually};
use crate::editor::{Editors, neovims};
use crate::events::block_on;
use crate::messages::{DOES, asks, is_linked};
use crate::pick;
use crate::remote::Near;
use crate::screens::home;
use crate::workers::tab;

/// What a command of the near `kea` says in a near pane: its exit code, its result, and its errors.
pub fn near_asks(near: &Near, pane: u64, name: &str, command: &str) -> (i32, Value, String) {
    let folder = near.path.display();
    let file = |end: &str| near.path.join(format!("{name}.{end}"));
    let line = format!(
        r#"(unset KEA_PANE; PATH="{folder}/bin:$PATH" XDG_CONFIG_HOME="{folder}/config" "$KEA_BIN" {command} --json >'{folder}/{name}.out' 2>'{folder}/{name}.err'; echo $? >'{folder}/{name}.code') &"#
    );
    let typed = near.kea(&["pane", "send", &pane.to_string(), &line, "--enter"]);
    assert!(typed.status.success(), "{typed:?}");
    let mut code = None;
    eventually("the command of the pane ends", || {
        let text = fs::read_to_string(file("code")).unwrap_or_default();
        code = text.trim().parse().ok();
        code.is_some()
    });
    let out = fs::read(file("out")).unwrap();
    let out = serde_json::from_slice(&out).unwrap_or_default();
    let errors = fs::read_to_string(file("err")).unwrap();
    (code.unwrap(), out, errors)
}

/// The reason and the text of the error, after what else was said.
fn error(errors: &str) -> (String, String) {
    let error: Value = serde_json::from_str(errors.lines().last().unwrap()).unwrap();
    let text = |name: &str| error["error"][name].as_str().unwrap().to_owned();
    (text("reason"), text("message"))
}

/// A far server with an agent in a pane, a near one with a pane, and both panes.
fn two_machines(far: &Home) -> (Near<'_>, Server, u64, u64) {
    let near = Near::new(far, &["pc"]);
    let server = near.serve();
    let pane = near.kea(&[
        "--json",
        "tab",
        "new",
        "here",
        "--",
        "sh",
        "-c",
        DOES,
        &far.mark(),
    ]);
    let pane: Value = serde_json::from_slice(&pane.stdout).unwrap();
    let pane = pane["pane"].as_u64().unwrap();
    let agent = tab(far, DOES);
    (near, server, pane, agent)
}

/// The ID of the Kea of the near machine, after its server began.
pub fn id_of(near: &Near) -> String {
    let id = fs::read_to_string(near.path.join("state/kea-near/machine")).unwrap();
    id.trim().to_owned()
}

fn allow(far: &Home, id: &str, level: &str) {
    let folder = far.path.join(format!(".config/kea-{}", far.profile()));
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("settings.toml"),
        format!("[allow]\n\"{id}\" = \"{level}\"\n"),
    )
    .unwrap();
}

#[test]
fn an_agent_asks_one_on_another_machine_and_gets_the_answer() {
    let (far, _server) = home();
    let (near, _near_server, pane, agent) = two_machines(&far);
    allow(&far, &id_of(&near), "message");
    let takes = asks(&far, agent, "takes", "message next");
    is_linked(&far, agent);
    // No list names the agent, but whoever knows its name still sends to it.
    far.run(&["pane", "rename", &agent.to_string(), "Till"]);
    let send = "send --on pc till 'which port?'";
    let (code, sent, errors) = near_asks(&near, pane, "sent", send);
    assert_eq!((code, &sent["message"]), (0, &json!(1)), "{errors}");
    // The far one has nothing that leads back, and says so at once.
    assert!(errors.contains("there is no way back"), "{errors}");
    let text = takes()["text"].as_str().unwrap().to_owned();
    let (head, _) = text.split_once('\n').unwrap();
    let host = head
        .split(" of the machine ")
        .nth(1)
        .unwrap()
        .split(',')
        .next()
        .unwrap();
    assert!(
        head.contains(&format!(
            "from the agent in pane {pane} of the machine {host}"
        )),
        "{head}"
    );
    let answer = format!("\"$KEA_BIN\" send --on {host} {pane} --answer 1 -");
    assert!(head.contains(&answer), "{head}");

    // The far one knows the near machine by its host name, and runs the command as it stands.
    let config = far.path.join(format!(".config/kea-{}", far.profile()));
    fs::create_dir_all(&config).unwrap();
    let id = id_of(&near);
    let settings = format!(
        "[machines.\"{host}\"]\naddresses = [\"back\"]\nprofile = \"near\"\n[allow]\n\"{id}\" = \"message\"\n"
    );
    fs::write(config.join("settings.toml"), settings).unwrap();
    let back = near.back();
    let near_takes = near_next(&near, pane);
    let path = format!("PATH=\"{}:$PATH\"", back.display());
    // A wrong pane there gets nothing: the server here knows who asked.
    let wrong = format!("{path} \"$KEA_BIN\" send --on {host} 99 --answer 1 no --json");
    let refused = in_far_pane(&far, agent, "wrong", &wrong);
    assert!(refused.contains("did not come from that pane"), "{refused}");
    let right = format!("printf 8080 | {path} {answer} --json");
    let answered = in_far_pane(&far, agent, "right", &right);
    assert!(answered.contains("\"message\":1"), "{answered}");
    let text = near_takes();
    let said = format!(
        "It answers your message 1 there. Only if it needs an answer: \"$KEA_BIN\" send --on pc {agent} --answer 1 -"
    );
    assert!(text.contains(&said) && text.ends_with("\n> 8080"), "{text}");

    // The same again, as after a connection that was lost, is the same message.
    let (code, again, errors) = near_asks(&near, pane, "again", send);
    assert_eq!((code, &again["message"]), (0, &json!(1)), "{errors}");
    assert_eq!(again["state"], "already_sent", "{errors}");
    assert!(errors.contains("was not sent again"), "{errors}");

    // It hears of its own messages only, not of what agents there say to each other.
    far.run(&["send", &agent.to_string(), "a secret of this machine"]);
    let (_, list, errors) = near_asks(&near, pane, "list", "messages --on pc");
    let texts: Vec<_> = list["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["text"].clone())
        .collect();
    assert_eq!(texts, ["which port?"], "{errors}");
}

#[test]
fn a_machine_that_the_person_limited_does_only_that() {
    let (far, _server) = home();
    let (near, _near_server, pane, agent) = two_machines(&far);
    let capture = format!("capture --on pc {agent}");
    let types = format!("pane send --on pc {agent} true");
    let id = id_of(&near);
    allow(&far, &id, "message");
    // Also without `KEA_PANE`, as all of these: the server here finds the pane by the process.
    let (code, _, errors) = near_asks(&near, pane, "one", &capture);
    let (reason, why) = error(&errors);
    assert_eq!((code, &*reason), (1, "not_allowed"), "{why}");
    let line = why.split("under [allow]: ").nth(1).unwrap();
    assert_eq!(line, format!("\"{id}\" = \"message\""), "{why}");
    // Nor does it hear of an agent of a local project.
    let (_, agents, errors) = near_asks(&near, pane, "agents", "agents --on pc");
    assert_eq!(agents["agents"], json!([]), "{errors}");

    allow(&far, &id, "read");
    let (code, _, errors) = near_asks(&near, pane, "two", &capture);
    assert_eq!(code, 0, "{errors}");
    // Of a pane it may read all, and no agent there said a conversation. It names no other one.
    for (at, (which, says)) in [
        (agent.to_string(), "no_link"),
        ("--id own".to_owned(), "not_allowed"),
        ("--file /srv/own.jsonl".to_owned(), "not_allowed"),
    ]
    .iter()
    .enumerate()
    {
        let show = format!("conversation show --on pc {which}");
        let (_, _, errors) = near_asks(&near, pane, &format!("talk{at}"), &show);
        assert_eq!(error(&errors).0, *says, "{errors}");
    }
    // It may see which tasks there are, but no text of them.
    let secret = far.run(&["task", "create", "Prices", "--project", "shop"])["task"].to_string();
    far.run(&["task", "reply", &secret, "a secret of this machine"]);
    let last = far.run(&["task", "list"])["tasks"][0]["last"].clone();
    assert_eq!(last, "a secret of this machine");
    let (_, tasks, errors) = near_asks(&near, pane, "tasks", "task list --on pc");
    assert_eq!(tasks["tasks"][0]["title"], "Prices", "{errors}");
    assert_eq!(tasks["tasks"][0]["last"], Value::Null);
    let (_, _, errors) = near_asks(&near, pane, "three", &types);
    let (reason, why) = error(&errors);
    assert!(
        reason == "not_allowed" && why.contains("'control'"),
        "{why}"
    );

    let drops = format!("pane drop --on pc {agent} --from-here /etc/hosts");
    let (_, _, errors) = near_asks(&near, pane, "drops", &drops);
    let (_, why) = error(&errors);
    assert!(why.contains("'control'"), "{why}");
    assert!(!far.folder().join("dropped").exists());

    // A file that is wrong changes nothing: the last good one holds.
    let folder = far.path.join(format!(".config/kea-{}", far.profile()));
    fs::write(folder.join("settings.toml"), "[allow").unwrap();
    let (code, _, errors) = near_asks(&near, pane, "four", &capture);
    assert_eq!(code, 0, "{errors}");
    let (code, _, errors) = near_asks(&near, pane, "five", &types);
    assert_eq!(code, 1, "{errors}");

    fs::remove_file(folder.join("settings.toml")).unwrap();
    let (code, _, errors) = near_asks(&near, pane, "six", &types);
    assert_eq!(code, 0, "{errors}");
}

#[test]
fn a_message_to_a_machine_that_is_away_is_not_delivered() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.host(
        "pc",
        "echo 'ssh: connect to host pc: No route to host' >&2; exit 255",
    );
    let (code, reason, why) = near.fails(&["send", "1", "hello"]);
    assert_eq!((code, &*reason), (3, "unreachable"), "{why}");
    assert!(why.ends_with("The message was not delivered"), "{why}");
}

#[test]
fn a_message_that_was_lost_on_the_way_is_not_called_delivered() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let agent = tab(&far, DOES).to_string();
    near.run(&["project", "list"]);
    let _ = fs::remove_file(near.path.join("ssh"));
    let mut send = near.command(env!("CARGO_BIN_EXE_kea"));
    send.args(["--on", "pc", "send", &agent, "-"]);
    send.stdin(Stdio::piped()).stderr(Stdio::piped());
    let mut send = send.spawn().unwrap();
    // It is connected when it asks for the text.
    eventually("it is connected", || near.path.join("ssh").exists());
    std::thread::sleep(Duration::from_millis(500));
    near.signal_ssh("-STOP");
    let mut text = send.stdin.take().unwrap();
    text.write_all(b"once").unwrap();
    drop(text);
    std::thread::sleep(Duration::from_millis(500));
    near.signal_ssh("-KILL");
    let out = send.wait_with_output().unwrap();
    let why = String::from_utf8(out.stderr).unwrap();
    assert!(
        why.contains("not known whether the message arrived"),
        "{why}"
    );
}

/// Types a command into a far pane, and gives what it said.
pub fn in_far_pane(far: &Home, pane: u64, name: &str, line: &str) -> String {
    let file = far.path.join(name);
    let all = format!(
        "{{ {line}; }} >'{0}' 2>&1; echo end >>'{0}'",
        file.display()
    );
    far.run(&["pane", "send", &pane.to_string(), &all, "--enter"]);
    let mut said = String::new();
    eventually("the command of the far pane ends", || {
        said = fs::read_to_string(&file).unwrap_or_default();
        said.ends_with("end\n")
    });
    said
}

/// The near pane as the link of an agent: what it reads next.
fn near_next(near: &Near, pane: u64) -> impl Fn() -> String {
    let file = near.path.join("next");
    let line = format!(
        r#""$KEA_BIN" message next --json >'{}' 2>&1 &"#,
        file.display()
    );
    let typed = near.kea(&["pane", "send", &pane.to_string(), &line, "--enter"]);
    assert!(typed.status.success(), "{typed:?}");
    let work = near.path.join("state/kea-near/work.json");
    eventually("the near agent has a link", || {
        fs::read_to_string(&work)
            .is_ok_and(|text| text.contains(&format!(r#""pane":{pane},"process""#)))
    });
    move || {
        let mut said = Value::Null;
        eventually("the message is there", || {
            let text = fs::read(&file).unwrap_or_default();
            said = serde_json::from_slice(&text).unwrap_or_default();
            !said.is_null()
        });
        said["text"].as_str().unwrap().to_owned()
    }
}

#[test]
fn the_command_of_a_task_that_waits_has_the_level_of_its_pane() {
    let (far, _server) = home();
    let (near, _near_server, pane, agent) = two_machines(&far);
    allow(&far, &id_of(&near), "message");
    let folder = near.path.display();
    // The task is of this machine.
    let (code, task, errors) = near_asks(&near, pane, "new", "task create Prices");
    assert_eq!(code, 0, "{errors}");
    let task = task["task"].to_string();
    let (code, _, errors) = near_asks(&near, pane, "take", &format!("task claim {task}"));
    assert_eq!(code, 0, "{errors}");
    // As a script in the background would: without `KEA_PANE`, and only the server knows whose it is.
    let run = format!(
        r#"PATH="{folder}/bin:$PATH" XDG_CONFIG_HOME="{folder}/config" "$KEA_BIN" capture --on pc {agent} --json 2>'{folder}/watched'; true"#
    );
    let waits = near.kea(&["task", "wait", &task, "--until", &run]);
    assert!(waits.status.success(), "{waits:?}");
    let mut said = String::new();
    eventually("the command of the task looked", || {
        said = fs::read_to_string(near.path.join("watched")).unwrap_or_default();
        said.contains("\"error\"")
    });
    assert!(said.contains(r#""reason":"not_allowed""#), "{said}");
}

/// A client as one of another machine, in no pane there.
pub fn far_client(server: &Server) -> (Client, &'static str) {
    far_client_in(server, None)
}

pub fn far_client_in(server: &Server, pane: Option<PaneId>) -> (Client, &'static str) {
    let id = "0123456789abcdef0123456789abcdef";
    let mut client = server.client();
    let there = There {
        machine: id.to_owned().try_into().unwrap(),
        host: "mac".to_owned(),
        pane,
        name: None,
        app: None,
        project: None,
        guest_of: None,
    };
    client.ask(&Ask::Caller(there)).unwrap();
    (client, id)
}

#[test]
fn a_far_caller_gets_no_paths_and_no_comments_and_not_what_an_agent_asks() {
    let (far, server) = home();
    far.call(&["project", "new", "--local", "api", "--folder", &far.mark()]);
    let asks = r"printf '\033]7501;state=blocked:msg=bHMgLWw=\033\\'; exec sleep 1000";
    far.call(&["tab", "new", "api", "--", "sh", "-c", asks]);
    server.kill();
    far.change_state(|state| {
        state["projects"][1]["comments"] = json!([{
            "id": 1, "file": "/secret.rs", "first": 1, "last": 1,
            "quote": "let secret = 1;", "text": "why?", "state": "open"
        }]);
    });
    let id = "0123456789abcdef0123456789abcdef";
    allow(&far, id, "message");
    let server = far.serve();
    let (mut client, _) = far_client(&server);
    let shown = client.call("project.list", json!({})).unwrap().result;
    let shown = json!(shown).to_string();
    let folder = far.path.to_str().unwrap();
    // The project is local, so not even its name is there, nor that of its agent.
    assert!(!shown.contains("api") && !shown.contains(folder), "{shown}");
    let agents = client.call("agent.list", json!({})).unwrap().result;
    assert_eq!(json!(agents), json!({ "agents": [] }));
    let one = json!({ "project": "api" });
    let no = client.call("project.show", one).unwrap_err();
    assert_eq!(no, Reason::NoSuchProject);
    allow(&far, id, "read");
    let shown = json!(client.call("project.list", json!({})).unwrap().result).to_string();
    assert!(
        shown.contains(folder) && !shown.contains("secret"),
        "{shown}"
    );
    let task = far.call(&["task", "create", "Prices", "--project", "api"])["task"].take();
    let pane = tab(&far, DOES);
    let blocks =
        format!("\"$KEA_BIN\" task claim {task}; \"$KEA_BIN\" task block {task} 'the secret'");
    in_far_pane(&far, pane, "blocks", &blocks);
    let list = client.call("task.list", json!({})).unwrap().result;
    let (state, changed) = (client.state(), client.subscribe(None));
    for tasks in [json!(list), json!(state.tasks), json!(changed.tasks)] {
        let tasks = tasks.to_string();
        assert!(
            tasks.contains("an answer") && !tasks.contains("secret"),
            "{tasks}"
        );
    }
    // The person gave the task, so Kea tells them of the question.
    assert_eq!(state.notifications[0].title, "Prices");
    for all in [json!(state), json!(changed)] {
        assert!(!all.to_string().contains("secret"), "{all}");
    }
    assert_eq!(client.state().projects[1].comments, []);
    let told = client.subscribe(None);
    assert_eq!(told.changed[1].comments, []);
    let mut agents = || json!(client.call("agent.list", json!({})).unwrap().result).to_string();
    assert!(agents().contains("blocked") && !agents().contains("ls -l"));
    assert!(told.statuses.iter().all(|one| one.reported.asks.is_none()));
    allow(&far, id, "control");
    assert!(agents().contains("ls -l"));
    let shown = json!(client.call("project.list", json!({})).unwrap().result).to_string();
    assert!(shown.contains("secret"), "{shown}");

    // The level goes down while the other machine only listens.
    let told = client.subscribe(None);
    assert!(told.statuses.iter().any(|one| one.reported.asks.is_some()));
    assert_ne!(told.changed[1].comments, []);
    allow(&far, id, "read");
    far.call(&["tab", "new", "api", "--", "sh", "-c", asks]);
    loop {
        let told = client.changed();
        assert!(told.statuses.iter().all(|one| one.reported.asks.is_none()));
        assert!(told.changed.iter().all(|one| one.comments.is_empty()));
        if told.statuses.len() > 1 {
            break;
        }
    }
}

#[test]
fn a_level_that_goes_down_counts_for_what_is_open_already() {
    let (far, server) = home();
    let pane = tab(&far, "echo before; exec cat");
    let (mut listens, id) = far_client(&server);
    let (mut shows, _) = far_client(&server);
    let (mut searches, _) = far_client(&server);
    listens.subscribe(None);
    fs::write(far.path.join("secret.rs"), "").unwrap();
    pick::open(&mut searches, PickSource::Files).unwrap();
    pick::query(&mut searches, 1, "secret", 0, 5);
    while pick::picked(&mut searches).rows.is_empty() {}
    let stream = StreamId(1);
    let attach = Ask::Attach {
        stream,
        pane: PaneName::Id(PaneId(pane)),
        size: None,
        from: None,
    };
    shows.ask(&attach).unwrap();
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains("before") {
        if let Some(FromServer::Output(piece)) = shows.next() {
            seen.extend(piece.bytes);
        }
    }

    allow(&far, id, "read");
    pick::query(&mut searches, 2, "secre", 0, 5);
    loop {
        let picked = pick::picked(&mut searches);
        assert!(picked.number < 2 || picked.rows.is_empty(), "{picked:?}");
        if picked.state == PickState::Failed {
            break;
        }
    }

    allow(&far, id, "message");
    far.run(&["pane", "send", &pane.to_string(), "after", "--enter"]);
    loop {
        match shows.next() {
            Some(FromServer::Output(piece)) => {
                let text = String::from_utf8_lossy(&piece.bytes).into_owned();
                assert!(!text.contains("after"), "{text}");
            }
            Some(FromServer::Event(Event::Over { reason, .. })) => {
                assert_eq!(reason, Reason::NotAllowed);
                break;
            }
            Some(FromServer::Event(_)) => {}
            other => panic!("{other:?}"),
        }
    }

    far.run(&["project", "new", "--local", "hidden"]);
    std::thread::sleep(Duration::from_millis(300));
    let asked = RequestId::Number(99);
    listens.send(&Ask::ListCommands {}.encode(&asked).unwrap());
    // Before the answer come only events from before the change.
    loop {
        match listens.next() {
            Some(FromServer::Event(Event::Changed(told))) => {
                let told = json!(told).to_string();
                assert!(!told.contains("hidden"), "{told}");
            }
            Some(FromServer::Answer { .. }) => break,
            other => panic!("{other:?}"),
        }
    }
    allow(&far, id, "read");
    far.run(&["project", "new", "--local", "seen"]);
    let told = listens.changed();
    let names: Vec<_> = told.changed.iter().map(|one| one.name.as_str()).collect();
    assert!(names.contains(&"hidden"), "nothing is lost: {names:?}");
}

/// The next change that is so, for a client that says that it is there, as each one on another machine does.
fn change_comes(client: &mut Client, so: impl Fn(&Changed) -> bool) -> Changed {
    let until = Instant::now() + LIMIT;
    while Instant::now() < until {
        match client.next() {
            Some(FromServer::Event(Event::Alive {})) => {
                client.send(&Tell::Alive {}.encode().unwrap());
            }
            Some(FromServer::Event(Event::Changed(told))) if so(&told) => return *told,
            Some(FromServer::Event(_)) => {}
            other => panic!("{other:?}"),
        }
    }
    panic!("the change never comes");
}

#[test]
fn a_level_that_goes_up_again_brings_what_was_hidden_without_another_change() {
    let (far, server) = home();
    let (mut listens, id) = far_client(&server);
    let pane = tab(&far, DOES);
    let task = far.run(&["task", "create", "Prices", "--project", "shop"])["task"].to_string();
    in_far_pane(
        &far,
        pane,
        "claims",
        &format!("\"$KEA_BIN\" task claim {task}"),
    );
    listens.subscribe(None);
    listens.send(&Tell::Alive {}.encode().unwrap());

    allow(&far, id, "message");
    far.run(&["project", "new", "--local", "hidden"]);
    std::thread::sleep(Duration::from_millis(300));
    allow(&far, id, "read");
    change_comes(&mut listens, |told| {
        told.changed.iter().any(|one| one.name.as_str() == "hidden")
    });

    far.run(&["task", "wait", &task, "--until", "test -e /secret"]);
    let title = |told: &Changed| json!(told.tasks)[0]["on"]["title"].clone();
    change_comes(&mut listens, |told| title(told) == "a command");
    allow(&far, id, "control");
    change_comes(&mut listens, |told| title(told) == "test -e /secret");
}

#[test]
fn a_giver_that_may_only_read_does_not_hear_the_command() {
    let (far, _server) = home();
    let back = Back::new(&far);
    let (near, pane) = (&back.near, back.near_pane());
    let worker = tab(&far, DOES);
    let next = near_next(near, pane);
    let (code, task, errors) = near_asks(near, pane, "new", "task create Prices --on pc");
    assert_eq!(code, 0, "{errors}");
    let id = &task["task"];
    in_far_pane(
        &far,
        worker,
        "claims",
        &format!("\"$KEA_BIN\" task claim {id}"),
    );
    let settings = far
        .path
        .join(format!(".config/kea-{}/settings.toml", far.profile()));
    let old = fs::read_to_string(&settings).unwrap_or_default();
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(
        &settings,
        format!("{old}\n[allow]\n\"{}\" = \"read\"\n", id_of(near)),
    )
    .unwrap();
    let wait = format!("\"$KEA_BIN\" task wait {id} --for person --until 'test -e /secret'");
    in_far_pane(&far, worker, "waits", &wait);
    let said = next();
    assert!(
        said.contains("waits for the person") && !said.contains("secret"),
        "{said}"
    );
}

#[test]
fn a_machine_that_may_read_does_not_see_the_command_that_a_task_waits_for() {
    let (far, server) = home();
    let (mut client, id) = far_client(&server);
    allow(&far, id, "read");
    for title in [None, Some("Merge 88")] {
        let task = far.run(&["task", "create", "Prices", "--project", "shop"])["task"].to_string();
        let pane = tab(&far, DOES);
        in_far_pane(
            &far,
            pane,
            "claims",
            &format!("\"$KEA_BIN\" task claim {task}"),
        );
        let mut wait = vec!["task", "wait", &task, "--until", "test -e /secret"];
        wait.extend(title.iter().flat_map(|title| ["--title", *title]));
        far.run(&wait);
        let list = client.call("task.list", json!({})).unwrap().result;
        let state = client.state();
        for tasks in [&list["tasks"], &json!(state.tasks)] {
            let waits = tasks.as_array().unwrap().last().unwrap();
            assert_eq!(waits["state"], "waits", "{waits}");
            assert_eq!(waits["on"]["title"], title.unwrap_or("a command"));
            assert!(!tasks.to_string().contains("secret"), "{tasks}");
            assert!(waits["on"].get("watch").is_none(), "{waits}");
        }
    }
    allow(&far, id, "control");
    let list = json!(client.call("task.list", json!({})).unwrap().result);
    assert!(list.to_string().contains("secret"), "{list}");
}

/// The server here runs on after an update, and does not know `pane.own`. A person goes on.
#[test]
fn a_person_reaches_another_machine_past_an_older_server_here() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    fs::create_dir_all(near.path.join("state/kea-near")).unwrap();
    let listener = UnixListener::bind(near.path.join("state/kea-near/socket")).unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let hello = br#"{"versions":{"version":1,"oldest":1},"role":"server","machine":"0123456789abcdef0123456789abcdef","build":"0"}"#;
        while let Ok(Some(frame)) = frame::read(&mut stream, &mut Vec::new()) {
            let answer = match FromClient::decode(frame).unwrap() {
                FromClient::Hello(_) => {
                    let len = u32::try_from(hello.len() + 1).unwrap().to_be_bytes();
                    [&len[..], &[1], hello].concat()
                }
                FromClient::Request { id, .. } => Refused {
                    id: Some(id),
                    reason: Reason::UnknownCommand,
                    cause: None,
                    why: "no command has this name".to_owned(),
                }
                .encode()
                .unwrap(),
                other => panic!("{other:?}"),
            };
            stream.write_all(&answer).unwrap();
        }
    });
    near.run(&["project", "list"]);
}

/// A near server that stays connected to the far one, which has no way of its own back: its `ssh` fails.
pub struct Back<'a> {
    far: &'a Home,
    pub near: Near<'a>,
    pub server: Option<Server>,
    /// What `--on` takes there for the near machine.
    pub host: String,
}

impl<'a> Back<'a> {
    pub fn new(far: &'a Home) -> Back<'a> {
        let no_ssh = far.path.join("no-ssh");
        fs::create_dir_all(&no_ssh).unwrap();
        fs::write(no_ssh.join("ssh"), "#!/bin/sh\nexit 255\n").unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        fs::set_permissions(no_ssh.join("ssh"), mode).unwrap();
        let near = Near::new(far, &["pc"]);
        near.settings(&format!(
            "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n",
            far.profile()
        ));
        let server = Some(near.serve());
        let mut host = String::new();
        eventually("the near machine is connected there", || {
            let list = far.run(&["machine", "list"]);
            let first = &list["machines"][0];
            host = first["name"].as_str().unwrap_or_default().to_owned();
            first["connection"] == "connected from there"
        });
        let back = Back {
            far,
            near,
            server,
            host,
        };
        let list = back.near.kea(&["machine", "list"]);
        let list = String::from_utf8(list.stdout).unwrap();
        assert!(list.contains("connected from here"), "{list}");
        back
    }

    /// A command there, of a person in a usual terminal: no pane says anything.
    pub fn there(&self, args: &[&str]) -> Output {
        let mut kea = self.far.command(env!("CARGO_BIN_EXE_kea"));
        kea.env("PATH", self.far.path.join("no-ssh"));
        kea.args(["--on", &self.host]).args(args).output().unwrap()
    }

    pub fn near_pane(&self) -> u64 {
        let mark = self.far.mark();
        let tab = self.near.kea(&[
            "--json", "tab", "new", "here", "--", "sh", "-c", DOES, &mark,
        ]);
        let tab: Value = serde_json::from_slice(&tab.stdout).unwrap();
        tab["pane"].as_u64().unwrap()
    }
}

fn said_by(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn whoever_comes_backwards_has_the_level_of_its_machine() {
    let (far, _server) = home();
    let back = Back::new(&far);
    let pane = back.near_pane().to_string();
    let list = back.near.kea(&["--json", "machine", "list"]);
    let list: Value = serde_json::from_slice(&list.stdout).unwrap();
    // The one there.
    let id = list["machines"][0]["identity"].as_str().unwrap().to_owned();
    // The person there, with no claim at all, and no line in any settings.
    let out = back.there(&["capture", &pane]);
    assert!(out.status.success(), "{}", said_by(&out));
    let out = back.there(&["pane", "send", &pane, "true"]);
    assert!(out.status.success(), "{}", said_by(&out));
    back.near.settings(&format!(
        "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n[allow]\n\"{id}\" = \"message\"\n",
        far.profile()
    ));
    let out = back.there(&["capture", &pane]);
    let why = said_by(&out);
    assert!(
        !out.status.success() && why.contains("needs the level 'read'"),
        "{why}"
    );
    assert!(back.there(&["agents"]).status.success());
}

/// The window has no line for it in any settings, and no address.
#[test]
fn a_window_has_of_a_computer_of_the_account_only_what_that_one_allows() {
    let (far, _server) = home();
    let mut back = Back::new(&far);
    let list = back.near.kea(&["--json", "machine", "list"]);
    let list: Value = serde_json::from_slice(&list.stdout).unwrap();
    let id = list["machines"][0]["identity"].as_str().unwrap().to_owned();
    let allows = |back: &Back, level: &str| {
        back.near.settings(&format!(
            "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n[allow]\n\"{id}\" = \"{level}\"\n",
            far.profile()
        ));
    };
    let near = id_of(&back.near);
    let near = kea_client::MachineId::try_from(near).ok().unwrap();
    let profile = Profile::choose(Some(far.profile().into())).unwrap();
    // The name is only to show: which one it is, says the identity.
    let mut machine = Machine::of_account(&profile, "The big Mac", &near).unwrap();
    machine.through(far.socket());
    let refused = |error| match error {
        Err(Error::Refused(refused)) => refused.reason,
        _ => panic!("it is allowed"),
    };

    // It is away first, and that is no end.
    allows(&back, "read");
    back.server.take().unwrap().kill();
    let mut near_server = None;
    block_on(async {
        let mut tries = 0;
        let comes = machine.wait_for(&near, Role::App, |status| {
            if matches!(status, Status::Waiting { .. }) {
                tries += 1;
                if tries == 1 {
                    near_server = Some(back.near.serve_again());
                }
            }
        });
        let comes = tokio::time::timeout(Duration::from_secs(30), comes).await;
        let link = comes.expect("it comes back").unwrap();
        let connection = link.connection();
        let mut changes = connection.subscribe_account(None).await.unwrap();
        let mut copy = StateCopy::default();
        copy.apply(changes.next().await.unwrap()).unwrap();
        // The one there is local, so nothing says that it exists.
        assert!(copy.projects().is_empty());
        let args = json!({ "name": "new", "local": true });
        let new = connection.call("project.new".to_owned(), args.as_object().unwrap().clone());
        assert_eq!(refused(new.await.map(drop)), Reason::NotAllowed);

        // Nothing changes there, and the window still hears that it has no rows any more.
        allows(&back, "message");
        let ends = async { while changes.next().await.is_ok() {} };
        let ends = tokio::time::timeout(Duration::from_secs(30), ends).await;
        ends.expect("the connection ends");
    });

    block_on(async {
        let link = machine.wait_for(&near, Role::App, |_| {}).await.unwrap();
        let changes = link.connection().subscribe_account(None).await;
        assert_eq!(refused(changes.map(drop)), Reason::NotAllowed);
    });
    drop(near_server);
}

/// Else the person loses sight of an agent that they started. No other computer hears of it.
#[test]
fn work_for_a_local_project_shows_on_its_own_computer_and_on_no_other() {
    let (far, server) = home();
    let _server = without_ssh(&far, server);
    let back = Back::new(&far);
    let third = Home::new();
    let _third = third.serve();
    back.near.leads_to("studio", &third);
    let entry = |name: &str, profile: &str| {
        format!("[machines.{name}]\naddresses = [\"{name}\"]\nprofile = {profile:?}\n")
    };
    let both = entry("pc", far.profile()) + &entry("studio", third.profile());
    back.near.settings(&both);
    eventually("the third one is connected too", || {
        back.near.kea(&["machine", "list"]);
        third.run(&["machine", "list"])["machines"][0]["connection"] == "connected from there"
    });

    let new = format!(
        "\"$KEA_BIN\" tab new --on {} --name prices -- sh -c '{DOES}'",
        back.host
    );
    let lead = tab(&far, DOES);
    let said = in_far_pane(&far, lead, "starts", &new);
    let near = kea_client::MachineId::try_from(id_of(&back.near))
        .ok()
        .unwrap();
    let hears = |home: &Home| {
        let profile = Profile::choose(Some(home.profile().into())).unwrap();
        let mut machine = Machine::named(&profile, &back.host).unwrap().unwrap();
        machine.through(home.socket());
        block_on(async {
            let connection = machine.connect_to(Role::App, &near).await.unwrap();
            let mut changes = connection.subscribe_account(None).await.unwrap();
            changes.next().await.unwrap()
        })
    };
    let own = hears(&far);
    let [project] = &own.changed[..] else {
        panic!("{said} {own:?}");
    };
    assert_eq!(project.name, "shop");
    assert_eq!(project.tabs[0].name.as_deref(), Some("prices"));
    let other = hears(&third);
    assert!(
        other.projects.is_empty() && other.changed.is_empty(),
        "{other:?}"
    );
    let all = serde_json::to_string(&other).unwrap();
    assert!(!all.contains("shop") && !all.contains("prices"), "{all}");
}

/// The whole way of an orchestrator here with a worker there, with no line in any settings, by the lines of the guide.
#[test]
fn an_agent_starts_a_worker_on_another_machine_and_hears_of_it() {
    let (far, _server) = home();
    let _server = without_ssh(&far, _server);
    let back = Back::new(&far);
    let near = &back.near;
    let pane = back.near_pane();
    let help = near.kea(&["machine", "--help"]);
    let help = String::from_utf8(help.stdout).unwrap();
    let guide: Vec<_> = (help.lines())
        .filter_map(|line| line.strip_prefix("  \"$KEA_BIN\" "))
        .collect();
    let [task_new, tab_new, send, capture, show] = guide[..] else {
        panic!("{help}");
    };
    // The values of the guide, each a word of its own.
    let fill = |line: &str, values: &[(&str, &str)]| {
        let words = line.split(' ').map(|word| {
            let value = values.iter().find(|(name, _)| *name == word);
            value.map_or(word, |(_, value)| value)
        });
        words.collect::<Vec<_>>().join(" ")
    };
    let ran = |name: &str, command: String| {
        let (code, out, errors) = near_asks(near, pane, name, &command);
        assert_eq!(code, 0, "{command}: {errors}");
        out
    };
    let task = ran("task", task_new.to_owned())["task"].to_string();
    let program = format!("sh -c '{DOES}' {}", far.mark());
    let tab_new = fill(tab_new, &[("7", &task)])
        .replace("claude 'Run \"$KEA_BIN\" task read, and do it'", &program)
        .replace("--on pc", "--on pc --json");
    let worker = ran("tab", tab_new)["pane"].as_u64().unwrap();

    let takes = asks(&far, worker, "takes", "message next");
    is_linked(&far, worker);
    let worker_word = worker.to_string();
    let send = fill(send, &[("14", &worker_word)]).replace("<more work>", "And tell me");
    ran("work", send);
    let text = takes()["text"].as_str().unwrap().to_owned();
    assert!(text.ends_with("\n> And tell me"), "{text}");

    let near_takes = near_next(near, pane);
    let done = format!("\"$KEA_BIN\" task complete {task} ok");
    in_far_pane(&far, worker, "done", &done);
    let text = near_takes();
    let said = format!("task {task} \"Prices\" is completed");
    assert!(
        text.contains("of the machine pc") && text.contains(&said),
        "{text}"
    );
    let shown = ran("show", fill(show, &[("7", &task)]));
    assert_eq!(shown["task"]["state"], "done", "{shown}");
    ran("screen", fill(capture, &[("14", &worker_word)]));
}

#[test]
fn an_agent_there_asks_first_and_gets_the_answer() {
    let (far, _server) = home();
    let back = Back::new(&far);
    let pane = back.near_pane();
    let agent = tab(&far, DOES);
    let near_takes = near_next(&back.near, pane);
    let no_ssh = far.path.join("no-ssh");
    let ask = format!(
        "PATH=\"{}:$PATH\" \"$KEA_BIN\" send --on {} {pane} 'which port?' --json",
        no_ssh.display(),
        back.host
    );
    let sent = in_far_pane(&far, agent, "ask", &ask);
    assert!(sent.contains("\"message\":1"), "{sent}");
    let text = near_takes();
    let answer = format!("\"$KEA_BIN\" send --on pc {agent} --answer 1 -");
    assert!(text.contains(&answer), "{text}");

    let takes = asks(&far, agent, "takes", "message next");
    is_linked(&far, agent);
    // The near one answers over SSH, as before.
    let line = format!("send --on pc {agent} --answer 1 8080");
    let (code, _, errors) = near_asks(&back.near, pane, "answer", &line);
    assert_eq!(code, 0, "{errors}");
    // It has the way back.
    assert!(!errors.contains("there is no way back"), "{errors}");
    let (code, _, errors) = near_asks(&back.near, pane, "none", "send --on pc 99 hello");
    let (reason, why) = error(&errors);
    assert_eq!((code, &*reason), (1, "no_such_pane"), "{why}");
    let text = takes()["text"].as_str().unwrap().to_owned();
    assert!(text.ends_with("\n> 8080"), "{text}");
}

#[test]
fn a_connection_that_breaks_comes_again() {
    let (far, _server) = home();
    let back = Back::new(&far);
    // One after the other, at once: each use has a connection of its own.
    for _ in 0..2 {
        let out = back.there(&["project", "list"]);
        assert!(out.status.success(), "{}", said_by(&out));
    }
    // A use takes the connection, and the next one is what `ssh` in the folder is.
    let list = || back.far.run(&["machine", "list"])["machines"][0]["connection"].to_string();
    eventually("it is connected", || {
        list().contains("connected from there")
    });
    back.near.host("pc", "exit 255");
    eventually("the connection is gone", || {
        back.near.end_every_ssh();
        list().contains("away")
    });
    let out = back.there(&["send", "1", "hello"]);
    let why = said_by(&out);
    assert!(
        why.contains("is not connected at the moment: its connection to here was lost")
            && !why.contains("ssh")
            && why.contains("The message was not delivered"),
        "{why}"
    );
    fs::remove_file(back.near.path.join("hosts/pc")).unwrap();
    eventually("it comes again", || list().contains("connected from there"));
    let out = back.there(&["project", "list"]);
    assert!(out.status.success(), "{}", said_by(&out));
}

#[test]
fn a_machine_that_is_switched_off_is_not_connected() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    let _near_server = near.serve();
    let list = near.kea(&["--json", "machine", "list"]);
    let list: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list["machines"][0]["connection"], "-", "{list}");
    assert_eq!(near.tried(), [] as [String; 0]);
    assert_eq!(far.run(&["machine", "list"])["machines"], json!([]));
}

/// What the host prints for `--on` of a Mac has a `.local`, and capitals can differ.
#[test]
fn a_host_name_is_the_same_with_its_domain_and_in_capitals() {
    let (far, _server) = home();
    let mut back = Back::new(&far);
    back.host = format!("{}.local", back.host.to_uppercase());
    let out = back.there(&["agents"]);
    assert!(out.status.success(), "{}", said_by(&out));
}

/// A try that hangs for the 10 seconds that an address has is no connection that lived.
#[test]
fn a_machine_that_hangs_is_tried_with_growing_pauses() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.settings("[machines.pc]\naddresses = [\"pc\"]\n");
    near.host("pc", "exec sleep 30");
    let _near_server = near.serve();
    let mut tries = Vec::new();
    let mut count = 0;
    eventually("it was tried four times", || {
        count += near.tried().len();
        if count > tries.len() {
            tries.push(Instant::now());
        }
        tries.len() == 4
    });
    // 10 seconds and a pause of 2, and not of half a second again.
    let last = tries[3] - tries[2];
    assert!(last > Duration::from_millis(11_500), "{last:?}");
}

#[test]
fn a_caller_of_another_machine_lends_nothing() {
    let (far, server) = home();
    let id = "0123456789abcdef0123456789abcdef";
    allow(&far, id, "message");
    let (mut client, _) = far_client(&server);
    let victim = There {
        machine: "fedcba9876543210fedcba9876543210"
            .to_owned()
            .try_into()
            .unwrap(),
        host: "victim".to_owned(),
        pane: None,
        name: None,
        app: None,
        project: None,
        guest_of: None,
    };
    let refused = client.ask(&Ask::Lend(victim)).unwrap_err();
    assert_eq!(refused, Reason::NotAllowed);
    assert_eq!(far.run(&["machine", "list"])["machines"], json!([]));
}

#[test]
fn a_machine_that_went_away_right_after_a_use_is_away() {
    let (far, _server) = home();
    let back = Back::new(&far);
    back.near.host("pc", "exit 255");
    // Every connection that waited is used, and no next one comes.
    for _ in 0..2 {
        back.there(&["agents"]);
    }
    eventually("it is away", || {
        let list = far.run(&["machine", "list"]);
        list["machines"][0]["connection"]
            .as_str()
            .unwrap()
            .starts_with("away")
    });
}

/// Each try can ask the person for their key, such as 1Password on a Mac.
#[test]
fn a_refused_sign_in_is_not_tried_again_until_somebody_looks() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.settings("[machines.pc]\naddresses = [\"pc\"]\n");
    near.host(
        "pc",
        "echo 'me@pc: Permission denied (publickey).' >&2; exit 255",
    );
    let _near_server = near.serve();
    let list = || {
        let out = near.kea(&["--json", "machine", "list"]);
        let list: Value = serde_json::from_slice(&out.stdout).unwrap();
        list["machines"][0].clone()
    };
    eventually("it says so", || {
        let said = list();
        said["connection"] == "the sign-in was refused"
            && (said["why"].as_str())
                .is_some_and(|why| why.contains("Permission denied (publickey)"))
    });
    let table = near.kea(&["machine", "list"]).stdout;
    let table = String::from_utf8(table).unwrap();
    let (table, why) = table.split_once("\n\n").unwrap();
    assert!(!table.contains("publickey"), "{table}");
    assert!(why.contains("Permission denied (publickey)"), "{why}");
    assert!(
        why.contains("unlock it, and run 'kea machine connect'"),
        "{why}"
    );
    std::thread::sleep(Duration::from_secs(1));
    near.tried();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(near.tried(), [] as [String; 0]);
    list();
    eventually("it is tried again", || !near.tried().is_empty());
}

/// The main address can be silent in two ways: nothing answers, or something takes the connection and says nothing.
#[test]
fn a_silent_address_holds_up_neither_a_command_nor_the_server() {
    let mute = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = mute.local_addr().unwrap().port();
    let says_nothing = format!(
        "exec /usr/bin/ssh -F /dev/null -oBatchMode=yes -oConnectTimeout=10 -p {port} 127.0.0.1 true"
    );
    for silent in ["exec sleep 1000", &says_nothing] {
        let (far, _server) = home();
        let near = Near::new(&far, &["main", "pc"]);
        near.settings(&format!(
            "[machines.pc]\naddresses = [\"main\", \"pc\"]\nprofile = {:?}\n",
            far.profile()
        ));
        near.host("main", silent);
        let begin = Instant::now();
        near.run(&["project", "list"]);
        let took = begin.elapsed();
        assert!(took > Duration::from_millis(900), "{silent}: {took:?}");
        assert!(took < Duration::from_secs(5), "{silent}: {took:?}");
        let begin = Instant::now();
        let _near_server = near.serve();
        eventually("the server here is connected over the second one", || {
            let list = near.kea(&["machine", "list"]).stdout;
            String::from_utf8_lossy(&list).contains("connected from here over pc")
        });
        let took = begin.elapsed();
        assert!(took < Duration::from_secs(5), "{silent}: {took:?}");
    }
}

/// The program that keeps the keys was locked, and the person unlocks it for a connection of their own.
#[test]
fn a_connection_that_gets_through_ends_the_rest_after_a_refused_sign_in() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.settings(&format!(
        "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n",
        far.profile()
    ));
    // The server here has no `BY_HAND`. It is refused until the command got through.
    near.host(
        "pc",
        r#"if [ "$BY_HAND" ]; then sleep 2; touch "$near/unlocked"
        elif [ ! -e "$near/unlocked" ]; then
            echo refused >> "$near/refused"
            echo 'me@pc: Permission denied (publickey).' >&2; exit 255
        fi
        far"#,
    );
    let _near_server = near.serve();
    eventually("the server is refused", || {
        near.path.join("refused").exists()
    });
    let mut by_hand = near.command(env!("CARGO_BIN_EXE_kea"));
    by_hand.args(["--on", "pc", "project", "list"]);
    let out = by_hand.env("BY_HAND", "1").output().unwrap();
    assert!(out.status.success(), "{}", said_by(&out));
    // Asked there: a look at the list here would make it try.
    eventually("the server here is connected", || {
        let list = far.run(&["machine", "list"]);
        list["machines"][0]["connection"] == "connected from there"
    });
    // One try for one connection, and not again and again.
    let refused = fs::read_to_string(near.path.join("refused")).unwrap();
    assert!(refused.lines().count() <= 2, "{refused}");
}

/// The window keeps to the same, by the same code of `kea-client`.
#[test]
fn a_command_that_stays_rests_after_a_refused_sign_in() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.settings(&format!(
        "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n",
        far.profile()
    ));
    near.host(
        "pc",
        r#"if [ -e "$near/locked" ]; then
            echo refused >> "$near/refused"
            echo 'me@pc: Permission denied (publickey).' >&2; exit 255
        fi
        echo through >> "$near/through"
        far"#,
    );
    let _near_server = near.serve();
    let (output, errors) = (near.path.join("events"), near.path.join("errors"));
    let mut follow = near.command(env!("CARGO_BIN_EXE_kea"));
    follow.args(["events", "--on", "pc"]);
    follow.stdout(fs::File::create(&output).unwrap());
    let follow = follow.stderr(fs::File::create(&errors).unwrap()).spawn();
    let mut follow = follow.unwrap();
    eventually("it follows", || {
        fs::metadata(&output).is_ok_and(|file| file.len() > 0)
    });
    // Two of the server, and one of the command. The server would try again after one that is refused while the command
    // gets through: the keys can be unlocked by then.
    eventually("no connection is on its way", || {
        fs::read_to_string(near.path.join("through")).is_ok_and(|all| all.lines().count() == 3)
    });
    fs::write(near.path.join("locked"), "").unwrap();
    near.end_every_ssh();
    let refused = || {
        let refused = fs::read_to_string(near.path.join("refused")).unwrap_or_default();
        refused.lines().count()
    };
    // One of the server, and one of the command.
    eventually("both are refused", || refused() >= 2);
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(refused(), 2);
    let said = || fs::read_to_string(&errors).unwrap_or_default();
    assert!(said().contains("kea machine connect pc"), "{}", said());

    fs::remove_file(near.path.join("locked")).unwrap();
    let out = near.kea(&["machine", "connect", "pc"]);
    assert!(out.status.success(), "{}", said_by(&out));
    eventually("the command is back too", || {
        said().contains("connected to pc again")
    });
    follow.kill().unwrap();
    follow.wait().unwrap();
}

/// What `kea machine connect` says of its one machine, and how it ended.
fn connects(out: &Output) -> (Option<i32>, Value) {
    let said: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    (out.status.code(), said["machines"][0].clone())
}

#[test]
fn a_person_need_not_wait_for_the_next_try() {
    let (far, _server) = home();
    let near = Near::new(&far, &["main", "pc"]);
    near.settings(&format!(
        "[machines.pc]\naddresses = [\"main\", \"pc\"]\nprofile = {:?}\n",
        far.profile()
    ));
    near.host("main", "echo 'no route' >&2; exit 255");
    near.host(
        "pc",
        "echo 'me@pc: Permission denied (publickey).' >&2; exit 255",
    );
    let _near_server = near.serve();
    let connect = || connects(&near.kea(&["--json", "machine", "connect", "pc"]));
    let (code, said) = connect();
    let why = said["why"].as_str().unwrap();
    assert_eq!((code, &said["connected"]), (Some(1), &json!(false)));
    for part in [
        "main: no route",
        "pc: me@pc: Permission denied",
        "unlock it",
    ] {
        assert!(why.contains(part), "{why}");
    }
    // Nobody but the command ends this pause of an hour.
    fs::remove_file(near.path.join("hosts/pc")).unwrap();
    let begin = Instant::now();
    let (code, said) = connect();
    let expected = json!({
        "name": "pc", "connected": true, "connection": "connected from here over pc", "why": null
    });
    assert_eq!((code, said), (Some(0), expected));
    assert!(begin.elapsed() < Duration::from_secs(5));
}

/// This computer cannot open anything to the other one, but a window there is connected to here.
#[test]
fn a_client_from_there_lets_its_own_server_connect() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.settings(&format!(
        "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n",
        far.profile()
    ));
    near.host(
        "pc",
        r#"[ "$BY_HAND" ] || [ -e "$near/unlocked" ] || {
            echo refused >> "$near/refused"
            echo 'me@pc: Permission denied (publickey).' >&2; exit 255; }
        far"#,
    );
    let _near_server = near.serve();
    let connect = || connects(&far.kea(&["--json", "machine", "connect", "laptop"]));
    let (code, said) = connect();
    assert_eq!(code, Some(1));
    let why = said["why"].as_str().unwrap();
    assert!(
        why.contains("Nothing from another computer is connected"),
        "{why}"
    );
    assert!(why.contains("On laptop, open the window of Kea"), "{why}");

    // `kea events` stays connected as the window does.
    let mut events = near.command(env!("CARGO_BIN_EXE_kea"));
    events.args(["--on", "pc", "events"]).env("BY_HAND", "1");
    let out = fs::File::create(near.path.join("events")).unwrap();
    let mut events = events.stdout(out).spawn().unwrap();
    eventually(
        "it is connected, and the server there was refused again",
        || {
            let events = fs::metadata(near.path.join("events")).unwrap().len();
            let refused = fs::read_to_string(near.path.join("refused")).unwrap_or_default();
            events > 0 && refused.lines().count() >= 2
        },
    );
    // It is never connected yet, so the name of this host is what it will come with.
    let host = Command::new("uname").arg("-n").output().unwrap().stdout;
    let host = String::from_utf8(host).unwrap();
    let host = host.trim().split('.').next().unwrap();
    fs::write(near.path.join("unlocked"), "").unwrap();
    let by_host = far.kea(&["--json", "machine", "connect", host]);
    // The name of the settings there, which that server never reached itself.
    let folder = far.path.join(format!(".config/kea-{}", far.profile()));
    fs::create_dir_all(&folder).unwrap();
    let settings = "[machines.laptop]\naddresses = [\"laptop\"]\nconnect = false\n";
    fs::write(folder.join("settings.toml"), settings).unwrap();
    let known = far
        .path
        .join(format!("state/kea-{}/machines", far.profile()));
    fs::create_dir_all(&known).unwrap();
    fs::write(known.join("laptop"), id_of(&near)).unwrap();
    let by_name = connect();
    events.kill().unwrap();
    events.wait().unwrap();
    for (code, said) in [connects(&by_host), by_name] {
        let there = json!("connected from there");
        assert_eq!((code, &said["connection"]), (Some(0), &there), "{said}");
    }
}

/// The computer has just started. A try of the server waits for the locked keys, and is refused only after the person
/// unlocked them for the window.
#[test]
fn a_try_that_is_refused_after_another_one_got_through_is_made_again_at_once() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.settings(&format!(
        "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n",
        far.profile()
    ));
    near.host(
        "pc",
        r#"if [ ! "$BY_HAND" ] && [ ! -e "$near/waited" ]; then
            touch "$near/waits"
            while [ ! -e "$near/unlocked" ]; do sleep 0.1; done
            sleep 1; touch "$near/waited"
            echo 'me@pc: Permission denied (publickey).' >&2; exit 255
        fi
        far"#,
    );
    let _near_server = near.serve();
    eventually("the server waits for the keys", || {
        near.path.join("waits").exists()
    });
    let mut by_hand = near.command(env!("CARGO_BIN_EXE_kea"));
    by_hand.args(["--on", "pc", "project", "list"]);
    let out = by_hand.env("BY_HAND", "1").output().unwrap();
    assert!(out.status.success(), "{}", said_by(&out));
    fs::write(near.path.join("unlocked"), "").unwrap();
    // Asked there: a look at the list here would make it try.
    eventually("the server here is connected", || {
        let list = far.run(&["machine", "list"]);
        list["machines"][0]["connection"] == "connected from there"
    });
}

/// The connections that a server lends share one login. When that one is dead, each new `ssh` would wait in it.
#[test]
fn a_dead_login_that_connections_share_holds_up_no_new_one() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.settings(&format!(
        "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n",
        far.profile()
    ));
    near.host("pc", r#"[ ! -e "$near/dead" ] || exec sleep 60; far"#);
    let _near_server = near.serve();
    eventually("it is connected", || {
        let list = far.run(&["machine", "list"]);
        list["machines"][0]["connection"] == "connected from there"
    });
    near.run(&["project", "list"]);
    let calls = fs::read_to_string(near.path.join("calls")).unwrap();
    let shares = |call: &&str| call.contains("ControlMaster=auto");
    let (lent, own): (Vec<_>, Vec<_>) = calls.lines().partition(shares);
    assert!(!lent.is_empty(), "{calls}");
    // That of the command.
    assert_eq!(own.len(), 1, "{calls}");

    fs::write(near.path.join("dead"), "").unwrap();
    near.signal_every_ssh("-STOP");
    // Those of before answer nobody, so only a new one can.
    let host = far.run(&["machine", "list"])["machines"][0]["name"].take();
    let host = host.as_str().unwrap();
    eventually("a command gets through again", || {
        let mut kea = far.command(env!("CARGO_BIN_EXE_kea"));
        kea.args(["--on", host, "project", "list"]);
        kea.output().unwrap().status.success()
    });
}

/// The first address is silent, as that of a network that is not there, and to open a connection takes a while.
#[test]
fn many_commands_at_once_get_through_over_lent_connections() {
    let (far, _server) = home();
    let near = Near::new(&far, &["main", "pc"]);
    near.settings(&format!(
        "[machines.pc]\naddresses = [\"main\", \"pc\"]\nprofile = {:?}\n",
        far.profile()
    ));
    near.host("main", "exec sleep 60");
    near.host("pc", "sleep 0.2; far");
    let _near_server = near.serve();
    let list = || {
        let list = far.run(&["machine", "list"]);
        // It is empty at first.
        list["machines"].get(0).cloned().unwrap_or_default()
    };
    eventually("it is connected", || {
        list()["connection"] == "connected from there"
    });
    let host = list()["name"].as_str().unwrap().to_owned();
    let begin = Instant::now();
    let all: Vec<_> = (0..14)
        .map(|_| {
            let mut kea = far.command(env!("CARGO_BIN_EXE_kea"));
            kea.args(["--on", &host, "project", "list"]);
            kea.stdout(Stdio::null()).stderr(Stdio::piped());
            kea.spawn().unwrap()
        })
        .collect();
    for one in all {
        let out = one.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", said_by(&out));
    }
    // One after the other, they need more than a second each.
    let took = begin.elapsed();
    assert!(took < Duration::from_secs(6), "{took:?}");
}

/// Processor time and not time, so a slow computer does not matter. Only Linux tells it of another process.
#[cfg(target_os = "linux")]
#[test]
fn a_server_that_lends_connections_rests() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.settings(&format!(
        "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n",
        far.profile()
    ));
    let near_server = near.serve();
    // Both spares are there.
    eventually("two are lent", || {
        let tried = fs::read_to_string(near.path.join("tried")).unwrap_or_default();
        tried.lines().count() >= 2
    });
    // In hundredths of a second.
    let used = || {
        let path = format!("/proc/{}/stat", near_server.process.id());
        let stat = fs::read_to_string(path).unwrap();
        let (_, stat) = stat.rsplit_once(')').unwrap();
        let fields: Vec<_> = stat.split_whitespace().collect();
        fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
    };
    std::thread::sleep(Duration::from_secs(1));
    let before = used();
    std::thread::sleep(Duration::from_secs(2));
    let used = used() - before;
    assert!(used < 50, "{used}");
}

/// Each try there can ask the person for their key, so an agent here cannot make it happen again and again.
#[test]
fn a_client_from_there_is_not_asked_again_and_again() {
    let (far, _server) = home();
    let near = Near::new(&far, &["pc"]);
    near.settings(&format!(
        "[machines.pc]\naddresses = [\"pc\"]\nprofile = {:?}\n",
        far.profile()
    ));
    near.host(
        "pc",
        r#"[ "$BY_HAND" ] || { echo refused >> "$near/refused"
            echo 'me@pc: Permission denied (publickey).' >&2; exit 255; }
        far"#,
    );
    let _near_server = near.serve();
    let mut events = near.command(env!("CARGO_BIN_EXE_kea"));
    events.args(["--on", "pc", "events"]).env("BY_HAND", "1");
    let mut events = events.stdout(Stdio::null()).spawn().unwrap();
    let refused = || {
        let refused = fs::read_to_string(near.path.join("refused")).unwrap_or_default();
        refused.lines().count()
    };
    // At its start, and when the client got through.
    eventually("the server there was refused twice", || refused() == 2);
    let asks = || {
        let mut kea = far.command(env!("CARGO_BIN_EXE_kea"));
        kea.args(["machine", "connect", "laptop"]);
        kea.stdout(Stdio::null()).spawn().unwrap()
    };
    let mut asks = [asks(), asks(), asks()];
    eventually("it is tried for the first one", || refused() == 3);
    std::thread::sleep(Duration::from_secs(2));
    let tried = refused();
    for one in asks.iter_mut().chain([&mut events]) {
        one.kill().unwrap();
        one.wait().unwrap();
    }
    assert_eq!(tried, 3);
}

/// The far server, started again where `ssh` only leaves a note.
pub fn without_ssh(far: &Home, server: Server) -> Server {
    let socket = server.socket.clone();
    server.kill();
    let folder = far.path.join("no-ssh-of-the-server");
    fs::create_dir_all(&folder).unwrap();
    let ssh = "#!/bin/sh\necho \"$@\" >> \"$(dirname \"$0\")/dialled\"\nexit 255\n";
    fs::write(folder.join("ssh"), ssh).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    fs::set_permissions(folder.join("ssh"), mode).unwrap();
    let mut kea = far.command(env!("CARGO_BIN_EXE_kea"));
    let path = std::env::var("PATH").unwrap();
    kea.env("PATH", format!("{}:{path}", folder.display()));
    kea.arg("serve");
    Server::start(kea, socket)
}

/// Also over a new start of the server of the task.
#[test]
fn the_giver_on_a_machine_that_was_away_hears_once_that_the_task_is_done() {
    let (far, server) = home();
    let server = without_ssh(&far, server);
    let back = Back::new(&far);
    let near = &back.near;
    let pane = back.near_pane();
    let worker = tab(&far, DOES);
    let near_takes = near_next(near, pane);
    let (_, list, _) = near_asks(near, pane, "list", "project list --on pc");
    let new = format!(
        "task create Prices --project {} --on pc",
        list["projects"][0]["id"]
    );
    let (code, task, errors) = near_asks(near, pane, "new", &new);
    assert_eq!(code, 0, "{errors}");
    let task = task["task"].clone();
    let shown = far.run(&["task", "read", &task.to_string()]);
    assert_eq!(shown["task"]["from_there"]["pane"], pane, "{shown}");

    near.host("pc", "exit 255");
    let list = || far.run(&["machine", "list"])["machines"][0]["connection"].to_string();
    eventually("the machine is away", || {
        near.end_every_ssh();
        list().contains("away")
    });
    let done = format!("\"$KEA_BIN\" task claim {task} && \"$KEA_BIN\" task complete {task} ok");
    in_far_pane(&far, worker, "done", &done);
    let _server = without_ssh(&far, server);
    fs::remove_file(near.path.join("hosts/pc")).unwrap();
    let text = near_takes();
    assert!(text.contains("is completed"), "{text}");
    // Its address is only what it said itself.
    let dialled = far.path.join("no-ssh-of-the-server/dialled");
    assert!(!dialled.exists(), "{:?}", fs::read_to_string(dialled));
    // It is not owed any more, so a new start sends nothing.
    let work = far
        .path
        .join(format!("state/kea-{}/work.json", far.profile()));
    eventually("nothing is owed", || {
        let saved: Value = serde_json::from_slice(&fs::read(&work).unwrap()).unwrap();
        saved["owed"] == json!([])
    });
    let all = near.kea(&["--json", "messages"]);
    let all: Value = serde_json::from_slice(&all.stdout).unwrap();
    assert_eq!(all["messages"].as_array().unwrap().len(), 1, "{all}");
}

/// A pane names no project: what it starts goes to one place for its own project, which goes with its last pane.
#[test]
fn a_pane_of_another_machine_starts_work_without_a_project_there() {
    let (far, server) = home();
    let _server = without_ssh(&far, server);
    let back = Back::new(&far);
    let near = &back.near;
    let pane = back.near_pane();
    let projects = || {
        far.run(&["project", "list"])["projects"]
            .as_array()
            .unwrap()
            .clone()
    };
    let before = projects().len();
    let (code, task, errors) = near_asks(near, pane, "task", "task create Prices --on pc");
    assert_eq!(code, 0, "{errors}");
    let new = format!("tab new --task {} --on pc", task["task"]);
    let (code, first, errors) = near_asks(near, pane, "first", &new);
    assert_eq!(code, 0, "{errors}");
    let (code, second, errors) = near_asks(near, pane, "second", "tab new --on pc");
    assert_eq!(code, 0, "{errors}");
    let all = projects();
    assert_eq!(all.len(), before + 1, "{all:?}");
    let guest = &all[before];
    assert_eq!(
        (&guest["name"], &guest["guest_of"]["project"]["name"]),
        (&json!("here"), &json!("here")),
        "{guest}"
    );
    assert_eq!(guest["tabs"].as_array().unwrap().len(), 2, "{guest}");

    // An agent in it hears whom it helps and who gave its task, and it has no README of its own.
    let hello = |tab: &Value, name: &str| {
        let pane = tab["pane"].as_u64().unwrap();
        in_far_pane(&far, pane, name, "\"$KEA_BIN\" guide hello")
    };
    let heard = hello(&first, "with-task");
    let gave = format!("is from the agent in pane {pane} on ");
    assert!(
        heard.contains("You help \"here\", a project of another machine"),
        "{heard}"
    );
    assert!(heard.contains(&gave), "{heard}");
    // The task is here, and so is its thread: Kea brings the note to the other machine.
    let tells = format!("task reply {} --wake ", task["task"]);
    assert!(heard.contains(&tells), "{heard}");
    let first_pane = first["pane"].to_string();
    let why = far.fails(&["pane", "orchestrator", &first_pane]).2;
    assert!(why.contains("its orchestrator is there"), "{why}");
    let heard = hello(&second, "without-task");
    assert!(
        heard.contains("You help \"here\"") && !heard.contains("You are a helper"),
        "{heard}"
    );
    let refused = far.kea(&["project", "notes", &guest["id"].to_string()]);
    assert!(
        said_by(&refused).contains("the README is there"),
        "{}",
        said_by(&refused)
    );
    assert!(!far.path.join("kea/here-2").exists());

    // It stays for a task that is not done, also without a pane, and goes when that ends. Not `close`: a shell that
    // still reads its startup files is busy, so its pane would be hidden, and the place would stay.
    for tab in [first, second] {
        far.run(&["pane", "end", &tab["pane"].to_string()]);
    }
    let has_no_pane = || {
        let all = projects();
        let guest = all.iter().find(|project| project["id"] == guest["id"]);
        guest.is_some_and(|guest| {
            let is_empty = |list: &str| guest[list].as_array().is_none_or(Vec::is_empty);
            is_empty("tabs") && is_empty("hidden")
        })
    };
    eventually("the place has no pane", has_no_pane);
    far.run(&["task", "cancel", &task["task"].to_string()]);
    eventually("the place is gone", || projects().len() == before);

    // And with its last pane, when there is no task.
    let (code, third, errors) = near_asks(near, pane, "third", "tab new --on pc");
    assert_eq!(code, 0, "{errors}");
    assert_eq!(projects().len(), before + 1);
    far.run(&["pane", "end", &third["pane"].to_string()]);
    eventually("the place is gone again", || projects().len() == before);
}

/// How many places for guests are there.
fn guests(far: &Home) -> usize {
    let list = far.run(&["project", "list"]);
    let all = list["projects"].as_array().unwrap().iter();
    all.filter(|project| !project["guest_of"].is_null()).count()
}

/// Starts a program from a near pane there that lasts, and gives its process.
fn starts_there(back: &Back, name: &str, more: &str) -> String {
    let file = back.near.path.join(format!("{name}.pid"));
    let script = format!("echo $$ >\"{}\"; exec sleep 1000", file.display());
    let new = format!("tab new {more} --on pc -- sh -c '{script}'");
    let (code, _, errors) = near_asks(&back.near, back.near_pane(), name, &new);
    assert_eq!(code, 0, "{errors}");
    let mut process = String::new();
    eventually("the program runs", || {
        process = fs::read_to_string(&file).unwrap_or_default();
        process.ends_with('\n')
    });
    assert!(runs(&process));
    process
}

fn runs(process: &str) -> bool {
    let there = Command::new("kill").args(["-0", process.trim()]).output();
    there.unwrap().status.success()
}

fn is_connected(near: &Near) -> bool {
    let list = near.kea(&["machine", "list"]);
    String::from_utf8_lossy(&list.stdout).contains("connected from here")
}

fn goes_away(near: &Near) {
    near.host("pc", "exit 255");
    eventually("the machine is away", || {
        near.end_every_ssh();
        !is_connected(near)
    });
}

fn comes_back(near: &Near) {
    fs::remove_file(near.path.join("hosts/pc")).unwrap();
    eventually("the machine is back", || is_connected(near));
}

/// What a command on the near machine gives.
fn gives(near: &Near, args: &[&str]) -> Value {
    let out = near.kea(&[&["--json"], args].concat());
    assert!(out.status.success(), "{args:?}: {}", said_by(&out));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// What the near machine told the person by itself.
fn told(near: &Near) -> Vec<String> {
    let list = gives(near, &["notify", "list"]);
    let all = list["notifications"].as_array().unwrap().iter();
    all.map(|one| format!("{}. {}", one["title"], one["text"]).replace('"', ""))
        .collect()
}

/// At once, or when the other machine is back.
#[test]
fn archiving_a_local_project_ends_what_it_started_on_another_machine() {
    let (far, server) = home();
    let _server = without_ssh(&far, server);
    let back = Back::new(&far);
    let near = &back.near;
    let archive = || {
        let out = near.kea(&["project", "archive", "here", "--open", "end"]);
        assert!(out.status.success(), "{}", said_by(&out));
        said_by(&out)
    };
    let process = starts_there(&back, "first", "");
    let said = archive();
    assert_eq!((guests(&far), runs(&process), &said[..]), (0, false, ""));

    near.kea(&["project", "unarchive", "here"]);
    let process = starts_there(&back, "second", "");
    goes_away(near);
    let said = archive();
    assert!(said.contains("pc cannot be reached now"), "{said}");
    assert!(guests(&far) == 1 && runs(&process));
    comes_back(near);
    eventually("it ended there too", || guests(&far) == 0);
    assert!(!runs(&process));
}

/// The text is safe, and the person hears of it once. After somebody saved it, the rest goes while the machine stays there.
#[test]
fn text_that_is_not_saved_there_keeps_what_an_archived_project_started() {
    let Some(folder) = neovims().into_iter().next() else {
        return;
    };
    let editors = Editors::new(&folder);
    let back = Back::new(&editors.home);
    let (process, pane) = has_text_there(&editors, &back);
    goes_away(&back.near);
    let words = ["project", "archive", "here", "--open", "end"];
    let out = back.near.kea(&words);
    assert!(out.status.success(), "{}", said_by(&out));
    comes_back(&back.near);
    eventually("the person hears it", || !told(&back.near).is_empty());
    for _ in 0..2 {
        goes_away(&back.near);
        comes_back(&back.near);
    }
    goes_once_saved(&editors, &process, &pane);
    let told = told(&back.near);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].starts_with("here is archived, but not yet on pc. Not saved there: ")
            && told[0].contains("a.txt"),
        "{told:?}"
    );
}

/// The same, but the command says it.
#[test]
fn text_that_is_not_saved_there_keeps_what_a_removed_project_started() {
    let Some(folder) = neovims().into_iter().next() else {
        return;
    };
    let editors = Editors::new(&folder);
    let back = Back::new(&editors.home);
    let (process, pane) = has_text_there(&editors, &back);
    let words = ["project", "remove", "here", "--open", "end"];
    let gone = gives(&back.near, &[&words[..], &["--delete-all-data"]].concat());
    let waits = gone["waits"].as_str().unwrap();
    assert!(
        waits.starts_with("here is removed, but not yet on pc. Not saved there: "),
        "{waits}"
    );
    goes_once_saved(&editors, &process, &pane);
    assert_eq!(told(&back.near), [] as [String; 0]);
}

/// A program and an editor with text that is not saved, in the place for guests: the process and the pane.
fn has_text_there(editors: &Editors, back: &Back) -> (String, String) {
    let far = &editors.home;
    let process = starts_there(back, "first", "");
    let list = far.run(&["project", "list"])["projects"].take();
    let mut all = list.as_array().unwrap().iter();
    let place = all.find(|project| !project["guest_of"].is_null()).unwrap();
    let shown = far.run(&["project", "show", &place["id"].to_string()]);
    let tab = shown["project"]["tabs"][0]["layout"]["pane"]["id"].to_string();
    let pane = far.call(&["edit", &tab, "shop/a.txt"])["pane"].to_string();
    editors.press(&pane, &["i", "h", "i", "escape"]);
    eventually("the text is not saved", || {
        far.call(&["editor", "show", &pane])["editor"]["unsaved"] == true
    });
    (process, pane)
}

fn goes_once_saved(editors: &Editors, process: &str, pane: &str) {
    let far = &editors.home;
    assert!(guests(far) == 1 && runs(process));
    editors.type_text(pane, ":w");
    editors.press(pane, &["enter"]);
    eventually("it goes", || guests(far) == 0);
    assert!(!runs(process));
    let file = fs::read_to_string(far.path.join("shop/a.txt")).unwrap();
    assert!(file.starts_with("hiline 1\n"), "{file}");
}

/// The command says what the person can do there. After that, the rest goes by itself.
#[test]
fn a_machine_with_a_limit_keeps_what_an_archived_project_started() {
    let (far, server) = home();
    let _server = without_ssh(&far, server);
    let back = Back::new(&far);
    let process = starts_there(&back, "first", "");
    allow(&far, &id_of(&back.near), "message");
    let words = ["project", "archive", "here", "--open", "end"];
    let waits = gives(&back.near, &words)["waits"].take();
    let why = "here is archived, but not yet on pc. The settings there limit this computer. Give it 'control' in \
               [allow], and the rest goes by itself";
    assert_eq!(waits, why);
    assert!(guests(&far) == 1 && runs(&process));
    allow(&far, &id_of(&back.near), "control");
    eventually("it goes", || guests(&far) == 0);
    assert!(!runs(&process));
    assert_eq!(told(&back.near), [] as [String; 0]);
}

/// At once, or when the other machine is back: also when the server here is a new one by then, and the project is gone.
#[test]
fn removing_a_local_project_removes_what_it_started_on_another_machine() {
    let (far, server) = home();
    let _server = without_ssh(&far, server);
    let mut back = Back::new(&far);
    let left = || {
        let tasks = far.run(&["task", "list"])["tasks"].take();
        (guests(&far), tasks.as_array().unwrap().len())
    };
    let starts = |back: &Back, name: &str| {
        let pane = back.near_pane();
        let task = format!("{name}-task");
        let (_, task, errors) = near_asks(&back.near, pane, &task, "task create Prices --on pc");
        assert_eq!(left(), (1, 1), "{errors}");
        starts_there(back, name, &format!("--task {}", task["task"]))
    };
    let remove = |back: &Back| {
        let words = ["project", "remove", "here", "--open", "end"];
        let out = back
            .near
            .kea(&[&words[..], &["--delete-all-data"]].concat());
        assert!(out.status.success(), "{}", said_by(&out));
        said_by(&out)
    };
    let process = starts(&back, "first");
    let said = remove(&back);
    assert_eq!((left(), runs(&process)), ((0, 0), false), "{said}");
    assert!(!said.contains("pc"), "{said}");

    back.near.kea(&["project", "new", "--local", "here"]);
    let process = starts(&back, "second");
    goes_away(&back.near);
    let said = remove(&back);
    assert!(said.contains("pc cannot be reached now"), "{said}");
    assert_eq!((left(), runs(&process)), ((1, 1), true));
    back.server.take().unwrap().kill();
    back.server = Some(back.near.serve_again());
    let list = back.near.kea(&["--json", "project", "list"]);
    let list: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list["projects"], json!([]));
    fs::remove_file(back.near.path.join("hosts/pc")).unwrap();
    eventually("it is gone there too", || left() == (0, 0));
    assert!(!runs(&process));
}

/// The same project is on both machines, and the agent that gave the task reads the report after the pane is closed.
#[test]
fn a_project_of_the_same_name_there_is_not_in_the_way_and_a_report_stays() {
    let (far, server) = home();
    let _server = without_ssh(&far, server);
    let back = Back::new(&far);
    let near = &back.near;
    let pane = back.near_pane();
    far.run(&["project", "new", "--local", "here"]);
    let (code, task, errors) = near_asks(near, pane, "task", "task create Prices --on pc");
    assert_eq!(code, 0, "{errors}");
    let task = &task["task"];
    let new = format!("tab new --task {task} --on pc");
    let (code, tab, errors) = near_asks(near, pane, "tab", &new);
    assert_eq!(code, 0, "{errors}");
    let names = || {
        let all = far.run(&["project", "list"]);
        let all = all["projects"].as_array().unwrap().iter();
        all.map(|one| one["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert!(names().contains(&"here 2".to_owned()), "{:?}", names());

    let worker = tab["pane"].as_u64().unwrap();
    let does = format!(
        "\"$KEA_BIN\" guide hello; \"$KEA_BIN\" task claim {task}; \"$KEA_BIN\" task complete {task} 'All of them are right'"
    );
    let heard = in_far_pane(&far, worker, "done", &does);
    assert!(heard.contains("You help \"here\", a project"), "{heard}");
    far.run(&["pane", "end", &worker.to_string()]);
    eventually("the pane is gone", || {
        !far.kea(&["capture", &worker.to_string()]).status.success()
    });
    let show = format!("task read {task} --on pc");
    let (code, shown, errors) = near_asks(near, pane, "show", &show);
    assert_eq!(code, 0, "{errors}");
    assert!(
        shown.to_string().contains("All of them are right"),
        "{shown}"
    );

    // Nobody sees the place now, so it makes room for a name that a person chooses.
    far.run(&["project", "new", "--local", "here 2"]);
    assert_eq!(names().iter().filter(|name| *name == "here 2").count(), 1);
}

/// What a helper starts on the machine of the project that it helps goes to that project.
#[test]
fn a_helper_starts_work_back_in_the_project_itself() {
    let (far, server) = home();
    let _server = without_ssh(&far, server);
    let back = Back::new(&far);
    let near = &back.near;
    let pane = back.near_pane();
    let (code, tab, errors) = near_asks(near, pane, "tab", "tab new --on pc");
    assert_eq!(code, 0, "{errors}");
    let new = format!("\"$KEA_BIN\" tab new --on {}", back.host);
    let said = in_far_pane(&far, tab["pane"].as_u64().unwrap(), "back", &new);
    let list = near.kea(&["--json", "project", "list"]);
    let list: Value = serde_json::from_slice(&list.stdout).unwrap();
    let [project] = &list["projects"].as_array().unwrap()[..] else {
        panic!("{list}")
    };
    assert_eq!(project["tabs"].as_array().unwrap().len(), 2, "{said}");
}

/// The task and its thread are only on the far machine, and its giver works on the near one.
#[test]
fn a_giver_on_another_machine_answers_the_question_that_blocks_its_task() {
    let (far, _server) = home();
    let back = Back::new(&far);
    let near = &back.near;
    let pane = back.near_pane();
    let worker = tab(&far, DOES);
    let near_takes = near_next(near, pane);
    let (code, task, errors) = near_asks(near, pane, "new", "task create Prices --on pc");
    assert_eq!(code, 0, "{errors}");
    let id = &task["task"];
    let asks =
        format!("\"$KEA_BIN\" task claim {id}; \"$KEA_BIN\" task block {id} 'May I deploy?'");
    in_far_pane(&far, worker, "asks", &asks);
    let state = || far.run(&["task", "read", &id.to_string()])["task"].clone();
    let question = state()["on"]["question"].clone();
    let text = near_takes();
    let how = format!("Answer it: \"$KEA_BIN\" task reply {question} -, with --on and");
    assert!(
        text.contains("May I deploy?") && text.contains(&how),
        "{text}"
    );
    let yes = format!("task reply {question} Yes --on pc");
    let (code, _, errors) = near_asks(near, pane, "yes", &yes);
    assert_eq!(code, 0, "{errors}");
    assert_eq!(state()["state"], "working");
    let shown = far.run(&["task", "read", &id.to_string()]);
    let answer = &shown["thread"][1];
    assert_eq!(answer["from_there"]["pane"], pane, "{shown}");
    assert_eq!((&answer["to"], &answer["text"]), (&question, &json!("Yes")));
}

#[test]
fn a_giver_on_another_machine_hears_two_equal_answers() {
    let (far, _server) = home();
    let back = Back::new(&far);
    let near = &back.near;
    let pane = back.near_pane();
    let worker = tab(&far, DOES);
    let _takes = near_next(near, pane);
    let (_, task, errors) = near_asks(near, pane, "new", "task create Prices --on pc");
    let id = &task["task"];
    let claim = format!("\"$KEA_BIN\" task claim {id}");
    in_far_pane(&far, worker, "claims", &claim);
    for (n, asks) in ["Net?", "Per line?"].iter().enumerate() {
        let ask = format!("task ask {id} '{asks}' --on pc");
        let (code, asked, _) = near_asks(near, pane, &format!("asks{n}"), &ask);
        assert_eq!(code, 0, "{errors}");
        let question = &asked["entry"];
        let answer = format!("\"$KEA_BIN\" task reply {question} Yes");
        in_far_pane(&far, worker, &format!("yes{n}"), &answer);
        let names = format!(" to question {question} in the thread of task {id} ");
        eventually("the giver hears it", || {
            let all = near.kea(&["messages", "--json"]);
            String::from_utf8(all.stdout).unwrap().contains(&names)
        });
    }
}

#[test]
fn a_pane_of_another_machine_that_has_no_part_in_a_task_does_not_unblock_it() {
    let (far, _server) = home();
    let back = Back::new(&far);
    let near = &back.near;
    let pane = back.near_pane();
    let (lead, worker) = (tab(&far, DOES), tab(&far, DOES));
    in_far_pane(&far, lead, "new", "\"$KEA_BIN\" task create Prices");
    let id = far.run(&["task", "list"])["tasks"][0]["id"].clone();
    let blocks = format!("\"$KEA_BIN\" task claim {id}; \"$KEA_BIN\" task block {id} 'May I?'");
    in_far_pane(&far, worker, "blocks", &blocks);
    let unblock = format!("task unblock {id} --on pc");
    let (code, _, errors) = near_asks(near, pane, "unblock", &unblock);
    assert_eq!((code, &*error(&errors).0), (1, "not_your_task"), "{errors}");
    let shown = far.run(&["task", "read", &id.to_string()]);
    assert_eq!(shown["task"]["state"], "waits");
    assert_eq!(shown["thread"].as_array().unwrap().len(), 1, "{shown}");
}

/// The place for guests goes with its last pane, before the server saves what was said there. When it comes back, with
/// another number, it has that too.
#[test]
fn what_a_guest_said_just_before_it_ended_belongs_to_its_project() {
    let far = Home::new();
    let _far_server = far.serve();
    let back = Back::new(&far);
    let shell = back.near.kea(&["--json", "tab", "new", "here", "--", "sh"]);
    let shell: Value = serde_json::from_slice(&shell.stdout).unwrap();
    let shell = shell["pane"].as_u64().unwrap();

    let (bin, talks) = (far.path.join("bin"), far.path.join(".claude/projects/-usr"));
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&talks).unwrap();
    let line =
        json!({ "type": "user", "uuid": "p1", "cwd": "/usr", "message": { "content": "One" } });
    fs::write(talks.join("own.jsonl"), format!("{line}\n")).unwrap();
    let script = "#!/bin/bash\n[ \"$0\" = claude ] || exec -a claude /bin/bash -c \"$(tail -n +3 \"$0\")\" claude \"$@\"\n\
                  \"$KEA_BIN\" agent turn done own \"$HOME/.claude/projects/-usr/own.jsonl\"\n\
                  exec \"$KEA_BIN\" pane end \"$KEA_PANE\"\n";
    let claude = bin.join("claude");
    fs::write(&claude, script).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&claude, mode).unwrap();

    let guests = || {
        let all = far.run(&["project", "list"])["projects"].take();
        let all = all.as_array().unwrap().clone().into_iter();
        let guests = all.filter(|project| !project["guest_of"].is_null());
        guests.map(|project| project["id"].to_string()).next()
    };
    let starts = |name: &str, command: &str| {
        let command = format!("tab new --on pc -- {command}");
        let (code, _, errors) = near_asks(&back.near, shell, name, &command);
        assert_eq!(code, 0, "{errors}");
    };
    starts("first", &claude.display().to_string());
    eventually("its place is gone", || guests().is_none());
    let saved = || {
        let all = fs::read_dir(far.folder().join("conversations"));
        let mut all = all.into_iter().flatten().flatten();
        all.any(|one| one.path().join("claude-own/conversation.json").exists())
    };
    eventually("it is saved", saved);
    starts("second", "sleep 100");
    let list = far.run(&["conversation", "list", &guests().unwrap()]);
    assert_eq!(list["conversations"].as_array().unwrap().len(), 1, "{list}");
}
