//! Workers that make no sense. A real one is never so, but a broken one must not break the server.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use kea_protocol::frame;
use kea_protocol::hello::{Hello, MachineId, Role};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::state::WorkerId;
use kea_protocol::text::Text;
use kea_protocol::worker::{
    Answer, Ask, Done, FromServer, Kind, Listed, Output, Place, Program, ProgramId, ProgramState,
    Size, Tell, Time, VERSIONS,
};
use serde_json::json;

use crate::client::{Home, Way, eventually};

#[derive(Clone, Copy, PartialEq)]
enum Then {
    Stay,
    Close,
}

/// Says hello and gives its list, to each server that connects.
struct Strange {
    connections: Arc<AtomicUsize>,
    _lock: File,
}

/// Where a worker lives, and what it says first.
struct Ready {
    listener: UnixListener,
    says: Vec<u8>,
    /// A worker lives as long as its folder is locked.
    lock: File,
}

/// The home had a server before, and has none now.
fn ready(home: &Home, id: &str, programs: Vec<Listed>) -> Ready {
    let folder = home.folder().join("w").join(id);
    fs::create_dir_all(&folder).unwrap();
    let lock = File::open(&folder).unwrap();
    lock.lock().unwrap();
    let machine = fs::read_to_string(home.folder().join("machine")).unwrap();
    let hello = Hello {
        versions: VERSIONS,
        role: Role::Worker { pid: 1 },
        machine: MachineId::try_from(machine.trim().to_owned()).unwrap(),
        build: "strange".to_owned(),
    };
    let project = "1".to_owned();
    let list = Tell::Programs { project, programs };
    Ready {
        listener: UnixListener::bind(folder.join("socket")).unwrap(),
        says: [hello.encode().unwrap(), list.encode().unwrap()].concat(),
        lock,
    }
}

impl Strange {
    fn start(home: &Home, id: &str, programs: Vec<Listed>, then: Then) -> Strange {
        let Ready {
            listener,
            says,
            lock,
        } = ready(home, id, programs);
        let connections = Arc::new(AtomicUsize::new(0));
        let count = connections.clone();
        // It ends with the tests.
        thread::spawn(move || {
            let mut open = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                count.fetch_add(1, Ordering::Relaxed);
                // The server can be gone.
                let _ = stream.read(&mut [0; 1024]);
                let _ = stream.write_all(&says);
                if then == Then::Stay {
                    open.push(stream);
                }
            }
        });
        Strange {
            connections,
            _lock: lock,
        }
    }
}

fn program(id: u64, command: &str) -> Listed {
    Listed::Program(Program {
        program: ProgramId(id),
        pid: 1,
        command: Text::Utf8(command.to_owned()),
        folder: Text::Utf8("/".to_owned()),
        kind: Kind::Plain,
        state: ProgramState::Running,
        end: Place(0),
    })
}

fn home_with_a_project() -> Home {
    let home = Home::with_workers(Way::Session);
    let server = home.serve();
    home.run(&["project", "new", "--local", "shop"]);
    server.kill();
    home
}

#[test]
fn a_worker_cannot_use_up_the_ids() {
    let home = home_with_a_project();
    home.change_state(|state| state["projects"][0]["worker"] = json!("aaaaaaaa"));
    let ids = [u64::MAX, 1 << 53, (1 << 53) - 2, 40];
    let programs = ids.map(|id| program(id, "x")).to_vec();
    let _strange = Strange::start(&home, "aaaaaaaa", programs, Then::Stay);
    for _ in 0..2 {
        let server = home.serve();
        let mut client = server.client();
        eventually("the list", || client.state().workers[0].has_others());
        let mut others = vec![Listed::Unreadable { program: None }; 3];
        others.push(program(40, "x"));
        assert_eq!(client.state().workers[0].others, others);
        // Above the one that makes sense, and not above the others.
        let tab = client.get("tab.new", json!({"project": "shop"}), "tab");
        assert!((41..100).contains(&tab), "{tab}");
        // They have no terminal, so no pane can show them, and the project stays.
        client.call("tab.close", json!({"tab": tab})).unwrap();
        let (_, reason, why) = home.fails(&["project", "remove", "shop", "--delete-all-data"]);
        assert_eq!(reason, "not_empty");
        assert!(why.contains("kea worker list"), "{why}");
        server.kill();
    }
}

#[test]
fn long_lists_of_workers_still_fit_in_a_message() {
    let home = home_with_a_project();
    let long = "x".repeat(30_000);
    let ids = ["aaaaaaaa", "bbbbbbbb", "cccccccc", "dddddddd", "eeeeeeee"];
    let _strange = ids.map(|id| {
        let programs = (1..=110).map(|id| program(id, &long)).collect();
        Strange::start(&home, id, programs, Then::Stay)
    });
    let server = home.serve();
    let mut client = server.client();
    eventually("the lists", || {
        client.state().workers.iter().all(|w| w.has_others())
    });
    let workers = client.state().workers;
    assert_eq!(workers.len(), ids.len());
    for worker in &workers {
        assert_eq!(worker.others.len() + worker.left_out, 110);
    }
    assert!(workers.iter().any(|worker| !worker.others.is_empty()));
    assert_eq!(client.subscribe(None).workers, workers);
    let list = String::from_utf8(home.kea(&["worker", "list"]).stdout).unwrap();
    let all = list.lines().skip(1).filter(|line| line.ends_with(" 110"));
    assert_eq!(all.count(), ids.len(), "{list}");
}

/// It has one terminal, and knows neither the window of `watch` nor `taken`.
fn old_worker(home: &Home, output: Vec<u8>) -> mpsc::Receiver<String> {
    let mut terminal = program(5, "x");
    if let Listed::Program(program) = &mut terminal {
        let size = Size {
            cols: NonZeroU16::new(80).unwrap(),
            rows: NonZeroU16::new(24).unwrap(),
            cell_width: 0,
            cell_height: 0,
        };
        program.end = Place(output.len() as u64);
        program.kind = Kind::Terminal {
            size,
            answered: Place(0),
        };
    }
    let strange = ready(home, "aaaaaaaa", vec![terminal]);
    let (tell, asked) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = strange.listener.accept().unwrap();
        stream.write_all(&strange.says).unwrap();
        let mut said = Vec::new();
        let mut piece = [0; 4096];
        let watch = loop {
            let n = stream.read(&mut piece).unwrap();
            said.extend(&piece[..n]);
            let text = String::from_utf8_lossy(&said);
            if text.contains(r#""method":"watch""#) {
                break text.into_owned();
            }
        };
        // The first request of the server.
        stream
            .write_all(
                &Answer {
                    id: 1,
                    result: Done {},
                }
                .encode()
                .unwrap(),
            )
            .unwrap();
        // What the server says is read beside the writing, as a real worker does: a socket of macOS
        // holds 8 KiB, so two sides that only write would both wait. All is skipped until the server
        // is gone, but for one question, which is refused. The answers go out between the frames of
        // the output, and only this thread writes.
        let mut hears = stream.try_clone().unwrap();
        let (answer, answers) = mpsc::channel();
        let heard = thread::spawn(move || {
            let mut buffer = Vec::new();
            while let Ok(Some(frame)) = frame::read(&mut hears, &mut buffer) {
                if let Ok(FromServer::Request(request)) = FromServer::decode(frame)
                    && let Ask::Inspect { .. } = request.ask
                {
                    let refused = Refused {
                        id: Some(request.id),
                        reason: Reason::System,
                        cause: None,
                        why: "it cannot look".to_owned(),
                    };
                    if answer.send(refused.encode().unwrap()).is_err() {
                        return;
                    }
                }
            }
        });
        for (index, bytes) in output.chunks(64 << 10).enumerate() {
            let output = Output {
                program: ProgramId(5),
                at: Place((index * (64 << 10)) as u64),
                time: Time(0),
                bytes,
            };
            stream.write_all(&output.encode().unwrap()).unwrap();
            for refused in answers.try_iter() {
                stream.write_all(&refused).unwrap();
            }
        }
        tell.send(watch).unwrap();
        // Until the server is gone, which ends the thread that reads.
        for refused in answers {
            // The server can be gone before it has its answer.
            let _ = stream.write_all(&refused);
        }
        heard.join().unwrap();
        drop(strange);
    });
    asked
}

#[test]
fn a_worker_that_knows_no_window_still_gives_everything() {
    let home = home_with_a_project();
    home.change_state(|state| state["projects"][0]["worker"] = json!("aaaaaaaa"));
    let lines: String = (1..=600_000).map(|n| format!("{n}\r\n")).collect();
    let asked = old_worker(&home, lines.into_bytes());
    let server = home.serve();
    let watch = asked.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(watch.contains(r#""window":65536"#), "{watch}");
    // No pane had its program, so it is in a hidden one.
    let pane = server.client().state().projects[0].hidden[0].pane.id.0;
    let screen = home.run(&["pane", "capture", &pane.to_string()])["screen"].to_string();
    assert!(screen.contains("600000"), "{screen}");
}

/// The server asks something behind the input, to know when the worker has it. Whoever hears that it
/// failed would send the text twice.
#[test]
fn text_that_arrived_is_not_called_failed() {
    let home = home_with_a_project();
    home.change_state(|state| state["projects"][0]["worker"] = json!("aaaaaaaa"));
    let asked = old_worker(&home, b"ready".to_vec());
    let server = home.serve();
    asked.recv_timeout(Duration::from_secs(30)).unwrap();
    let pane = server.client().state().projects[0].hidden[0].pane.id.0;
    home.run(&["pane", "send", &pane.to_string(), "text", "--enter"]);
}

#[test]
fn a_worker_that_closes_again_and_again_gets_pauses() {
    let home = home_with_a_project();
    let programs = vec![program(5, "x")];
    let strange = Strange::start(&home, "aaaaaaaa", programs, Then::Close);
    let server = home.serve();
    let connections = || strange.connections.load(Ordering::Relaxed);
    eventually("it comes again", || connections() > 1);
    thread::sleep(Duration::from_secs(2));
    // Without a pause, there are thousands.
    assert!(connections() < 30, "{}", connections());
    let id = WorkerId::try_from("aaaaaaaa".to_owned()).unwrap();
    assert_eq!(server.client().state().workers[0].id, id);
}
