//! `kea events`, and the end of `kea-client` that it uses.

use std::collections::BTreeSet;
use std::fs::File;
use std::future::poll_fn;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::pin::pin;
use std::process::{Child, ChildStdout, ExitStatus, Stdio};
use std::sync::mpsc;
use std::task::Poll;

use kea_client::{Connection, Error, Role, StateCopy};
use kea_protocol::client::{Ask, Changed, Event, FromClient, RequestId, encode_answer};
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
    home.call(&["project", "new", "--local", "old"]);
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
            json!({"local": true, "name": "site"}),
            "site: new project 2",
        ),
        (
            "folder.add",
            json!({"project": 2, "folder": "/a\u{1b}b"}),
            "site: folder /a\\u{1b}b added",
        ),
        (
            "project.rename",
            json!({"project": 2, "name": "shop"}),
            "shop: renamed from site",
        ),
        (
            "tab.new",
            json!({"project": 2, "name": "wo\u{202e}rk"}),
            "shop: tab 3 opened as wo\\u{202e}rk, pane 4 opened in tab 3",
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
        (
            "pane.rename",
            json!({"pane": 5, "name": "logs"}),
            "shop: pane 5 named logs",
        ),
        (
            "pane.rename",
            json!({"pane": 5, "name": ""}),
            "shop: pane 5 has no name now",
        ),
        ("pane.hide", json!({"pane": 5}), "shop: pane 5 hidden"),
        (
            "pane.show",
            json!({"pane": 5}),
            "shop: pane 5 shown in tab 3",
        ),
        (
            "tab.close",
            json!({"tab": 3}),
            "shop: pane 4 ended, pane 5 ended, tab 3 closed",
        ),
        (
            "folder.remove",
            json!({"project": 2, "folder": "/a\u{1b}b"}),
            "shop: folder /a\\u{1b}b removed",
        ),
        (
            "project.remove",
            json!({"delete_all_data": true, "project": "old"}),
            "old: removed",
        ),
        (
            "project.new",
            json!({"local": true, "name": "bare"}),
            "bare: new project 6",
        ),
    ];
    for (command, args, what) in steps {
        let revision = agent.call(command, args).unwrap().revision;
        let mut said = line(&mut lines);
        // Its parts go one by one.
        while said.ends_with("old: is being removed\n") {
            said = line(&mut lines);
        }
        assert_eq!(said, format!("{revision}  {what}\n"));
        let state = agent.state();
        // Each listener can get several changes as one, and not the same ones.
        while copy.position() != Some(&state.position) {
            follow(&mut copy);
        }
        assert_eq!(copy.projects(), state.projects);
    }
    // A task is saved in a file of its own, so its answer does not say the revision.
    let args = json!({"project": "shop", "title": "Write it"});
    agent.call("task.new", args).unwrap();
    let said = line(&mut lines);
    assert!(said.ends_with("  task 1: ready, Write it\n"), "{said}");
    agent.call("task.cancel", json!({"task": 1})).unwrap();
    let said = line(&mut lines);
    assert!(said.ends_with("  task 1 is gone\n"), "{said}");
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
    let server = home.serve();
    let mut agent = server.client();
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
    // This reader says only that it will not write, and still reads.
    let (ours, theirs) = UnixStream::pair().unwrap();
    ours.set_read_timeout(Some(LIMIT)).unwrap();
    ours.shutdown(Shutdown::Write).unwrap();
    let half = Follower::start(&home, &[], OwnedFd::from(theirs));
    let mut ours = BufReader::new(ours);
    assert_eq!(line(&mut ours), "0  projects now: 0\n");
    for name in ["shop", "site"] {
        let args = json!({"local": true, "name": name});
        agent.call("project.new", args).unwrap();
        assert!(line(&mut ours).contains(name), "it goes on");
    }
    drop(ours);
    for follower in [piped, socket, half] {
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
    agent
        .call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
    let args = json!({"project": "shop", "folder": folder});
    agent.call("folder.add", args).unwrap();
    let mut slow = Follower::start(&home, &["--json"], Stdio::piped());
    let (never, theirs) = UnixStream::pair().unwrap();
    let full = Follower::start(&home, &["--json"], OwnedFd::from(theirs));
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
    // And one that never read, while a line waits that has no room at all. Linux has an error of
    // its own for that.
    drop(never);
    for follower in [slow, full] {
        let (status, error) = follower.end();
        assert!(status.success() && error.is_empty(), "{status}: {error}");
    }
}

/// The flag that says so belongs to the pipe, and another program that has it can set it.
#[test]
fn events_come_whole_to_an_output_that_does_not_block() {
    let home = Home::new();
    let server = home.serve();
    let mut agent = server.client();
    agent
        .call("project.new", json!({"local": true, "name": "shop"}))
        .unwrap();
    // One line is then far more than a pipe or a socket holds.
    for n in 0..200 {
        let folder = format!("/{n}{}", "x".repeat(4000));
        let args = json!({"project": 1, "folder": folder});
        agent.call("folder.add", args).unwrap();
    }
    let (ours, theirs) = UnixStream::pair().unwrap();
    theirs.set_nonblocking(true).unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    #[expect(unsafe_code, reason = "the standard library cannot set this")]
    // SAFETY: the descriptor is open, and this only sets a flag of it.
    let set = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
    assert_eq!(set, 0);
    let outputs: [(OwnedFd, OwnedFd); 2] =
        [(ours.into(), theirs.into()), (reader.into(), writer.into())];
    for (ours, theirs) in outputs {
        let follower = Follower::start(&home, &["--json"], theirs);
        let mut ours = BufReader::new(File::from(ours));
        let mut copy = StateCopy::default();
        let mut follow = |copy: &mut StateCopy| {
            let changed: Changed = serde_json::from_str(&line(&mut ours)).unwrap();
            copy.apply(changed).unwrap();
        };
        follow(&mut copy);
        // Now each one waits for this reader.
        for n in 0..20 {
            let args = json!({"project": 1, "name": format!("shop {n}")});
            agent.call("project.rename", args).unwrap();
        }
        let end = agent.state();
        while copy.position() != Some(&end.position) {
            follow(&mut copy);
        }
        assert_eq!(copy.projects(), end.projects);
        // A reader that goes while a line waits for it.
        agent
            .call("project.rename", json!({"project": 1, "name": "shop"}))
            .unwrap();
        ours.fill_buf().unwrap();
        drop(ours);
        let (status, error) = follower.end();
        assert!(status.success() && error.is_empty(), "{status}: {error}");
    }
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
        order: Vec::new(),
        top: Vec::new(),
        bottom: Vec::new(),
        folded: Vec::new(),
        changed: Vec::new(),
        workers: Vec::new(),
        statuses: Vec::new(),
        seen: None,
        questions: Vec::new(),
        notifications: None,
        tasks: None,
        footer: Vec::new(),
        views: Vec::new(),
        computers: Vec::new(),
    }
}

/// A frame with the hello of a server.
pub fn hello() -> Vec<u8> {
    let hello = br#"{"versions":{"version":1,"oldest":1},"role":"server","machine":"0123456789abcdef0123456789abcdef","build":"1"}"#;
    let len = u32::try_from(hello.len() + 1).unwrap().to_be_bytes();
    [&len[..], &[1], hello].concat()
}

pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    runtime.enable_all().build().unwrap().block_on(future)
}

/// What a future gives without waiting. Then it is dropped.
async fn at_once<T>(future: impl Future<Output = T>) -> Option<T> {
    let mut future = pin!(future);
    poll_fn(|cx| match future.as_mut().poll(cx) {
        Poll::Ready(done) => Poll::Ready(Some(done)),
        Poll::Pending => Poll::Ready(None),
    })
    .await
}

/// Else the server would take what comes next for the rest of it.
#[test]
fn a_request_that_nobody_waits_for_is_still_written_whole() {
    let home = Home::new();
    let socket = home.path.join("socket");
    let listener = UnixListener::bind(&socket).unwrap();
    let (go, wait) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(&hello()).unwrap();
        // Far more than the socket holds comes until then.
        wait.recv().unwrap();
        let mut next = || {
            let mut buffer = Vec::new();
            let frame = frame::read(&mut stream, &mut buffer).unwrap().unwrap();
            FromClient::decode(frame).unwrap()
        };
        assert!(matches!(next(), FromClient::Hello(_)));
        let FromClient::Request { ask, .. } = next() else {
            panic!("no request")
        };
        assert!(
            matches!(ask, Ask::CallCommand { args, .. } if args["name"].as_str().unwrap().len() == 3 << 20)
        );
        let FromClient::Request { id, .. } = next() else {
            panic!("no second request")
        };
        let answer = encode_answer(&id, &json!({"commands": []})).unwrap();
        stream.write_all(&answer).unwrap();
    });
    block_on(async {
        let client = Connection::open(&socket, Role::App).await.unwrap();
        let mut args = serde_json::Map::new();
        args.insert("name".to_owned(), "x".repeat(3 << 20).into());
        let call = client.call("project.new".to_owned(), args);
        assert!(at_once(call).await.is_none());
        go.send(()).unwrap();
        assert!(client.commands().await.unwrap().is_empty());
    });
    server.join().unwrap();
}

/// Nothing may pile up for a client that never asks for the changes.
#[test]
fn changes_during_calls_wait_as_one() {
    let home = Home::new();
    let server = home.serve();
    let socket = server.socket.clone();
    block_on(async {
        let client = Connection::open(&socket, Role::App).await.unwrap();
        let mut changes = client.subscribe(None).await.unwrap();
        let mut copy = StateCopy::default();
        let calls = [
            ("project.new", json!({"local": true, "name": "old"})),
            ("project.new", json!({"local": true, "name": "shop"})),
            ("tab.new", json!({"project": "shop"})),
            ("project.new", json!({"local": true, "name": "site"})),
            ("task.new", json!({"title": "Prices", "project": "shop"})),
            ("project.rename", json!({"project": "shop", "name": "web"})),
            (
                "project.remove",
                json!({"delete_all_data": true, "project": "old"}),
            ),
        ];
        for (command, args) in calls {
            let Value::Object(args) = args else {
                unreachable!()
            };
            client.call(command.to_owned(), args).await.unwrap();
        }
        let state = server.client().state();
        let mut events = 0;
        while copy.position() != Some(&state.position) {
            let changed = changes.next().await.unwrap();
            let ids: BTreeSet<_> = changed.changed.iter().map(|project| project.id).collect();
            assert_eq!(ids.len(), changed.changed.len(), "each project once");
            copy.apply(changed).unwrap();
            events += 1;
        }
        assert_eq!(copy.projects(), state.projects);
        assert_eq!(copy.tasks(), state.tasks);
        assert_eq!(state.tasks.len(), 1);
        // The one of the last call can come after its answer, and so alone.
        assert!(events <= 2, "{events} events waited");
    });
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
                    stream.write_all(&hello()).unwrap();
                    continue;
                }
                FromClient::Request { id, .. } => id,
                other => panic!("{other:?}"),
            };
            asked += 1;
            let refuse = |id| {
                let refused = Refused {
                    id,
                    reason: Reason::NoSuchPane,
                    cause: None,
                    why: "no".to_owned(),
                };
                refused.encode().unwrap()
            };
            let other = || RequestId::Number(99);
            let own = match asked {
                1 => encode_answer(&id, &json!({"commands": []})).unwrap(),
                2 => refuse(Some(id)),
                _ => refuse(None),
            };
            let frames = [
                Event::Changed(Box::new(changed(asked * 2)))
                    .encode()
                    .unwrap(),
                refuse(Some(other())),
                encode_answer(&other(), &Value::Null).unwrap(),
                Event::Changed(Box::new(changed(asked * 2 + 1)))
                    .encode()
                    .unwrap(),
                own,
            ];
            stream.write_all(&frames.concat()).unwrap();
        }
    });
    block_on(async {
        let client = Connection::open(&socket, Role::App).await.unwrap();
        let mut changes = client.subscribe(None).await.unwrap();
        match client.commands().await {
            Err(Error::Refused(refused)) => assert_eq!(refused.reason, Reason::NoSuchPane),
            other => panic!("{other:?}"),
        }
        // Four came, and they are one now.
        assert_eq!(changes.next().await.unwrap(), changed(5));
        assert!(at_once(changes.next()).await.is_none());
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
