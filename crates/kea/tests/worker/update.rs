//! A worker that becomes another binary, and keeps its programs.
//!
//! `KEA_OLD_WORKER` is the path of an older `kea`: then each worker here starts as that one, and
//! becomes the one that was just built. Without it, both are the same.

use std::fs::{self, File};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use kea_protocol::frame;
use kea_protocol::handover::{self, Handed, Tie};
use kea_protocol::hello::{MachineId, Role, Versions};
use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use kea_protocol::worker::{
    self as wire, Ask, Exit, Place, ProgramId, ProgramState, Signal, Target, Time, VERSIONS,
};

use crate::client::{
    Got, MACHINE, Server, WINDOW, Worker, children, eventually, hello, kill, size,
};
use crate::guard;
use crate::room::Room;
use crate::{FILL, SHELL, answered, new_programs_get_no_file};

const NEW: &str = env!("CARGO_BIN_EXE_kea");

fn old() -> Worker {
    Worker::with(old_kea())
}

fn old_kea() -> Command {
    Command::new(std::env::var_os("KEA_OLD_WORKER").unwrap_or(NEW.into()))
}

fn become_(binary: &Path) -> Ask {
    let binary = Text::from(binary.as_os_str().to_owned());
    Ask::Become { binary }
}

/// An update that works: there is no answer, only the end of the connection.
pub fn good(mut server: Server) {
    server.request(become_(Path::new(NEW)));
    over(&mut server);
}

fn over(server: &mut Server) {
    loop {
        match server.next() {
            Got::Over => return,
            Got::Refused(refused) => panic!("{refused:?}"),
            _ => {}
        }
    }
}

/// A binary that is a script around the good one, and does something else first: in the rehearsal,
/// which is its first run, and in the take-over. In both, `$from` is the descriptor.
fn script(worker: &Worker, name: &str, rehearsal: &str, take_over: &str) -> std::path::PathBuf {
    let path = worker.folder.join(name);
    let text = format!(
        "#!/usr/bin/env bash
from=$3
if [ ! -e '{0}.ran' ]; then : > '{0}.ran'; {rehearsal}
else :; {take_over}
fi
exec '{NEW}' \"$@\"
",
        path.display()
    );
    program(&path, &text);
    path
}

/// Written by another process. If this one had it open, a program that another test starts at this
/// moment would have it open too, and the system runs no file that somebody writes.
fn program(path: &Path, text: &str) {
    let mut write = Command::new("sh");
    write.args(["-c", "printf %s \"$1\" >\"$0\" && chmod +x \"$0\""]);
    assert!(write.arg(path).arg(text).status().unwrap().success());
}

/// Types into a shell, and waits for what only the shell can make of it.
fn answers(server: &mut Server, shell: u64, from: u64) {
    server.watch(shell, from).unwrap();
    server.type_in(shell, "echo $((40+2))$kept\n");
    server.read_until(shell, "42yes");
}

/// A shell with a variable.
fn shell(server: &mut Server, id: u64) -> u32 {
    let pid = server.start(id, SHELL).unwrap();
    server.watch(id, 0).unwrap();
    server.read_until(id, "ready> ");
    server.type_in(id, "kept=yes\n");
    server.read_until(id, "ready> ");
    pid
}

// ---- A good update ----

#[test]
fn programs_go_on_through_an_update() {
    let worker = old();
    let (mut server, _) = worker.serve();
    let pid = shell(&mut server, 1);
    // One with a stopped job.
    server.start(2, SHELL).unwrap();
    server.watch(2, 0).unwrap();
    server.read_until(2, "ready> ");
    server.type_in(2, "cat\n");
    eventually("cat is in front", || {
        let (front, all) = server.inspect(2);
        (all.iter()).any(|(pid, name)| Some(*pid) == front && name == "cat")
    });
    server.type_in(2, "\x1a");
    server.read_until(2, "Stopped");
    // Without a terminal.
    let go = worker.folder.join("go");
    let wait = format!("until [ -e '{}' ]; do sleep 0.02; done", go.display());
    let plain = format!("echo before; {wait}; echo after; exit 7");
    server.start_plain(3, &["sh", "-c", &plain]).unwrap();
    server.watch(3, 0).unwrap();
    server.read_until(3, "before\n");
    // Ended, and not forgotten.
    server.sh(4, "printf last; exit 3");
    assert_eq!(server.ended(4), (Exit::Code(3), 4));
    // With a state, a size, and an answer.
    server.sh(5, "stty raw -echo; printf 0123456789; cat");
    server.watch(5, 0).unwrap();
    server.read_until(5, "789");
    server.save(5, 4, "picture");
    server.resize(5, size(100, 30)).unwrap();
    server.answer(5, 7, "abc");
    server.read_until(5, "abc");
    server.watch(5, 4).unwrap();
    let time = server.output().time;

    good(server);
    // The same process, by the hello. The copy that waited is gone.
    let (mut server, programs) = worker.serve();
    assert_eq!(children(worker.process.id()), 5);
    let states: Vec<_> = programs.iter().map(|p| (p.program.0, p.state)).collect();
    let running = ProgramState::Running;
    let ended = ProgramState::Ended(Exit::Code(3));
    let all = [
        (1, running),
        (2, running),
        (3, running),
        (4, ended),
        (5, running),
    ];
    assert_eq!(states, all);
    assert_eq!(programs[0].pid, pid);
    assert_eq!((answered(&programs[4]), programs[4].end.0), (7, 13));

    answers(&mut server, 1, programs[0].end.0);
    server.watch(2, programs[1].end.0).unwrap();
    server.type_in(2, "jobs\n");
    server.read_until(2, "Stopped");
    server.watch(3, 7).unwrap();
    fs::write(go, "").unwrap();
    assert_eq!(server.read_until(3, "\n"), "after\n");
    assert_eq!(server.ended(3), (Exit::Code(7), 13));
    server.watch(4, 0).unwrap();
    assert_eq!(server.output().bytes, b"last");
    server.forget(4).unwrap();
    // The state, then each size at its place, and the old time.
    server.watch(5, 0).unwrap();
    let mut got = Vec::new();
    while got.last().is_none_or(|last: &String| last != "10 abc") {
        got.push(match server.next() {
            Got::State { at, bytes } => format!("{at} {}", String::from_utf8(bytes).unwrap()),
            Got::Tell(wire::Tell::Size { at, size, .. }) => format!("{} {}", at.0, size.cols),
            Got::Output(output) => {
                if output.at == 4 {
                    assert_eq!(output.time, time);
                }
                format!("{} {}", output.at, String::from_utf8(output.bytes).unwrap())
            }
            other => panic!("{other:?}"),
        });
    }
    assert_eq!(got, ["4 picture", "4 80", "4 456789", "10 100", "10 abc"]);
    server.start(6, &["cat"]).unwrap();
}

#[test]
fn no_byte_is_lost_or_doubled_by_an_update_in_a_flood() {
    let worker = old();
    let (mut server, _) = worker.serve();
    server.sh(1, "stty -opost; seq 1 600000");
    server.watch(1, 0).unwrap();
    let mut all = Vec::new();
    for round in 0..3 {
        // The rest is still to come: more than the worker reads ahead.
        while all.len() < 500_000 * (round + 1) {
            let output = server.output();
            assert_eq!(output.at, all.len() as u64);
            all.extend(output.bytes);
        }
        good(server);
        server = worker.serve().0;
        server.watch(1, all.len() as u64).unwrap();
    }
    let wanted: String = (1..=600_000).map(|n| format!("{n}\n")).collect();
    while all.len() < wanted.len() {
        let output = server.output();
        assert_eq!(output.at, all.len() as u64);
        all.extend(output.bytes);
    }
    assert!(all == wanted.as_bytes(), "other bytes");
    assert_eq!(server.ended(1), (Exit::Code(0), wanted.len() as u64));
}

/// The windows belong to a connection, so the next server opens its own.
#[test]
fn an_update_with_closed_windows_loses_and_doubles_nothing() {
    let worker = old();
    let (mut server, _) = worker.serve();
    let mut ends = [0; 3];
    for id in 0..3 {
        server.sh(id, "stty -opost; seq 1 200000");
        server.watch_with_window(id, 0);
    }
    let mut all = [const { Vec::new() }; 3];
    for _ in 0..3 {
        let begin = ends;
        while (0..3).any(|id| ends[id] < begin[id] + WINDOW) {
            let output = server.output();
            let id = output.program.0 as usize;
            assert_eq!(output.at, ends[id]);
            ends[id] = output.end();
            assert!(ends[id] <= begin[id] + WINDOW, "more than the window");
            all[id].extend(output.bytes);
        }
        // Now each window is closed, and each program waits.
        good(server);
        server = worker.serve().0;
        for id in 0..3 {
            server.watch_with_window(id, ends[id as usize]);
        }
    }
    let wanted: String = (1..=200_000).map(|n| format!("{n}\n")).collect();
    while all.iter().any(|all| all.len() < wanted.len()) {
        let output = server.output();
        let id = output.program.0 as usize;
        assert_eq!(output.at, ends[id]);
        ends[id] = output.end();
        server.taken(output.program.0, ends[id]);
        all[id].extend(output.bytes);
    }
    for (id, all) in all.iter().enumerate() {
        assert!(all == wanted.as_bytes(), "other bytes");
        let end = wanted.len() as u64;
        assert_eq!(server.ended(id as u64), (Exit::Code(0), end));
    }
}

#[test]
fn input_that_waits_in_the_worker_goes_through_an_update() {
    let worker = old();
    let (mut server, _) = worker.serve();
    let go = worker.folder.join("go");
    let script = format!(
        "stty raw -echo; printf up; until [ -e '{}' ]; do sleep 0.02; done; head -c 300000 | cksum",
        go.display()
    );
    server.sh(1, &script);
    server.watch(1, 0).unwrap();
    server.read_until(1, "up");
    let typed: String = (0..50_000).map(|n| format!("{n:06}")).collect();
    server.type_in(1, &typed);
    // Handled before the `become`.
    good(server);
    let (mut server, _) = worker.serve();
    server.watch(1, 2).unwrap();
    fs::write(go, "").unwrap();
    let file = worker.folder.join("typed");
    fs::write(&file, &typed).unwrap();
    let sum = Command::new("cksum")
        .stdin(File::open(file).unwrap())
        .output();
    let sum = String::from_utf8(sum.unwrap().stdout).unwrap();
    assert_eq!(server.read_until(1, "\n").trim(), sum.trim());
}

/// The new one must not keep what only the old one needed, also after many updates.
#[cfg(target_os = "linux")]
#[test]
fn an_update_leaves_no_descriptor_open() {
    let mut kea = old_kea();
    #[expect(unsafe_code, reason = "a child loses a descriptor only in this way")]
    // SAFETY: Between `fork` and `exec` it only changes flags.
    unsafe {
        // What the tests were started with, such as a pipe of what runs them, would stay open in
        // the first worker, and be gone after the first update.
        kea.pre_exec(|| {
            let flag = libc::CLOSE_RANGE_CLOEXEC as libc::c_int;
            match libc::close_range(3, libc::c_uint::MAX, flag) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        });
    }
    let worker = Worker::with(kea);
    let open = || {
        let mut all: Vec<_> = fs::read_dir(format!("/proc/{}/fd", worker.process.id()))
            .unwrap()
            .map(|fd| fd.unwrap())
            .filter(|fd| !["0", "1", "2"].iter().any(|std| fd.file_name() == *std))
            .filter_map(|fd| fs::read_link(fd.path()).ok())
            .map(|to| to.display().to_string().replace(char::is_numeric, ""))
            .collect();
        all.sort();
        all
    };
    let (mut server, _) = worker.serve();
    server.start(1, &["cat"]).unwrap();
    server.start_plain(2, &["sleep", "1000"]).unwrap();
    // One for the old worker alone. A program that another test starts can hold it for a moment.
    drop(worker.connect());
    worker.takes_a_turn();
    let sockets = |all: &[String]| all.iter().filter(|to| to.starts_with("socket")).count();
    let mut before = open();
    eventually("only the listener and the server are left", || {
        before = open();
        sockets(&before) == 2
    });
    for _ in 0..3 {
        good(server);
        server = worker.serve().0;
    }
    assert_eq!(open(), before);
}

#[test]
fn a_worker_without_a_program_waits_for_its_server_after_an_update() {
    let worker = old();
    let (server, _) = worker.serve();
    good(server);
    let (mut server, programs) = worker.serve();
    assert!(programs.is_empty());
    server.start(1, &["cat"]).unwrap();
}

/// A message and a kind of frame that this version does not know.
fn unknown() -> Vec<u8> {
    let json = br#"{"jsonrpc":"2.0","method":"later","params":{"a":1}}"#;
    let len = (json.len() as u32 + 1).to_be_bytes();
    [&len[..], &[2], json, &[0, 0, 0, 3, 99, 1, 2]].concat()
}

/// A script's command that says [`unknown`] to the old binary.
fn say_unknown(worker: &Worker) -> String {
    let path = worker.folder.join("unknown");
    fs::write(&path, unknown()).unwrap();
    format!("cat '{}' >&\"$from\"", path.display())
}

#[test]
fn a_new_binary_may_say_what_the_old_one_does_not_know_before_it_is_ready() {
    let worker = old();
    let (mut server, _) = worker.serve();
    shell(&mut server, 1);
    let say = say_unknown(&worker);
    let later = script(&worker, "later", &say, &say);
    server.request(become_(&later));
    over(&mut server);
    let (mut server, programs) = worker.serve();
    answers(&mut server, 1, programs[0].end.0);
}

// ---- What the server does meanwhile ----

#[test]
fn a_second_become_is_refused_after_a_first_that_failed_and_lost_after_one_that_worked() {
    let worker = old();
    let (mut server, _) = worker.serve();
    server.start(1, &["cat"]).unwrap();
    let none = Path::new("/no/such/kea");
    let wanted = [none, none].map(|binary| server.request(become_(binary)));
    for wanted in wanted {
        match server.next() {
            Got::Refused(refused) => {
                assert_eq!(
                    (refused.id, refused.reason),
                    (Some(wanted), Reason::Rehearsal)
                );
            }
            other => panic!("{other:?}"),
        }
    }
    let relative = Path::new("kea");
    assert_eq!(server.ask(become_(relative)), Err(Reason::InvalidParams));
    server.request(become_(Path::new(NEW)));
    server.request(become_(none));
    over(&mut server);
    assert_eq!(worker.serve().1.len(), 1);
}

#[test]
fn an_update_goes_on_when_its_server_dies_and_the_next_one_gets_the_new_binary() {
    let worker = old();
    let (mut server, _) = worker.serve();
    shell(&mut server, 1);
    let go = worker.folder.join("go");
    let wait = format!("until [ -e '{}' ]; do sleep 0.02; done", go.display());
    let slow = script(&worker, "slow", &wait, ":");
    server.request(become_(&slow));
    eventually("the rehearsal", || worker.folder.join("slow.ran").exists());
    drop(server);
    // It connects while nobody can answer.
    let mut next = worker.connect();
    next.send(hello(VERSIONS, Role::Server, MACHINE).encode().unwrap());
    fs::write(go, "").unwrap();
    let programs = next.greeted(worker.process.id());
    answers(&mut next, 1, programs[0].end.0);
}

#[test]
fn output_that_waited_for_an_update_has_its_old_time() {
    let worker = old();
    let (mut server, _) = worker.serve();
    let path = |name: &str| worker.folder.join(name).display().to_string();
    let wait = |name| format!("until [ -e '{}' ]; do sleep 0.02; done", path(name));
    let program = format!(
        "{}; echo late; touch '{}'; cat",
        wait("slow.ran"),
        path("said")
    );
    server.sh(1, &program);
    let slow = script(&worker, "slow", &wait("go"), ":");
    server.request(become_(&slow));
    eventually("it wrote", || worker.folder.join("said").exists());
    // Not to wait for something: the output gets old.
    std::thread::sleep(Duration::from_millis(600));
    fs::write(path("go"), "").unwrap();
    over(&mut server);
    let (mut server, _) = worker.serve();
    server.watch(1, 0).unwrap();
    let late = server.output();
    assert!(late.bytes.starts_with(b"late"));
    server.type_in(1, "x");
    let new = server.output();
    assert!(new.time.0 >= late.time.0 + 600, "{late:?} {new:?}");
}

/// Nobody reads a program during an update. macOS drops what waits when nobody has the program's
/// side of the terminal open, so at each moment one of the workers must have it.
#[test]
fn a_program_that_ends_around_an_update_loses_nothing() {
    std::thread::scope(|all| {
        for when in ["before", "rehearsal", "take-over", "way back"] {
            for plain in [false, true] {
                all.spawn(move || ends_around_an_update(when, plain));
            }
        }
    });
}

fn ends_around_an_update(when: &str, plain: bool) {
    let what = format!("{when}, plain: {plain}");
    let worker = old();
    let (mut server, _) = worker.serve();
    let path = |name: &str| worker.folder.join(name).display().to_string();
    let (now, go, done) = (path("now"), path("go"), path("done"));
    let wait = format!(": > '{now}'; until [ -e '{go}' ]; do sleep 0.02; done");
    let fails = format!("{wait}; kill -KILL $$");
    // Not in the shell, which would collect the program: in the take-over it is its child.
    let alone = format!(
        "exec python3 -c \"
import os, sys, time
open('{now}', 'w').close()
while not os.path.exists('{go}'): time.sleep(0.02)
os.execv(sys.argv[1], sys.argv[1:])
\" '{NEW}' \"$@\""
    );
    let slow = match when {
        "take-over" => script(&worker, "slow", ":", &alone),
        "way back" => script(&worker, "slow", ":", &fails),
        _ => script(&worker, "slow", &wait, ":"),
    };
    let mut fill = vec!["python3", "-c", FILL, &done];
    if when != "before" {
        fill.push(&now);
    }
    match plain {
        true => server.start_plain(1, &fill).unwrap(),
        false => server.start(1, &fill).unwrap(),
    };
    let wrote = || eventually("it wrote all", || Path::new(&done).exists());
    if when == "before" {
        // This server takes nothing, so the program is held.
        let (program, from) = (ProgramId(1), Place(0));
        server.request(Ask::Watch {
            program,
            from,
            window: None,
        });
        wrote();
    }
    server.request(become_(&slow));
    eventually("nobody reads", || Path::new(&now).exists());
    wrote();
    // Not to wait for something: this is how long nobody reads.
    std::thread::sleep(Duration::from_secs(1));
    fs::write(&go, "").unwrap();

    let back = when == "way back";
    if back {
        let reason = server.until(|got| match got {
            Got::Refused(refused) => Some(refused.reason),
            _ => None,
        });
        assert_eq!(reason, Reason::WayBack, "{what}");
    }
    over(&mut server);
    let written: u64 = fs::read_to_string(&done).unwrap().parse().unwrap();
    let exit = if back { Exit::Unknown } else { Exit::Code(3) };
    let mut program = None;
    eventually("it ended", || {
        let programs = match back {
            true => worker.serve_copy().1,
            false => worker.serve().1,
        };
        let ended = programs[0].state != ProgramState::Running;
        program = programs.into_iter().next();
        ended
    });
    let program = program.unwrap();
    let got = (program.state, program.end.0);
    assert_eq!(got, (ProgramState::Ended(exit), written), "{what}");
}

// ---- Binaries that are bad ----

/// The message that a new binary says when it has everything, with a wrong place.
fn wrong_ready(worker: &Worker) -> String {
    let programs = vec![(ProgramId(1), Place(1))];
    let path = worker.folder.join("ready");
    fs::write(&path, handover::Tell::Ready { programs }.encode().unwrap()).unwrap();
    format!("cat '{}' >&\"$from\"; sleep 0.1; exit 0", path.display())
}

const NONSENSE: &str = "head -c 100000 /dev/urandom >&\"$from\"; exit 0";

/// Each one also with 5 seconds of a binary that hangs.
#[test]
fn a_binary_that_fails_its_rehearsal_changes_nothing() {
    std::thread::scope(|all| {
        for what in [
            "no program",
            "ends",
            "hangs",
            "hangs, with a long log",
            "nonsense",
            "wrong place",
            "ends late",
        ] {
            all.spawn(move || {
                let worker = old();
                let (mut server, _) = worker.serve();
                shell(&mut server, 1);
                let long = what == "hangs, with a long log";
                if long {
                    // More than the connection holds, so the worker waits in the middle of it.
                    // Without a terminal, which is slow on macOS.
                    server.start_plain(2, &["seq", "1", "300000"]).unwrap();
                    server.ended(2);
                }
                let bad = match what {
                    "no program" => {
                        let path = worker.folder.join("bad");
                        program(&path, "\x7fELF, but not really");
                        path
                    }
                    "ends" => script(&worker, "bad", "exit 1", ""),
                    _ if what.starts_with("hangs") => script(&worker, "bad", "exec sleep 20", ""),
                    "nonsense" => script(&worker, "bad", NONSENSE, ""),
                    "wrong place" => script(&worker, "bad", &wrong_ready(&worker), ""),
                    _ => script(
                        &worker,
                        "bad",
                        "head -c 50 <&\"$from\" >/dev/null; exit 0",
                        "",
                    ),
                };
                let begin = Instant::now();
                assert_eq!(server.ask(become_(&bad)), Err(Reason::Rehearsal), "{what}");
                let took = begin.elapsed().as_secs();
                // Once 5 seconds, and not again for the part of a frame that still fitted.
                let wanted = if what.starts_with("hangs") {
                    5..10
                } else {
                    0..5
                };
                assert!(wanted.contains(&took), "{what} took {took} s");
                // Only the programs: the binary that failed is gone.
                let programs = 1 + usize::from(long);
                assert_eq!(children(worker.process.id()), programs, "{what}");
                // The same connection, the same process, and the watch goes on.
                server.type_in(1, "echo $((40+2))$kept\n");
                server.read_until(1, "42yes");
                drop(server);
                let (mut server, _) = worker.serve();
                // It is still the parent.
                server.type_in(1, "exit 9\n");
                assert_eq!(server.ended(1).0, Exit::Code(9), "{what}");
            });
        }
    });
}

/// Each one always makes some progress, so only the limit for all of it can stop it.
#[test]
fn a_binary_that_is_slow_for_ever_is_refused_at_the_limit() {
    const LIMIT: u64 = 7;
    std::thread::scope(|all| {
        for what in ["takes a little", "says a little", "says much"] {
            for reason in [Reason::Rehearsal, Reason::WayBack] {
                all.spawn(move || {
                    let mut kea = old_kea();
                    kea.env("KEA_UPDATE_LIMIT", LIMIT.to_string());
                    let worker = Worker::with(kea);
                    let (mut server, _) = worker.serve();
                    shell(&mut server, 1);
                    let slow = match what {
                        "takes a little" => {
                            // Without a terminal, which is slow on macOS.
                            let long = ["seq", "1", "300000"];
                            server.start_plain(2, &long).unwrap();
                            server.ended(2);
                            "while [ \"$(head -c 100000 <&$from | wc -c)\" -gt 0 ]; do sleep 2; done".into()
                        }
                        // The start of a long answer, and then byte after byte.
                        "says a little" => "printf '\\0\\0\\1\\0\\2' >&\"$from\"; \
                             while sleep 2 && printf x >&\"$from\"; do :; done"
                            .into(),
                        _ => format!("while {}; do :; done", say_unknown(&worker)),
                    };
                    let slow = match reason {
                        Reason::Rehearsal => script(&worker, "slow", &slow, ""),
                        _ => script(&worker, "slow", ":", &slow),
                    };
                    let begin = Instant::now();
                    assert_eq!(server.ask(become_(&slow)), Err(reason), "{what}");
                    let took = begin.elapsed().as_secs();
                    assert!((LIMIT..20).contains(&took), "{what} took {took} s");
                    let mut server = match reason {
                        Reason::Rehearsal => server,
                        _ => worker.serve_copy().0,
                    };
                    answers(&mut server, 1, 0);
                });
            }
        }
    });
}

/// The file is gone after the rehearsal, so the system cannot run it for the take-over.
#[test]
fn a_binary_that_is_gone_at_the_take_over_changes_nothing() {
    let worker = old();
    let (mut server, _) = worker.serve();
    shell(&mut server, 1);
    let gone = script(&worker, "gone", "rm \"$0\"", "");
    assert_eq!(server.ask(become_(&gone)), Err(Reason::Rehearsal));
    assert!(!gone.exists(), "it rehearsed");
    // The same connection, then the same process, and it is still the parent.
    answers(&mut server, 1, 0);
    drop(server);
    let (mut server, _) = worker.serve();
    assert_eq!(children(worker.process.id()), 1);
    new_programs_get_no_file(&mut server, 2, 3);
    server.type_in(1, "exit 9\n");
    assert_eq!(server.ended(1).0, Exit::Code(9));
}

/// It would have the lock open, and the project could get no new worker while it lives.
#[test]
fn what_a_bad_binary_started_in_its_rehearsal_is_gone() {
    let worker = old();
    let (mut server, _) = worker.serve();
    server.start(1, &["cat"]).unwrap();
    let left = worker.folder.join("left");
    let starts = format!("sleep 1000 & echo $! > '{}'; exit 1", left.display());
    let bad = script(&worker, "bad", &starts, "");
    assert_eq!(server.ask(become_(&bad)), Err(Reason::Rehearsal));
    let left = fs::read_to_string(left).unwrap().trim().parse().unwrap();
    eventually("it is gone", || !kill("-0", left));
}

/// Runs a binary that rehearses well and then fails, and gives the copy that went on. Program 1 is
/// a shell.
fn way_back(worker: &Worker, mut server: Server, take_over: &str) -> (Server, u32) {
    let bad = script(worker, "bad", ":", take_over);
    let end = server
        .watch(1, 0)
        .map(|()| server.read_until(1, "kept").len());
    assert!(end.is_ok());
    assert_eq!(
        server.ask(become_(&bad)),
        Err(Reason::WayBack),
        "{take_over}"
    );
    // After this answer, the copy closes the connection.
    over(&mut server);
    let (server, _, copy) = worker.serve_copy();
    (server, copy)
}

/// `kill -KILL` stands for a crash, because it never leaves a core dump.
#[test]
fn a_binary_that_fails_the_take_over_costs_only_the_exit_codes() {
    std::thread::scope(|all| {
        for take_over in ["kill -KILL $$", "exec sleep 20", NONSENSE, "wrong place"] {
            all.spawn(move || {
                let worker = old();
                let (mut server, _) = worker.serve();
                let pid = shell(&mut server, 1);
                server.sh(2, "exit 3");
                server.ended(2);
                server.start(3, &["sleep", "1000"]).unwrap();
                server.start_plain(4, &["sleep", "1000"]).unwrap();
                // Another process keeps its terminal open, so nothing shows its end.
                let unseen = server.sh(7, "trap '' HUP; sleep 1000 & exec sleep 1001");
                let wrong = wrong_ready(&worker);
                let take_over = match take_over {
                    "wrong place" => &wrong,
                    other => other,
                };
                let (mut server, copy) = way_back(&worker, server, take_over);
                answers(&mut server, 1, 0);

                // The ID is proven while the program runs, and not after.
                assert_eq!(server.inspect(1), (Some(pid), vec![(pid, "bash".into())]));
                server.signal(3, Target::Program, Signal::Kill).unwrap();
                server.signal(4, Target::Session, Signal::Kill).unwrap();
                for id in [3, 4] {
                    assert_eq!(server.ended(id).0, Exit::Unknown);
                }
                let left = server.inspect(7).1;
                assert!(kill("-KILL", unseen));
                assert_eq!(server.ended(7).0, Exit::Unknown);
                let left = left.iter().filter(|(pid, _)| *pid != unseen);
                left.for_each(|(pid, _)| assert!(kill("-KILL", *pid)));
                for id in [2, 3, 4, 7] {
                    let kill = server.signal(id, Target::Session, Signal::Kill);
                    assert_eq!(kill, Err(Reason::Unproven));
                    let kill = server.signal(id, Target::Program, Signal::Kill);
                    assert_eq!(kill, Err(Reason::Ended));
                    let program = ProgramId(id);
                    let inspect = server.ask(Ask::Inspect { program });
                    assert_eq!(inspect, Err(Reason::Unproven));
                    server.forget(id).unwrap();
                }
                // A new program is a child of the copy.
                server.sh(5, "exit 6");
                assert_eq!(server.ended(5).0, Exit::Code(6));

                // A good update works again, and still knows whose child is whose.
                server.sh(6, "read x; exit 7");
                good(server);
                let mut server = worker.connect();
                server.send(hello(VERSIONS, Role::Server, MACHINE).encode().unwrap());
                let programs = server.greeted(copy);
                answers(&mut server, 1, programs[0].end.0);
                assert_eq!(server.inspect(1).0, Some(pid));
                server.type_in(6, "\n");
                assert_eq!(server.ended(6).0, Exit::Code(7));
                server.type_in(1, "exec sleep 1000\n");
                eventually("sleep runs", || server.inspect(1).1[0].1 == "sleep");
                server.signal(1, Target::Foreground, Signal::Int).unwrap();
                assert_eq!(server.ended(1).0, Exit::Unknown);
            });
        }
    });
}

/// `top` runs as root on macOS, and there the worker may ask less about it.
#[cfg(target_os = "macos")]
#[test]
fn a_program_of_another_user_goes_through_an_update_and_a_way_back() {
    let worker = old();
    let (mut server, _) = worker.serve();
    // Without a screen, and for ever.
    let top = ["/usr/bin/top", "-l", "0"];
    let pid = server.start(1, &top).unwrap();
    let named = vec![(pid, "top".to_owned())];
    eventually("top runs", || server.inspect(1).1 == named);
    good(server);
    let (mut server, _) = worker.serve();
    assert_eq!(server.inspect(1).1, named);

    let bad = script(&worker, "bad", ":", "kill -KILL $$");
    assert_eq!(server.ask(become_(&bad)), Err(Reason::WayBack));
    over(&mut server);
    let (mut server, _, _) = worker.serve_copy();
    assert_eq!(server.inspect(1).1, named);
    // The system decides if it may get a signal. The answer says what happened.
    match server.signal(1, Target::Session, Signal::Kill) {
        Ok(()) => assert_eq!(server.ended(1).0, Exit::Unknown),
        Err(reason) => {
            assert_eq!(reason, Reason::System);
            assert_eq!(server.inspect(1).1, named);
        }
    }
}

/// The server did not read for a while, so the answer has to wait behind the output.
#[test]
fn a_server_that_is_behind_still_gets_the_answer_of_a_way_back() {
    let mut worker = old();
    let (mut server, _) = worker.serve();
    server.sh(1, "stty -opost; echo kept; seq 1 300000; exec cat");
    server.watch(1, 0).unwrap();
    server.read_until(1, "kept");
    // How much a connection holds is not the same on each system.
    let mut before = 0;
    eventually("the connection is full", || {
        std::thread::sleep(Duration::from_millis(200));
        let unread = server.unread();
        unread > 0 && unread == std::mem::replace(&mut before, unread)
    });
    let bad = script(&worker, "bad", ":", "kill -KILL $$");
    server.request(become_(&bad));
    // Then the copy goes on, and nobody read. Not longer: it closes a connection that takes nothing.
    eventually("the binary that failed is gone", || {
        worker.process.try_wait().unwrap().is_some()
    });
    let reason = server.until(|got| match got {
        Got::Refused(refused) => Some(refused.reason),
        _ => None,
    });
    assert_eq!(reason, Reason::WayBack);
    over(&mut server);
    worker.serve_copy();
}

#[test]
fn nobody_sees_the_worker_die_when_the_copy_takes_over() {
    let mut worker = old();
    let (mut server, _) = worker.serve();
    shell(&mut server, 1);
    let (mut server, copy) = way_back(&worker, server, "exec sleep 20");
    // The process that hung is gone, so nobody else reads the terminals.
    assert!(worker.process.try_wait().unwrap().is_some(), "it is gone");
    server.signal(1, Target::Session, Signal::Kill).unwrap();
    server.ended(1);
    server.forget(1).unwrap();
    over(&mut server);
    eventually("the copy ends", || !kill("-0", copy));
    assert!(!worker.socket().exists(), "it leaves no socket");
}

// ---- The hand-over, from the side of an old binary ----

/// Runs the new binary in this folder and gives it this, with program 7, which is this process.
/// Gives its connection and what it answers.
fn hand_over(
    folder: &Path,
    pid: u32,
    change: impl Fn(&mut handover::Worker),
    more: &[u8],
) -> (Child, UnixStream, Option<handover::Tell>) {
    fs::create_dir(folder).unwrap();
    let listener = UnixListener::bind(folder.join("socket")).unwrap();
    // As a real worker has it.
    listener.set_nonblocking(true).unwrap();
    let lock = File::open(folder).unwrap();
    let (output, _program) = std::io::pipe().unwrap();
    let output = OwnedFd::from(output);
    let unknown = File::open("/dev/null").unwrap();
    let (mut ours, theirs) = UnixStream::pair().unwrap();
    ours.set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();

    let kept = [
        listener.as_raw_fd(),
        lock.as_raw_fd(),
        output.as_raw_fd(),
        theirs.as_raw_fd(),
        // The new binary is not told about this one.
        unknown.as_raw_fd(),
    ];
    let mut kea = Command::new(NEW);
    kea.args(["worker", "--hand-over", &kept[3].to_string()]);
    kea.stderr(Stdio::null());
    kea.env(guard::RUN, guard::run());
    #[expect(unsafe_code, reason = "a child gets a descriptor only in this way")]
    // SAFETY: Between `fork` and `exec` it only changes flags.
    unsafe {
        kea.pre_exec(move || {
            kept.iter().for_each(|fd| {
                libc::fcntl(*fd, libc::F_SETFD, 0);
            });
            Ok(())
        });
    }
    let kea = kea.spawn().unwrap();
    drop(theirs);

    let mut about = handover::Worker {
        versions: handover::VERSIONS,
        state: folder.as_os_str().to_owned().into(),
        project: "shop".into(),
        machine: MachineId::try_from(MACHINE.to_owned()).unwrap(),
        listener: kept[0],
        lock: kept[1],
        files: (1024, 1024),
    };
    change(&mut about);
    let text = |text: &str| Text::Utf8(text.into());
    let program = ProgramId(7);
    let handed = handover::Program {
        listed: wire::Program {
            program,
            pid,
            command: text("true"),
            folder: text("/"),
            kind: wire::Kind::Plain,
            state: ProgramState::Running,
            end: Place(103),
        },
        output: kept[2],
        theirs: None,
        start: Place(100),
        since: Time(1),
        tie: Tie::Adopted { started: Some(1) },
    };
    let output = wire::Output {
        program,
        at: Place(100),
        time: Time(1),
        bytes: b"abc",
    };
    let all = [
        &handover::Tell::Worker(about).encode().unwrap(),
        more,
        &handover::Tell::Program(handed).encode().unwrap(),
        &output.encode().unwrap(),
        &handover::Tell::Whole {}.encode().unwrap(),
    ];
    // It can end before it took everything.
    let _ = std::io::Write::write_all(&mut ours, &all.concat());
    let mut buffer = Vec::new();
    let answer = match frame::read(&mut ours, &mut buffer) {
        Ok(Some(frame)) => match Handed::decode(frame).unwrap() {
            Handed::Tell(tell) => Some(tell),
            other => panic!("{other:?}"),
        },
        _ => None,
    };
    (kea, ours, answer)
}

/// What the new binary answers. Nobody says that it is the worker now, so it must leave everything
/// alone.
fn offer(change: impl Fn(&mut handover::Worker), more: &[u8]) -> Option<handover::Tell> {
    let worker = old();
    let folder = worker.folder.join("other");
    let (mut kea, ours, answer) = hand_over(&folder, std::process::id(), change, more);
    drop(ours);
    let until = Instant::now() + Duration::from_secs(10);
    while kea.try_wait().unwrap().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    // Only one that went on without the word is still there.
    let _ = kea.kill();
    assert_eq!(kea.wait().unwrap().success(), answer.is_some());
    assert!(folder.join("socket").exists());
    answer
}

#[test]
fn a_new_binary_skips_what_it_does_not_know_and_refuses_what_it_cannot_read() {
    let programs = vec![(ProgramId(7), Place(103))];
    let ready = Some(handover::Tell::Ready { programs });
    assert_eq!(offer(|_| {}, &unknown()), ready);

    assert_eq!(
        offer(|about| about.versions = Versions::new(9, 9), &[]),
        None
    );
    // A descriptor that is not one, and one that is there twice.
    assert_eq!(offer(|about| about.lock = 900, &[]), None);
    assert_eq!(offer(|about| about.lock = about.listener, &[]), None);
    // Output with a hole before it.
    let hole = wire::Output {
        program: ProgramId(7),
        at: Place(5),
        time: Time(1),
        bytes: b"x",
    };
    assert_eq!(offer(|_| {}, &hole.encode().unwrap()), None);
}

#[test]
fn a_program_gets_no_file_that_the_new_binary_was_not_told_about() {
    let around = old();
    let folder = around.folder.join("other");
    let (process, mut ours, answer) = hand_over(&folder, std::process::id(), |_| {}, &[]);
    assert!(answer.is_some());
    let worker = Worker::of(Room::beside_others(), process, folder);
    let go = handover::Tell::Go { copy: 1 }.encode().unwrap();
    std::io::Write::write_all(&mut ours, &go).unwrap();
    new_programs_get_no_file(&mut worker.serve().0, 1, 2);
}

/// A process that is gone when the test ends, also when that fails.
struct Guarded(Child);

impl Drop for Guarded {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_process_that_started_at_another_time_is_a_stranger() {
    let around = old();
    let mut stranger = Command::new("sleep");
    // The guard of the folder finds it by this name.
    stranger.arg0(around.folder.join("sleep")).arg("1000");
    #[expect(
        unsafe_code,
        reason = "a signal to the session must be able to reach it"
    )]
    // SAFETY: Between `fork` and `exec` it only makes a session.
    unsafe {
        stranger.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut stranger = Guarded(stranger.spawn().unwrap());
    let folder = around.folder.join("other");
    let (process, mut ours, answer) = hand_over(&folder, stranger.0.id(), |_| {}, &[]);
    let worker = Worker::of(Room::beside_others(), process, folder);
    let go = handover::Tell::Go { copy: 1 }.encode().unwrap();
    std::io::Write::write_all(&mut ours, &go).unwrap();

    let (mut server, programs) = worker.serve();
    let program = ProgramId(7);
    let inspect = server.ask(Ask::Inspect { program }).map(|_| ());
    let signal = server.signal(7, Target::Session, Signal::Kill);
    let only = server.signal(7, Target::Program, Signal::Kill);
    assert!(answer.is_some());
    assert_eq!(
        (inspect, signal),
        (Err(Reason::Unproven), Err(Reason::Unproven))
    );
    assert_eq!(only, Err(Reason::Ended));
    assert_eq!(programs[0].state, ProgramState::Ended(Exit::Unknown));
    let lives = stranger.0.try_wait().unwrap().is_none();
    assert!(lives, "nobody touched it");
}

// ---- How long it takes ----

/// Not a check. `cargo test --release -p kea --test worker -- --ignored --nocapture how_long`
#[test]
#[ignore = "it measures"]
fn how_long_an_update_takes() {
    /// More than a log keeps.
    const WRITTEN: u64 = 9_000_000;
    let worker = old();
    let (mut server, _) = worker.serve();
    for id in 1..=20 {
        let fill = format!("stty -opost; yes 1234567 | head -c {WRITTEN}; exec cat");
        server.sh(id, &fill);
    }
    // However long that takes, as long as more comes: terminals are slow on macOS.
    let mut written = 0;
    while written < 20 * WRITTEN {
        eventually("more output comes", || {
            let (new, programs) = worker.serve();
            server = new;
            let before = std::mem::replace(&mut written, programs.iter().map(|p| p.end.0).sum());
            written > before
        });
    }
    for _ in 0..5 {
        let begin = Instant::now();
        good(server);
        server = worker.serve().0;
        eprintln!("an update with 20 full logs: {:?}", begin.elapsed());
    }
}
