//! Workers that make no sense. A real one is never so, but a broken one must not break the server.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use kea_protocol::hello::{Hello, MachineId, Role};
use kea_protocol::state::WorkerId;
use kea_protocol::text::Text;
use kea_protocol::worker::{Kind, Listed, Place, Program, ProgramId, ProgramState, Tell, VERSIONS};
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
    /// A worker lives as long as its folder is locked.
    _lock: File,
}

impl Strange {
    /// The home had a server before, and has none now.
    fn start(home: &Home, id: &str, programs: Vec<Listed>, then: Then) -> Strange {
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
        let says = [hello.encode().unwrap(), list.encode().unwrap()].concat();
        let listener = UnixListener::bind(folder.join("socket")).unwrap();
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
    home.run(&["project", "new", "shop"]);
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
        let (_, reason, why) = home.fails(&["project", "remove", "shop"]);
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
