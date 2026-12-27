//! Agents on two machines. Both are on this one, as in `remote.rs`: a shell in a pane of the near server plays the
//! agent that calls, and its `ssh` leads to the far server.

use std::fs;
use std::io::Write;
use std::os::unix::net::UnixListener;
use std::process::{Output, Stdio};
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

/// The ID of the Kea of the near machine, after its server began.
fn id_of(near: &Near) -> String {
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
    let send = format!("send --on pc {agent} 'which port?'");
    let (code, sent, errors) = near_asks(&near, pane, "sent", &send);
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

    allow(&far, &id, "read");
    let (code, _, errors) = near_asks(&near, pane, "two", &capture);
    assert_eq!(code, 0, "{errors}");
    let (_, _, errors) = near_asks(&near, pane, "three", &types);
    let (reason, why) = error(&errors);
    assert!(
        reason == "not_allowed" && why.contains("'control'"),
        "{why}"
    );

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
    allow(&far, &id_of(&near), "message");
    let folder = near.path.display();
    // The task is of this machine.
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
    let id = "0123456789abcdef0123456789abcdef";
    allow(&far, id, "message");
    let server = far.serve();
    let (mut client, _) = far_client(&server);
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
    allow(&far, id, "control");
    let shown = json!(client.call("project.list", json!({})).unwrap().result).to_string();
    assert!(shown.contains("secret"), "{shown}");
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
struct Back<'a> {
    far: &'a Home,
    near: Near<'a>,
    _server: Server,
    /// What `--on` takes there for the near machine.
    host: String,
}

impl<'a> Back<'a> {
    fn new(far: &'a Home) -> Back<'a> {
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
        let _server = near.serve();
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
            _server,
            host,
        };
        let list = back.near.kea(&["machine", "list"]);
        let list = String::from_utf8(list.stdout).unwrap();
        assert!(list.contains("connected from here"), "{list}");
        back
    }

    /// A command there, of a person in a usual terminal: no pane says anything.
    fn there(&self, args: &[&str]) -> Output {
        let mut kea = self.far.command(env!("CARGO_BIN_EXE_kea"));
        kea.env("PATH", self.far.path.join("no-ssh"));
        kea.args(["--on", &self.host]).args(args).output().unwrap()
    }

    fn near_pane(&self) -> u64 {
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

/// The whole way of an orchestrator here with a worker there, with no line in any settings.
#[test]
fn an_agent_starts_a_worker_on_another_machine_and_hears_of_it() {
    let (far, _server) = home();
    let back = Back::new(&far);
    let near = &back.near;
    let pane = back.near_pane();
    let first = tab(&far, DOES);
    let (code, list, errors) = near_asks(near, pane, "projects", "project list --on pc");
    assert_eq!(code, 0, "{errors}");
    let project = list["projects"][0]["id"].clone();
    let new = format!("task new Prices --project {project} --on pc");
    let (code, task, errors) = near_asks(near, pane, "new", &new);
    assert_eq!(code, 0, "{errors}");
    let task = task["task"].clone();
    let mark = far.mark();
    let split = format!("split {first} --task {task} --on pc --json -- sh -c '{DOES}' {mark}");
    let (code, split, errors) = near_asks(near, pane, "split", &split);
    assert_eq!(code, 0, "{errors}");
    let worker = split["pane"]
        .as_u64()
        .unwrap_or_else(|| panic!("{split} {errors}"));
    assert_ne!(worker, first, "{split}");

    let takes = asks(&far, worker, "takes", "message next");
    is_linked(&far, worker);
    let send = format!("send --on pc {worker} 'Do it, and tell me'");
    let (code, _, errors) = near_asks(near, pane, "work", &send);
    assert_eq!(code, 0, "{errors}");
    let text = takes()["text"].as_str().unwrap().to_owned();
    assert!(text.ends_with("\n> Do it, and tell me"), "{text}");

    // As the orchestrator writes it into what it asks for: its own `$KEA_PANE`.
    let file = near.path.join("own");
    let echo = format!("echo \"$KEA_PANE\" >'{}'", file.display());
    near.kea(&["pane", "send", &pane.to_string(), &echo, "--enter"]);
    let mut own = String::new();
    eventually("the near pane says which it is", || {
        own = fs::read_to_string(&file).unwrap_or_default();
        own.ends_with('\n')
    });
    let own = own.trim_end();
    let near_takes = near_next(near, pane);
    let no_ssh = far.path.join("no-ssh");
    let done = format!(
        "export PATH=\"{}:$PATH\"; \"$KEA_BIN\" task done {task} && \"$KEA_BIN\" send --on {} {own} 'task {task} is done' --json",
        no_ssh.display(),
        back.host
    );
    let done = in_far_pane(&far, worker, "done", &done);
    assert!(done.contains("\"message\":"), "{done}");
    let text = near_takes();
    assert!(text.contains("is done"), "{text}");
    let show = format!("task show {task} --on pc");
    let (code, shown, errors) = near_asks(near, pane, "show", &show);
    assert_eq!(
        (code, &shown["task"]["state"]),
        (0, &json!("done")),
        "{shown} {errors}"
    );
    let capture = format!("capture {worker} --on pc");
    let (code, _, errors) = near_asks(near, pane, "screen", &capture);
    assert_eq!(code, 0, "{errors}");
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
        back.near.signal_ssh("-KILL");
        list().contains("away")
    });
    let out = back.there(&["send", "1", "hello"]);
    let why = said_by(&out);
    assert!(
        why.contains("a connection from there to here: none")
            && why.contains("cannot reach")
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
