//! `kea events`, and the end of `kea-client` that it uses.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Child, ChildStdout, ExitStatus, Stdio};

use kea_client::{Connection, Error, Role, StateCopy};
use kea_protocol::client::{Changed, Event, FromClient, RequestId, encode_answer};
use kea_protocol::frame;
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::state::{Position, ProjectId};
use serde_json::{Value, json};

use crate::client::{Home, LIMIT, eventually};

/// A `kea events` that is killed when this is dropped.
struct Follower(Child);

impl Follower {
    fn start(home: &Home, args: &[&str], output: impl Into<Stdio>) -> Follower {
        let mut kea = home.command(env!("CARGO_BIN_EXE_kea"));
        kea.arg("events").args(args).stdout(output);
        Follower(kea.stderr(Stdio::piped()).spawn().unwrap())
    }

    fn output(&mut self) -> BufReader<ChildStdout> {
        BufReader::new(self.0.stdout.take().unwrap())
    }

    /// Waits until it ends by itself, and gives what it complained about.
    fn end(mut self) -> (ExitStatus, String) {
        let mut status = None;
        eventually("kea events ends", || {
            status = self.0.try_wait().unwrap();
            status.is_some()
        });
        let mut error = String::new();
        let mut from = self.0.stderr.take().unwrap();
        from.read_to_string(&mut error).unwrap();
        (status.unwrap(), error)
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn line(from: &mut impl BufRead) -> String {
    let mut line = String::new();
    from.read_line(&mut line).unwrap();
    line
}

#[test]
fn events_say_what_another_client_changes() {
    let home = Home::new();
    let server = home.serve();
    home.call(&["project", "new", "old"]);
    let mut person = Follower::start(&home, &[], Stdio::piped());
    let mut program = Follower::start(&home, &["--json"], Stdio::piped());
    let (mut lines, mut objects) = (person.output(), program.output());
    let mut copy = StateCopy::default();
    assert_eq!(line(&mut lines), "1  projects now: 1\n");
    let mut follow = |copy: &mut StateCopy| {
        let changed: Changed = serde_json::from_str(&line(&mut objects)).unwrap();
        copy.apply(changed).unwrap();
    };
    follow(&mut copy);

    let mut agent = server.client();
    let steps = [
        (
            "project.new",
            json!({"name": "site", "folder": "/a\u{1b}b"}),
            "site: new project 2, folder /a\\u{1b}b added",
        ),
        (
            "project.rename",
            json!({"project": 2, "name": "shop"}),
            "shop: renamed from site",
        ),
        (
            "tab.new",
            json!({"project": 2}),
            "shop: tab 3 opened, pane 4 opened in tab 3",
        ),
        (
            "tab.rename",
            json!({"tab": 3, "name": "work"}),
            "shop: tab 3 renamed to work",
        ),
        (
            "pane.split",
            json!({"pane": 4, "direction": "up"}),
            "shop: pane 5 opened in tab 3",
        ),
        (
            "pane.resize",
            json!({"pane": 4, "direction": "up", "by": 5}),
            "shop: layout changed",
        ),
        ("pane.hide", json!({"pane": 5}), "shop: pane 5 hidden"),
        (
            "pane.show",
            json!({"pane": 5}),
            "shop: tab 6 opened, pane 5 shown in tab 6",
        ),
        (
            "tab.close",
            json!({"tab": 3}),
            "shop: pane 4 ended, tab 3 closed",
        ),
        (
            "folder.remove",
            json!({"project": 2, "folder": "/a\u{1b}b"}),
            "shop: folder /a\\u{1b}b removed",
        ),
        ("project.remove", json!({"project": "old"}), "old: removed"),
    ];
    for (command, args, what) in steps {
        let revision = agent.call(command, args).unwrap().revision;
        assert_eq!(line(&mut lines), format!("{revision}  {what}\n"));
        follow(&mut copy);
        let state = agent.state();
        assert_eq!(copy.position(), Some(&state.position));
        assert_eq!(copy.projects(), state.projects);
    }
    // When the server goes, so do they, and say so.
    server.kill();
    for follower in [person, program] {
        let (status, error) = follower.end();
        assert_eq!(status.code(), Some(1));
        assert!(error.contains("lost the Kea server"), "{error}");
    }
}

/// As in `kea events | head -1`: no other change comes that it could fail to write.
#[test]
fn events_end_when_nobody_reads_them() {
    let home = Home::new();
    let _server = home.serve();
    let mut piped = Follower::start(&home, &[], Stdio::piped());
    let mut output = piped.output();
    assert_eq!(line(&mut output), "0  projects now: 0\n");
    drop(output);
    // Some programs give their children a socket.
    let (ours, theirs) = UnixStream::pair().unwrap();
    let socket = Follower::start(&home, &["--json"], OwnedFd::from(theirs));
    let mut ours = BufReader::new(ours);
    assert!(line(&mut ours).starts_with('{'));
    drop(ours);
    for follower in [piped, socket] {
        let (status, error) = follower.end();
        assert!(status.success() && error.is_empty(), "{status}: {error}");
    }
}

#[test]
fn events_for_a_slow_reader_come_together_and_stop_nobody() {
    let home = Home::new();
    let server = home.serve();
    let mut agent = server.client();
    let folder = format!("/{}", "x".repeat(4000));
    let args = json!({"name": "shop", "folder": folder});
    agent.call("project.new", args).unwrap();
    let mut slow = Follower::start(&home, &["--json"], Stdio::piped());
    let mut output = slow.output();
    let mut copy = StateCopy::default();
    let mut follow = |copy: &mut StateCopy| {
        let changed: Changed = serde_json::from_str(&line(&mut output)).unwrap();
        copy.apply(changed).unwrap();
    };
    follow(&mut copy);
    // Far more than the pipe and the socket hold.
    const CHANGES: usize = 1000;
    for n in 0..CHANGES {
        let args = json!({"project": 1, "name": format!("shop {n}")});
        agent.call("project.rename", args).unwrap();
    }
    let end = agent.state();
    let mut events = 0;
    while copy.position() != Some(&end.position) {
        follow(&mut copy);
        events += 1;
    }
    assert_eq!(copy.projects(), end.projects);
    assert!(events < CHANGES, "several changes come as one");

    // A reader that goes in the middle of a line that it has no room for.
    for n in 0..100 {
        let args = json!({"project": 1, "name": format!("site {n}")});
        agent.call("project.rename", args).unwrap();
    }
    drop(output);
    let (status, error) = slow.end();
    assert!(status.success() && error.is_empty(), "{status}: {error}");
}

#[test]
fn events_have_a_help_and_need_a_server() {
    let home = Home::new();
    let help = String::from_utf8(home.kea(&["events", "--help"]).stdout).unwrap();
    assert!(help.contains("Usage: kea events"), "{help}");
    assert_eq!(home.fails(&["events"]).0, 3);
    assert_eq!(home.kea(&["events", "shop"]).status.code(), Some(2));
}

fn changed(revision: u64) -> Changed {
    let run = "r".to_owned();
    Changed {
        position: Position { run, revision },
        projects: Vec::new(),
        changed: Vec::new(),
    }
}

/// The document lets a server send all of this between a request and its answer.
#[test]
fn a_client_finds_its_answer_by_the_id_and_keeps_the_events() {
    let home = Home::new();
    let socket = home.path.join("socket");
    let listener = UnixListener::bind(&socket).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // Then it closes, so a client that waits for what it lost fails.
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        let mut asked = 0;
        while let Ok(Some(frame)) = frame::read(&mut stream, &mut Vec::new()) {
            let id = match FromClient::decode(frame).unwrap() {
                FromClient::Hello(_) => {
                    let hello = br#"{"versions":{"version":1,"oldest":1},"role":"server","machine":"0123456789abcdef0123456789abcdef","build":"1"}"#;
                    let len = u32::try_from(hello.len() + 1).unwrap().to_be_bytes();
                    stream.write_all(&[&len[..], &[1], hello].concat()).unwrap();
                    continue;
                }
                FromClient::Request { id, .. } => id,
                other => panic!("{other:?}"),
            };
            asked += 1;
            let refuse = |id| {
                let (reason, why) = (Reason::NoSuchPane, "no".to_owned());
                Refused { id, reason, why }.encode().unwrap()
            };
            let other = || RequestId::Number(99);
            let own = match asked {
                1 => encode_answer(&id, &json!({"commands": []})).unwrap(),
                2 => refuse(Some(id)),
                _ => refuse(None),
            };
            let frames = [
                Event::Changed(changed(asked * 2)).encode().unwrap(),
                refuse(Some(other())),
                encode_answer(&other(), &Value::Null).unwrap(),
                Event::Changed(changed(asked * 2 + 1)).encode().unwrap(),
                own,
            ];
            stream.write_all(&frames.concat()).unwrap();
        }
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut client = Connection::open(&socket, Role::App).await.unwrap();
        assert!(client.commands().await.unwrap().is_empty());
        match client.commands().await {
            Err(Error::Refused(refused)) => assert_eq!(refused.reason, Reason::NoSuchPane),
            other => panic!("{other:?}"),
        }
        for revision in 2..=5 {
            assert_eq!(client.changed().await.unwrap(), changed(revision));
        }
        // It may be about this request, whose answer then never comes.
        assert!(matches!(client.commands().await, Err(Error::Lost(_))));
    });
    server.join().unwrap();
}

#[test]
fn a_copy_refuses_a_change_that_leaves_a_hole() {
    let mut copy = StateCopy::default();
    copy.apply(changed(1)).unwrap();
    let mut hole = changed(2);
    hole.projects.push(ProjectId(4));
    assert!(copy.apply(hole).is_err());
    assert_eq!(copy.position().map(|p| p.revision), Some(1));
}
