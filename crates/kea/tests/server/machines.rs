//! Agents on two machines. Both are on this one, as in `remote.rs`: a shell in a pane of the near server plays the
//! agent that calls, and its `ssh` leads to the far server.

use std::fs;
use std::io::Write;
use std::os::unix::net::UnixListener;
use std::process::Stdio;
use std::time::Duration;

use kea_protocol::client::{Ask, FromClient};
use kea_protocol::frame;
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::state::There;
use serde_json::{Value, json};

use crate::client::{Client, Home, Server, eventually};
use crate::messages::{DOES, asks, is_linked};
use crate::remote::Near;
use crate::screens::home;
use crate::workers::tab;

/// What a command of the near `kea` says in a near pane: its exit code, its result, and its errors.
fn near_asks(near: &Near, pane: u64, name: &str, command: &str) -> (i32, Value, String) {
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
    let takes = asks(&far, agent, "takes", "message next");
    is_linked(&far, agent);
    let send = format!("send --on pc {agent} 'which port?'");
    let (code, sent, errors) = near_asks(&near, pane, "sent", &send);
    assert_eq!((code, &sent["message"]), (0, &json!(1)), "{errors}");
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
    let settings = format!("[machines.\"{host}\"]\naddresses = [\"back\"]\nprofile = \"near\"\n");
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
    let (code, again, errors) = near_asks(&near, pane, "again", &send);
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
fn a_pane_of_another_machine_does_only_what_its_level_allows() {
    let (far, _server) = home();
    let (near, _near_server, pane, agent) = two_machines(&far);
    let capture = format!("capture --on pc {agent}");
    let types = format!("pane send --on pc {agent} true");
    // Also without `KEA_PANE`, as all of these: the server here finds the pane by the process.
    let (code, _, errors) = near_asks(&near, pane, "one", &capture);
    let (reason, why) = error(&errors);
    assert_eq!((code, &*reason), (1, "not_allowed"), "{why}");
    let line = why.split("under [allow]: ").nth(1).unwrap();
    let id = line.split('"').nth(1).unwrap();
    assert_eq!(line, format!("\"{id}\" = \"read\""));

    allow(&far, id, "read");
    let (code, _, errors) = near_asks(&near, pane, "two", &capture);
    assert_eq!(code, 0, "{errors}");
    let (_, _, errors) = near_asks(&near, pane, "three", &types);
    let (reason, why) = error(&errors);
    assert!(
        reason == "not_allowed" && why.contains("'control'"),
        "{why}"
    );

    allow(&far, id, "control");
    let (code, _, errors) = near_asks(&near, pane, "four", &types);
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
fn in_far_pane(far: &Home, pane: u64, name: &str, line: &str) -> String {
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
    let folder = near.path.display();
    let (code, task, errors) = near_asks(&near, pane, "new", "task new Prices");
    assert_eq!(code, 0, "{errors}");
    let task = task["task"].to_string();
    let (code, _, errors) = near_asks(&near, pane, "take", &format!("task take {task}"));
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

/// A client as a pane of another machine is one, at the level `message`.
pub fn far_client(server: &Server) -> (Client, &'static str) {
    let id = "0123456789abcdef0123456789abcdef";
    let mut client = server.client();
    let there = There {
        machine: id.to_owned().try_into().unwrap(),
        host: "mac".to_owned(),
        pane: None,
        name: None,
    };
    client.ask(&Ask::Caller(there)).unwrap();
    (client, id)
}

#[test]
fn a_far_caller_gets_no_paths_and_no_comments() {
    let (far, server) = home();
    far.call(&["project", "new", "api", "--folder", &far.mark()]);
    far.call(&["tab", "new", "api"]);
    server.kill();
    far.change_state(|state| {
        state["projects"][1]["comments"] = json!([{
            "id": 1, "file": "/secret.rs", "first": 1, "last": 1,
            "quote": "let secret = 1;", "text": "why?", "state": "open"
        }]);
    });
    let server = far.serve();
    let (mut client, id) = far_client(&server);
    let shown = client.call("project.list", json!({})).unwrap().result;
    let shown = json!(shown).to_string();
    let folder = far.path.to_str().unwrap();
    assert!(shown.contains("api") && !shown.contains(folder), "{shown}");
    allow(&far, id, "read");
    let shown = json!(client.call("project.list", json!({})).unwrap().result).to_string();
    assert!(
        shown.contains(folder) && !shown.contains("secret"),
        "{shown}"
    );
    assert_eq!(client.state().projects[1].comments, []);
    assert_eq!(client.subscribe(None).changed[1].comments, []);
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
