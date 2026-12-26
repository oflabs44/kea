//! Drives the real `kea worker` from outside, through its socket, as a server does.
//!
//! No test waits for a time that should be long enough: each waits for a message, or for something
//! that it can see. Those that need real time need it for a rule of the protocol, in seconds.

mod client;
#[path = "../common/guard.rs"]
mod guard;
#[path = "../common/room.rs"]
mod room;
mod update;

use std::io::{ErrorKind, Read, Write};
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use client::{Got, MACHINE, Output, Server, WINDOW, Worker, eventually, hello, kill, size, start};
use kea_protocol::hello::{Role, Versions};
use kea_protocol::rpc::Reason;
use kea_protocol::text::{Environment, Text};
use kea_protocol::worker::{
    Ask, Exit, Kind, Place, ProgramId, ProgramState, Request, Signal, Size, Target, Tell, VERSIONS,
};

/// `count` letters, without a line break, which a terminal would change.
fn letters(count: u64, letter: char) -> String {
    format!("head -c {count} /dev/zero | tr '\\0' {letter}")
}

fn answered(program: &kea_protocol::worker::Program) -> u64 {
    match program.kind {
        Kind::Terminal { answered, .. } => answered.0,
        Kind::Plain => panic!("a plain program answers nothing"),
    }
}

/// Python: `now()` is the time on the clock of the protocol, in ms.
const CLOCK: &str = "
import time
clock = getattr(time, 'CLOCK_BOOTTIME', None) or time.CLOCK_MONOTONIC_RAW
now = lambda: time.clock_gettime_ns(clock) // 1000000
";

/// The real binary, started by a shell that does this first.
fn kea_after(first: &str) -> Command {
    let mut sh = Command::new("sh");
    let script = format!("{first}; exec \"$0\" \"$@\"");
    sh.args(["-c", &script, env!("CARGO_BIN_EXE_kea")]);
    sh
}

/// A frame of 5 bytes that no worker knows. Its answer is about 30 times as long.
const UNKNOWN: [u8; 5] = [0, 0, 0, 1, b'?'];

const SHELL: &[&str] = &["bash", "--norc", "--noprofile", "-i"];

// ---- One server at a time ----

#[test]
fn what_an_old_server_asked_is_in_the_list_of_the_next() {
    for old_is_dead in [true, false] {
        let worker = Worker::new();
        let (mut old, programs) = worker.serve();
        assert!(programs.is_empty());
        old.sh(1, "stty -echo; printf question; cat");
        old.watch(1, 0).unwrap();
        old.read_until(1, "question");

        // Everything is unread when the new server comes.
        kill("-STOP", worker.process.id());
        let (start, size) = (start(2, &["sleep", "1000"]), size(80, 24));
        old.request(Ask::Start { start, size });
        old.answer(1, 8, "answer\n");
        let old = (!old_is_dead).then_some(old);
        let mut new = worker.connect();
        new.send(hello(VERSIONS, Role::Server, MACHINE).encode().unwrap());
        kill("-CONT", worker.process.id());

        let programs = new.greeted(worker.process.id());
        let ids: Vec<_> = programs.iter().map(|program| program.program.0).collect();
        assert_eq!(ids, [1, 2], "the old one is dead: {old_is_dead}");
        assert_eq!(answered(&programs[0]), 8);
        new.watch(1, 8).unwrap();
        new.read_until(1, "answer");
        if let Some(mut old) = old {
            old.until(|got| matches!(got, Got::Over).then_some(()));
        }
    }
}

#[test]
fn a_new_server_misses_nothing_of_a_lot_that_was_unread() {
    let worker = Worker::new();
    let (mut old, _) = worker.serve();
    old.start(1, &["cat"]).unwrap();
    old.ask_for_room(8 << 20);
    kill("-STOP", worker.process.id());
    // Something long that does nothing: a state of a program that is not there.
    let len = 60_000_u32.to_be_bytes();
    let long = [&len[..], &[5], &[0; 7], &[9], &[0; 8], &[0, 80, 0, 24]].concat();
    let long = [long, vec![0; 4], vec![b'x'; 60_000 - 25]].concat();
    old.stream.set_nonblocking(true).unwrap();
    for _ in 0..50 {
        match old.stream.write(&long) {
            Ok(n) if n == long.len() => {}
            Err(e) if e.kind() != ErrorKind::WouldBlock => panic!("{e}"),
            _ => {
                kill("-CONT", worker.process.id());
                eprintln!("not tested: this system has no room for 3 MB on a connection");
                return;
            }
        }
    }
    let (start, size) = (start(2, &["cat"]), size(80, 24));
    old.request(Ask::Start { start, size });
    let mut new = worker.connect();
    new.send(hello(VERSIONS, Role::Server, MACHINE).encode().unwrap());
    kill("-CONT", worker.process.id());
    assert_eq!(new.greeted(worker.process.id()).len(), 2);
}

#[test]
fn silent_connections_do_not_keep_a_server_out() {
    let worker = Worker::new();
    // At 8 for each 5 seconds, a server would wait longer than the tests do.
    let silent: Vec<_> = (0..64).map(|_| worker.connect()).collect();
    let (mut server, _) = worker.serve();
    server.start(1, &["cat"]).unwrap();
    drop(silent);
}

#[test]
fn a_bad_start_of_a_connection_closes_only_that_one() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.sh(1, "cat");

    let good = || hello(VERSIONS, Role::Server, MACHINE).encode().unwrap();
    let program = ProgramId(1);
    let ask = Ask::Inspect { program };
    let request = Request { id: 1, ask }.encode().unwrap();
    let json = |kind: u8, json: &str| {
        let len = (json.len() as u32 + 1).to_be_bytes();
        [&len, &[kind][..], json.as_bytes()].concat()
    };
    let other = "ffffffffffffffffffffffffffffffff";
    let starts = [
        ("no hello first", [request, good()].concat()),
        ("not JSON", json(1, "{")),
        ("no fields", json(1, "{}")),
        ("a length of zero", vec![0; 4]),
        ("a length above the limit", vec![255; 4]),
        (
            "another machine",
            hello(VERSIONS, Role::Server, other).encode().unwrap(),
        ),
        (
            "not a server",
            (hello(VERSIONS, Role::Worker { pid: 1 }, MACHINE).encode()).unwrap(),
        ),
    ];
    for (what, bytes) in starts {
        let mut guest = worker.connect();
        guest.send(bytes);
        assert!(matches!(guest.next(), Got::Over), "{what}");
    }
    server.inspect(1);

    // A second hello, from the one that is the server by then.
    let (mut twice, _) = worker.serve();
    twice.send(good());
    assert!(matches!(twice.next(), Got::Over));

    // A server that dies inside a frame.
    let (mut dies, _) = worker.serve();
    let start = Ask::Start {
        start: start(2, &["cat"]),
        size: size(80, 24),
    };
    let mut half = Request { id: 1, ask: start }.encode().unwrap();
    half.truncate(half.len() - 1);
    dies.send(half);
    drop(dies);
    let (_, programs) = worker.serve();
    assert_eq!(programs.len(), 1);
}

#[test]
fn versions_that_do_not_fit_leave_only_become() {
    let worker = Worker::new();
    let mut server = worker.connect();
    let newer = hello(Versions::new(9, 9), Role::Server, MACHINE);
    server.send(newer.encode().unwrap());
    assert!(matches!(server.next(), Got::Hello(_)));
    assert_eq!(server.start(1, &["cat"]), Err(Reason::Version));
    let refused = |server: &mut Server| match server.next() {
        Got::Refused(refused) => (refused.id, refused.reason),
        other => panic!("{other:?}"),
    };
    server.type_in(1, "x");
    assert_eq!(refused(&mut server), (None, Reason::Version));
    // One that does not work changes nothing, and the connection goes on.
    let binary = |path: &str| Text::Utf8(path.into());
    let bad = binary("/no/such/kea");
    let answer = server.ask(Ask::Become { binary: bad });
    assert_eq!(answer, Err(Reason::Rehearsal));
    let good = binary(env!("CARGO_BIN_EXE_kea"));
    server.request(Ask::Become { binary: good });
    assert!(matches!(server.next(), Got::Over));
    worker.serve().0.start(1, &["cat"]).unwrap();
}

#[test]
fn a_frame_that_is_not_known_is_refused_and_the_connection_goes_on() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let mut refused = |bytes: &[u8]| {
        let len = (bytes.len() as u32).to_be_bytes();
        server.send([&len, bytes].concat());
        match server.next() {
            Got::Refused(refused) => (refused.id, refused.reason),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(refused(b"\x4d?"), (None, Reason::UnknownMessage));
    assert_eq!(refused(b"\x02{"), (None, Reason::ParseError));
    assert_eq!(refused(b"\x04short"), (None, Reason::InvalidRequest));
    let paint = b"\x02{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"paint\"}";
    assert_eq!(refused(paint), (Some(7), Reason::UnknownMessage));
    server.start(1, &["cat"]).unwrap();
}

/// 5 seconds.
#[test]
fn a_server_that_takes_no_answers_is_not_read_for_ever() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.start(1, &["cat"]).unwrap();
    // The answers to 1.2 MB are 32 MiB. A little more is on its way.
    let (many, mut sent) = (UNKNOWN.repeat(1000), 0);
    while server.stream.write_all(&many).is_ok() {
        sent += many.len();
        assert!(sent < 3_500_000, "the worker takes everything");
    }
    assert_eq!(worker.serve().1.len(), 1);
}

#[test]
fn a_server_that_is_late_gets_all_its_answers() {
    const COUNT: usize = 400_000;
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.send(UNKNOWN.to_vec());
    eventually("the answer", || server.unread() > 0);
    worker.takes_a_turn();
    let one = server.unread();
    let mut stream = server.stream.try_clone().unwrap();
    let sends = std::thread::spawn(move || stream.write_all(&UNKNOWN.repeat(COUNT)).unwrap());
    // Not to wait for something: until the worker has as much as it takes.
    std::thread::sleep(Duration::from_secs(2));
    let (mut left, mut piece) = (one * (COUNT + 1), vec![0; 1 << 20]);
    while left > 0 {
        let n = server.stream.read(&mut piece).unwrap();
        assert!(n > 0, "the connection ended, and {left} bytes are missing");
        left -= n;
    }
    sends.join().unwrap();
    server.start(1, &["cat"]).unwrap();
}

/// 6 seconds.
#[test]
fn a_server_has_5_seconds_from_when_something_waits_for_it() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.send(UNKNOWN.to_vec());
    eventually("the answer", || server.unread() > 0);
    worker.takes_a_turn();
    let one = server.unread();

    // So many answers fit into a connection. With one more, the first one waits in the worker.
    let (mut full, _other) = UnixStream::pair().unwrap();
    full.set_nonblocking(true).unwrap();
    let answer = vec![0; one];
    let mut fit = 0;
    while full.write(&answer).is_ok_and(|n| n == one) {
        fit += 1;
    }
    for count in 2..=fit {
        server.send(UNKNOWN.to_vec());
        eventually("the next answer", || server.unread() == count * one);
    }
    // Not to wait for something: nothing happens for longer than the 5 seconds.
    std::thread::sleep(Duration::from_millis(5500));
    server.send(UNKNOWN.to_vec());
    worker.takes_a_turn();
    for _ in 0..=fit {
        let got = server.next();
        assert!(matches!(got, Got::Refused(_)), "{got:?}");
    }
    server.start(1, &["cat"]).unwrap();
}

#[test]
fn a_program_is_not_kept_waiting_by_many_requests() {
    const MOST_BETWEEN: usize = 3 * (64 << 10);
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    // More than goes between the answers, so there is always some.
    server.sh(1, &letters(8 << 20, 'x'));
    server.ended(1);
    server.watch(1, 0).unwrap();
    // About 3 MB of answers, far more than waits for a server in the usual case. It reads only
    // when the worker has done all of it, also the last request.
    server.send(UNKNOWN.repeat(20_000));
    let done = worker.folder.join("done");
    let script = format!(": > {}", done.display());
    let (start, size) = (start(2, &["sh", "-c", &script]), size(80, 24));
    let last = server.request(Ask::Start { start, size });
    eventually("the worker did everything", || done.exists());

    let (mut between, mut most) = (0, 0);
    loop {
        match server.next() {
            Got::Refused(refused) => between += refused.encode().unwrap().len(),
            Got::Output(_) => between = 0,
            Got::Answer(answer) if answer.id == last => break,
            Got::Over => panic!("the connection ended"),
            _ => {}
        }
        most = between.max(most);
    }
    assert!(most <= MOST_BETWEEN, "{most} bytes of answers in a row");
}

// ---- The life of a worker ----

#[test]
fn a_worker_without_a_program_ends_with_its_server() {
    let mut worker = Worker::new();
    let (mut first, _) = worker.serve();
    let (second, _) = worker.serve();
    first.until(|got| matches!(got, Got::Over).then_some(()));
    // Another one took its place, so the worker is still there.
    let (mut third, _) = worker.serve();
    drop(second);
    assert_eq!(third.start(1, &["/no/such/command"]), Err(Reason::Command));
    drop(third);
    worker.ends();
}

#[test]
fn a_worker_ends_with_its_last_program() {
    let mut worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.sh(1, "exit 3");
    server.start(2, &["cat"]).unwrap();
    assert_eq!(server.ended(1), (Exit::Code(3), 0));
    server.forget(1).unwrap();
    assert_eq!(server.forget(1), Err(Reason::NoSuchProgram));
    assert_eq!(server.forget(2), Err(Reason::Running));

    // With a program and without a server, it goes on.
    drop(server);
    let (mut server, programs) = worker.serve();
    assert_eq!(programs.len(), 1);
    server.signal(2, Target::Program, Signal::Kill).unwrap();
    assert_eq!(server.ended(2).0, Exit::Signal(9));
    server.forget(2).unwrap();
    assert!(matches!(server.next(), Got::Over));
    worker.ends();
}

/// 10 seconds.
#[test]
fn a_worker_that_no_server_wants_ends() {
    let mut worker = Worker::new();
    // Somebody who says nothing is no server.
    let mut guest = worker.connect();
    assert!(matches!(guest.next(), Got::Over));
    worker.ends();
}

#[test]
fn a_project_has_one_worker() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let kea = Command::new(env!("CARGO_BIN_EXE_kea"));
    let second = Worker::command(kea, &worker.folder).output();
    let second = second.unwrap();
    assert_eq!(second.status.code(), Some(1));
    let why = String::from_utf8(second.stderr).unwrap();
    assert!(why.contains("already has a worker"), "{why}");
    server.start(1, &["cat"]).unwrap();
    // The first one still has its socket.
    assert_eq!(worker.serve().1.len(), 1);
}

#[test]
fn the_socket_of_a_dead_worker_is_replaced_and_only_this_user_can_connect() {
    use std::os::unix::fs::PermissionsExt;
    let mut worker = Worker::new();
    worker.serve().0.start(1, &["cat"]).unwrap();
    worker.process.kill().unwrap();
    worker.process.wait().unwrap();
    assert!(worker.socket().exists());
    let kea = Command::new(env!("CARGO_BIN_EXE_kea"));
    worker.process = Worker::command(kea, &worker.folder).spawn().unwrap();
    let (_server, programs) = worker.serve();
    assert!(programs.is_empty());
    let mode = worker.socket().metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

#[test]
fn a_path_that_is_too_long_for_a_socket_is_an_error_that_says_so() {
    let worker = Worker::new();
    let long = worker.folder.join("x".repeat(120));
    std::fs::create_dir(&long).unwrap();
    let kea = Command::new(env!("CARGO_BIN_EXE_kea"));
    let output = Worker::command(kea, &long).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let why = String::from_utf8(output.stderr).unwrap();
    assert!(why.contains("too long for a socket"), "{why}");
}

// ---- Output ----

#[test]
fn watch_gives_the_state_the_cut_the_size_and_the_output_in_order() {
    const LOG: u64 = 8 << 20;
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let script = format!(
        "stty -echo; {}; read x; {}",
        letters(100, 'a'),
        letters(LOG + 800, 'b')
    );
    server.sh(1, &script);
    server.watch(1, 0).unwrap();
    while server.output().end() < 100 {}
    server.save(1, 100, "the state");
    // These are ignored: older than that one, and for a place that is not there.
    server.save(1, 50, "too old");
    server.save(1, 101, "too far");

    // A server that does not watch, so the log is cut.
    let (mut server, _) = worker.serve();
    server.type_in(1, "\n");
    assert_eq!(server.ended(1), (Exit::Code(0), LOG + 900));

    let mut watch = |from| {
        server.watch(1, from).unwrap();
        let mut all = Vec::new();
        loop {
            all.push(match server.next() {
                Got::State { at, bytes } => {
                    format!("state {at} {}", String::from_utf8(bytes).unwrap())
                }
                Got::Tell(Tell::Cut { from, to, .. }) => format!("cut {} {}", from.0, to.0),
                Got::Tell(Tell::Size { at, size, .. }) => format!("size {} {}", at.0, size.cols),
                Got::Output(output) => {
                    all.push(format!("output {}", output.at));
                    // The rest of the output of this watch.
                    let mut end = output.end();
                    while end < LOG + 900 {
                        let output = server.output();
                        assert_eq!(output.at, end);
                        end = output.end();
                    }
                    return all;
                }
                other => panic!("{other:?}"),
            });
        }
    };
    let whole = ["state 100 the state", "cut 100 900", "size 900 80"];
    assert_eq!(watch(0), [&whole[..], &["output 900"]].concat());
    assert_eq!(watch(500), ["cut 500 900", "size 900 80", "output 900"]);
    assert_eq!(watch(950), ["size 950 80", "output 950"]);
    assert_eq!(server.watch(1, LOG + 901), Err(Reason::NoSuchPlace));

    server.start_plain(2, &["echo", "plain"]).unwrap();
    server.watch(2, 0).unwrap();
    let output = server.until(|got| match got {
        Got::Output(output) => Some((output.at, output.bytes.clone())),
        Got::Tell(Tell::Size { .. }) => panic!("a plain program has no size"),
        _ => None,
    });
    assert_eq!(output, (0, b"plain\n".to_vec()));
}

#[test]
fn a_second_watch_replaces_the_first_at_once() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.sh(1, &letters(6 << 20, 'x'));
    server.watch(1, 0).unwrap();
    let mut end = 0;
    while end < 1 << 20 {
        end = server.output().end();
    }
    let program = ProgramId(1);
    let from = Place(5);
    let again = server.request(Ask::Watch {
        program,
        from,
        window: None,
    });
    // Up to the answer, the first one goes on.
    loop {
        match server.next() {
            Got::Output(output) => {
                assert_eq!(output.at, end);
                end = output.end();
            }
            Got::Answer(answer) if answer.id == again => break,
            other => panic!("{other:?}"),
        }
    }
    let got = server.next();
    assert!(
        matches!(got, Got::Tell(Tell::Size { at: Place(5), .. })),
        "{got:?}"
    );
    let mut end = 5;
    while end < 6 << 20 {
        let output = server.output();
        assert_eq!(output.at, end);
        end = output.end();
    }
}

#[test]
fn a_slow_server_gets_every_byte_before_the_end() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    // The second one leaves a process that goes on writing.
    let noisy = "trap '' HUP; (while printf y 2>/dev/null; do :; done) &";
    for (id, before) in [(1, ""), (2, noisy)] {
        let script = format!("{before} {}; exit 3", letters(3_000_000, 'x'));
        server.sh(id, &script);
        server.watch(id, 0).unwrap();
        let (mut end, mut count, mut pieces) = (0, 0, 0);
        let (exit, said) = loop {
            match server.next() {
                Got::Output(output) => {
                    assert_eq!(output.at, end);
                    end = output.end();
                    count += output.bytes.iter().filter(|b| **b == b'x').count();
                    pieces += 1;
                    if pieces < 20 {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                Got::Tell(Tell::Ended { exit, end, .. }) => break (exit, end.0),
                Got::Tell(Tell::Size { .. }) => {}
                other => panic!("{other:?}"),
            }
        };
        assert_eq!((exit, count), (Exit::Code(3), 3_000_000));
        assert!(said <= end, "`ended` came before its output");
        server.signal(id, Target::Session, Signal::Kill).unwrap();
    }
}

/// Python: writes until the worker does not read any more, notes how much that was in the first
/// file, and ends with 3. The last of it is then still in the system. With a second file, it waits
/// for that first.
const FILL: &str = "
import os, sys, time
while sys.argv[2:] and not os.path.exists(sys.argv[2]): time.sleep(0.01)
os.set_blocking(1, False)
count, last = 0, time.monotonic()
while time.monotonic() < last + 0.3:
    try: count, last = count + os.write(1, b'x' * 1000), time.monotonic()
    except BlockingIOError: time.sleep(0.001)
with open(sys.argv[1] + '-', 'w') as file: file.write(str(count))
os.rename(sys.argv[1] + '-', sys.argv[1])
os._exit(3)
";

/// 5 seconds. macOS drops what nobody read for 0.6 seconds after the last process closed the
/// terminal.
#[test]
fn a_program_that_ends_while_it_is_held_loses_nothing() {
    for plain in [false, true] {
        let worker = Worker::new();
        let (mut server, _) = worker.serve();
        let done = worker.folder.join("done");
        let command = ["python3", "-c", FILL, done.to_str().unwrap()];
        match plain {
            true => server.start_plain(1, &command).unwrap(),
            false => server.start(1, &command).unwrap(),
        };
        // This server takes nothing.
        let (program, from) = (ProgramId(1), Place(0));
        server.request(Ask::Watch {
            program,
            from,
            window: None,
        });
        eventually("it wrote all", || done.exists());
        // Not to wait for something: this is how long nobody reads.
        std::thread::sleep(Duration::from_secs(2));
        let written: u64 = std::fs::read_to_string(done).unwrap().parse().unwrap();

        let (mut server, programs) = worker.serve();
        assert!(programs[0].end.0 < written, "it was not held");
        assert_eq!(server.ended(1), (Exit::Code(3), written), "plain: {plain}");
    }
}

/// On macOS, a program that ends waits until its output is read, and `Ctrl+S` holds that.
#[test]
fn a_program_that_ends_while_its_terminal_is_paused_can_be_killed() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    // With `ixany`, as on macOS, the line would end the pause.
    server.sh(1, "stty -ixany; printf up; read line; printf words");
    server.watch(1, 0).unwrap();
    server.read_until(1, "up");
    // The system pauses the terminal some time after it got `Ctrl+S`, but before it gives out the
    // line behind it.
    server.type_in(1, "\x13\n");
    worker.takes_a_turn();
    // Not to wait for something: on Linux it does not end by itself, and on macOS nobody sees it.
    std::thread::sleep(Duration::from_millis(500));
    let (_, programs) = worker.serve();
    assert_eq!(
        programs[0].state,
        ProgramState::Running,
        "it was not paused"
    );
    let (mut server, _) = worker.serve();
    server.signal(1, Target::Session, Signal::Kill).unwrap();
    server.ended(1);
}

/// 5 seconds.
#[test]
fn a_server_that_takes_nothing_is_closed_and_the_program_goes_on() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let path = |name: &str| worker.folder.join(name);
    let (go, done) = (path("go"), path("done"));
    let script = format!(
        "until [ -e {} ]; do sleep 0.01; done; {}; : > {}; cat",
        go.display(),
        letters(4 << 20, 'x'),
        done.display()
    );
    server.sh(1, &script);
    // First the watch: what nobody watches does not wait.
    server.watch(1, 0).unwrap();
    let began = Instant::now();
    std::fs::write(go, "").unwrap();
    eventually("the program goes on", || done.exists());
    let took = began.elapsed();
    assert!(took > Duration::from_secs(4), "it waited only {took:?}");
    std::fs::remove_file(done).unwrap();
    server.until(|got| matches!(got, Got::Over).then_some(()));

    // The last of it can still be in the terminal.
    eventually("nothing is lost", || {
        let programs;
        (server, programs) = worker.serve();
        assert_eq!(programs[0].state, ProgramState::Running);
        programs[0].end.0 == 4 << 20
    });
    server.watch(1, 0).unwrap();
    assert_eq!(server.output().at, 0);
}

/// The output of a program that has the only flood, until its window is closed.
fn fill_window(server: &mut Server, program: u64, from: u64) -> u64 {
    let mut end = from;
    while end < from + WINDOW {
        let output = server.output_at(end, from);
        assert_eq!(output.program.0, program);
        end = output.end();
    }
    end
}

#[test]
fn a_closed_window_holds_only_its_own_program() {
    let worker = Worker::alone();
    let (mut server, _) = worker.serve();
    server.sh(2, "stty -echo; echo ready; exec cat");
    server.watch(2, 0).unwrap();
    server.read_until(2, "ready\r\n");
    server.sh(1, "exec yes");
    server.watch_with_window(1, 0);
    let end = fill_window(&mut server, 1, 0);

    // Nothing more of it comes, also when the server says that it took what it never got. And
    // everything else goes on.
    server.taken(1, end + 100);
    server.type_in(2, "quiet\n");
    let mut echo = Vec::new();
    // The end of the line can come by itself.
    while echo.len() < b"quiet\r\n".len() {
        let output = server.output();
        assert_eq!(output.program.0, 2);
        echo.extend_from_slice(&output.bytes);
    }
    assert_eq!(echo, b"quiet\r\n");
    server.resize(1, size(100, 30)).unwrap();
    assert!(server.inspect(1).0.is_some());
    server.sh(3, "exit 3");
    assert_eq!(server.ended(3).0, Exit::Code(3));

    // It goes on where it was, as far as the server says that it is.
    let mut at = end;
    for taken in [100, end / 2, end] {
        server.taken(1, taken);
        while at < taken + WINDOW {
            at = server.output_at(at, taken).end();
        }
    }
    // Its end comes when the server has all its output.
    server.signal(1, Target::Session, Signal::Kill).unwrap();
    let (exit, end) = loop {
        server.taken(1, at);
        match server.next() {
            Got::Output(output) => {
                assert_eq!(output.at, at);
                at = output.end();
            }
            Got::Tell(Tell::Ended { exit, end, .. }) => break (exit, end.0),
            _ => {}
        }
    };
    assert_eq!((exit, end), (Exit::Signal(9), at));
}

/// 5 seconds. A server that has a bug must not stop a program for ever.
#[test]
fn a_window_that_nobody_opens_ends_in_a_cut() {
    let worker = Worker::alone();
    let (mut server, _) = worker.serve();
    let done = worker.folder.join("done");
    let script = format!("{}; : > {}; cat", letters(12 << 20, 'x'), done.display());
    server.sh(1, &script);
    server.watch_with_window(1, 0);
    let began = Instant::now();
    let end = fill_window(&mut server, 1, 0);
    eventually("the program goes on", || done.exists());
    let took = began.elapsed();
    assert!(took > Duration::from_secs(4), "it waited only {took:?}");

    // It is the same connection, and it hears what is missing.
    server.taken(1, end);
    let to = server.until(|got| match got {
        Got::Tell(Tell::Cut { from, to, .. }) => {
            assert_eq!(from.0, end);
            Some(to.0)
        }
        Got::Output(_) => panic!("output after a gap"),
        _ => None,
    });
    assert!(to > 3 << 20, "{to}");
    server.taken(1, to);
    server.output_at(to, to);
}

/// Each second it says for one program that it took one byte more, and asks for the other one again,
/// with a window of one byte. Neither starts the 5 seconds again.
#[test]
fn a_server_that_takes_nearly_nothing_stops_no_program() {
    let worker = Worker::alone();
    let (mut server, _) = worker.serve();
    let done = [1, 2].map(|id| worker.folder.join(format!("done{id}")));
    let [_, end] = [1, 2].map(|id| {
        let done = done[id as usize - 1].display();
        server.sh(id, &format!("{}; : > {done}; cat", letters(12 << 20, 'x')));
        server.watch_with_window(id, 0);
        fill_window(&mut server, id, 0)
    });
    let began = Instant::now();
    for taken in 1.. {
        let waits: Vec<_> = done.iter().filter(|done| !done.exists()).collect();
        if waits.is_empty() {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(15), "{waits:?}");
        server.taken(1, taken);
        let ask = Ask::Watch {
            program: ProgramId(2),
            from: Place(end),
            window: NonZeroU64::new(1),
        };
        server.ask(ask).unwrap();
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The worker remembers an answer also while the window of the program is closed, or the next
/// server would answer the same question again.
#[test]
fn an_answer_counts_beside_a_closed_window() {
    let worker = Worker::alone();
    let (mut server, _) = worker.serve();
    server.sh(1, "stty -echo; exec yes");
    server.watch_with_window(1, 0);
    let end = fill_window(&mut server, 1, 0);
    server.answer(1, end, "\x1b[1;1R");
    // The answer to a question behind it: the worker has handled it, with the window closed.
    server.inspect(1);
    let (_, programs) = worker.serve();
    assert_eq!(answered(&programs[0]), end);
}

#[test]
fn programs_take_turns() {
    const LONG: u64 = 4 << 20;
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    for id in 0..3 {
        server.sh(id, &letters(LONG, 'x'));
    }
    for id in 0..3 {
        server.ended(id);
    }
    // All at once. One that is watched before the others can still get ahead of them.
    let watch = |id| {
        let (program, from) = (ProgramId(id), Place(0));
        let ask = Ask::Watch {
            program,
            from,
            window: None,
        };
        Request { id: 1000 + id, ask }.encode().unwrap()
    };
    server.send((0..3).flat_map(watch).collect());
    // Each has more to say than there is room for. When the first is done, the others are not far.
    let (mut ends, mut ahead) = ([0; 3], 0);
    while ends.iter().all(|end| *end < LONG) {
        match server.next() {
            Got::Output(output) => ends[output.program.0 as usize] = output.end(),
            Got::Answer(answer) if answer.id == 1002 => ahead = ends.into_iter().max().unwrap(),
            Got::Over => panic!("the connection ended"),
            _ => {}
        }
    }
    let share = (LONG - ahead) / 2;
    assert!(ends.iter().all(|end| *end >= share), "{ends:?}, {ahead}");
}

// ---- The time of output ----

#[test]
fn output_of_different_times_is_not_in_one_frame() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let path = |name: &str| worker.folder.join(name);
    let wait = |name| format!("until [ -e {} ]; do sleep 0.01; done", path(name).display());
    let script = format!("printf a; {}; printf b; {}; printf c", wait("b"), wait("c"));
    server.sh(1, &script);
    server.watch(1, 0).unwrap();
    for (before, next) in [("a", "b"), ("b", "c")] {
        server.read_until(1, before);
        // Not to wait for something: the worker has it, and the next one comes this much later.
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(path(next), "").unwrap();
    }
    server.ended(1);
    server.watch(1, 0).unwrap();
    let frames = [(); 3].map(|()| server.output());
    let bytes = frames.each_ref().map(|output| &output.bytes[..]);
    assert_eq!(bytes, [b"a", b"b", b"c"]);
    assert!(frames[0].time.0 + 250 <= frames[1].time.0);
    assert!(frames[1].time.0 + 250 <= frames[2].time.0);
}

/// A server does not answer a question that is older than 1 second. So the first one after a lot of
/// output must not look old.
#[test]
fn new_output_after_a_program_was_held_has_a_new_time() {
    const MUCH: usize = 3_000_000;
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let then = "
import sys
print(end='x' * 3000000, flush=True)
sys.stdin.readline()
print(f'{now()};', flush=True)
time.sleep(1000)
";
    // Without echo, so that the time is the first output after the pause.
    let script = "stty -echo; exec python3 -c \"$0\"";
    let command = ["sh", "-c", script, &[CLOCK, then].concat()];
    server.start(1, &command).unwrap();
    eventually("all of it is in the log", || {
        let programs;
        (server, programs) = worker.serve();
        programs[0].end.0 >= MUCH as u64
    });
    // More than a connection holds, so the worker is behind when the turn is over.
    let (program, from) = (ProgramId(1), Place(0));
    server.request(Ask::Watch {
        program,
        from,
        window: None,
    });
    worker.takes_a_turn();
    while server.output().end() < MUCH as u64 {}
    // Not to wait for something: the program is quiet.
    std::thread::sleep(Duration::from_secs(1));
    server.type_in(1, "\n");
    let output = server.output();
    let written = String::from_utf8(output.bytes).unwrap();
    let written: u64 = written.split(';').next().unwrap().parse().unwrap();
    let said = output.time.0;
    assert!(
        said + 250 >= written,
        "written at {written}, and said {said}"
    );
}

/// 4 seconds.
#[test]
fn output_that_waited_for_the_server_has_its_old_time() {
    // Writes the time on the protocol's clock, again and again, whenever the terminal has room.
    const STAMPS: &str = "
import os
os.set_blocking(1, False)
stamp = lambda: b'%063d;' % now()
rest = stamp()
while True:
    try: rest = rest[os.write(1, rest):] or stamp()
    except BlockingIOError:
        time.sleep(0.001)
        if len(rest) == 64: rest = stamp()
";
    let worker = Worker::alone();
    let (mut server, _) = worker.serve();
    let asked = worker.folder.join("asked");
    let ask = format!("printf '?'; : > '{}'; cat", asked.display());
    server.sh(1, &ask);
    // Else a busy computer can start the first program seconds after the second.
    eventually("the question", || asked.exists());
    let stamps = [CLOCK, STAMPS].concat();
    server.start(2, &["python3", "-c", &stamps]).unwrap();
    for id in [1, 2] {
        server.watch(id, 0).unwrap();
    }
    // Not to wait for something: this is the server that stands still.
    std::thread::sleep(Duration::from_secs(4));

    // Until something comes that is written after the pause.
    let (mut question, mut first, mut record) = (None, None, Vec::new());
    let mut time_of_record = 0;
    let last = loop {
        let Output {
            program,
            time,
            bytes,
            ..
        } = server.output();
        if program == ProgramId(1) {
            if bytes.contains(&b'?') {
                question = Some(time.0);
            }
            continue;
        }
        for byte in bytes {
            if record.is_empty() {
                time_of_record = time.0;
            }
            record.push(byte);
            if record.len() == 64 {
                let stamp = std::str::from_utf8(&record[..63]).unwrap();
                let stamp: u64 = stamp.parse().unwrap();
                record.clear();
                // A server does not answer what is older than 1 second. So nothing may look that
                // much newer than it is.
                let newer = time_of_record.saturating_sub(stamp);
                assert!(
                    newer < 1000,
                    "written at {stamp}, and said {time_of_record}"
                );
                first.get_or_insert(stamp);
                time_of_record = stamp;
            }
        }
        if first.is_some_and(|first| time_of_record > first + 3500) {
            break time_of_record;
        }
    };
    let question = question.expect("the question came first");
    assert!(question + 3000 < last, "{question} {last}");

    // A new server gets it from the log, with the same time.
    let (mut server, _) = worker.serve();
    server.watch(1, 0).unwrap();
    loop {
        let output = server.output();
        if output.bytes.contains(&b'?') {
            assert_eq!(output.time.0, question);
            break;
        }
    }
}

// ---- Input and size ----

/// Types a line, and reads until the shell said all of this in this order, and then waits at its
/// prompt again.
fn at_the_prompt(server: &mut Server, line: &str, wanted: &[&str]) -> String {
    server.type_in(1, &format!("{line}\n"));
    let mut all = String::new();
    loop {
        // A prompt before that can be the old one, drawn again for a new size.
        let mut rest = wanted.iter().chain(&["ready> "]);
        let found = rest.try_fold(&all[..], |rest, next| Some(rest.split_once(next)?.1));
        if found.is_some() {
            return all;
        }
        let output = server.output();
        all += &String::from_utf8_lossy(&output.bytes);
    }
}

#[test]
fn a_shell_can_be_typed_into_and_gets_its_size() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.start(1, SHELL).unwrap();
    server.watch(1, 0).unwrap();
    server.read_until(1, "ready> ");
    // Without a pipe: the bash of macOS can say something of its own in the middle of one.
    let line = "echo $((40+2)); stty size; stty -a";
    let said = at_the_prompt(&mut server, line, &["42\r\n", "24 80\r\n", "iutf8"]);
    assert!(!said.contains("-iutf8"), "{said}");

    // Only while the shell waits at its prompt. Before it shows one, bash reads the size and writes
    // it back, and a new size that comes in between is lost.
    server.resize(1, size(100, 30)).unwrap();
    let told = server.until(|got| match got {
        Got::Tell(Tell::Size { size, .. }) => Some(*size),
        _ => None,
    });
    assert_eq!(told, size(100, 30));
    at_the_prompt(&mut server, "stty size", &["30 100\r\n"]);

    // 300 * 300 pixels are more than the 16 bits that the system has for them.
    let wide = Size {
        cell_width: 300,
        ..size(300, 10)
    };
    server.resize(1, wide).unwrap();
    let ask = "import fcntl,struct;print(struct.unpack('4H',fcntl.ioctl(0,__import__('termios').TIOCGWINSZ,b'0'*8)))";
    server.type_in(1, &format!("python3 -c \"{ask}\"\n"));
    server.read_until(1, "(10, 300, 65535, 200)");
}

#[test]
fn a_new_size_comes_after_what_was_written_for_the_old_one() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let path = |name: &str| worker.folder.join(name);
    let (go, done) = (path("go"), path("done"));
    let script = format!(
        "until [ -e {} ]; do sleep 0.01; done; printf old; : > {}; cat",
        go.display(),
        done.display()
    );
    server.sh(1, &script);
    server.watch(1, 0).unwrap();
    // The output and the request are both there when the worker looks.
    kill("-STOP", worker.process.id());
    std::fs::write(go, "").unwrap();
    eventually("the output is written", || done.exists());
    let (program, wide) = (ProgramId(1), size(100, 30));
    server.request(Ask::Resize {
        program,
        size: wide,
    });
    kill("-CONT", worker.process.id());
    let place = server.until(|got| match got {
        Got::Tell(Tell::Size { at, size, .. }) if *size == wide => Some(at.0),
        _ => None,
    });
    assert_eq!(place, 3);
}

#[test]
fn of_two_sizes_at_one_place_only_the_last_counts() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.sh(1, "stty -echo; printf a; read x; printf b; cat");
    server.watch(1, 0).unwrap();
    server.read_until(1, "a");
    server.resize(1, size(100, 30)).unwrap();
    server.resize(1, size(120, 40)).unwrap();
    server.type_in(1, "\n");
    server.read_until(1, "b");
    let (mut server, programs) = worker.serve();
    assert!(matches!(programs[0].kind, Kind::Terminal { size: now, .. } if now == size(120, 40)));
    server.watch(1, 0).unwrap();
    let got = [(); 4].map(|()| match server.next() {
        Got::Tell(Tell::Size { at, size, .. }) => format!("size {} {}", at.0, size.cols),
        Got::Output(output) => format!("output {} {}", output.at, output.bytes.len()),
        other => panic!("{other:?}"),
    });
    assert_eq!(got, ["size 0 80", "output 0 1", "size 1 120", "output 1 1"]);
}

/// How much input for this program was dropped, and why.
fn dropped(server: &mut Server, wanted: u64) -> (u64, Reason) {
    server.until(|got| match got {
        Got::Tell(Tell::InputDropped {
            program,
            bytes,
            reason,
        }) if program.0 == wanted => Some((*bytes, *reason)),
        _ => None,
    })
}

#[test]
fn input_for_a_program_that_left_its_terminal_waits_until_it_comes_back() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let path = |name: &str| worker.folder.join(name);
    let (left, go) = (path("left"), path("go"));
    let script = format!(
        "exec </dev/null >/dev/null 2>&1; : > {}; until [ -e {} ]; do sleep 0.01; done; \
         read x </dev/tty; echo \"got $x\" >/dev/tty; sleep 1000",
        left.display(),
        go.display()
    );
    server.sh(1, &script);
    server.watch(1, 0).unwrap();
    eventually("it left its terminal", || left.exists());
    server.type_in(1, "abc\n");
    worker.takes_a_turn();
    std::fs::write(go, "").unwrap();
    server.read_until(1, "got abc");
    server.signal(1, Target::Session, Signal::Kill).unwrap();
}

#[test]
fn input_that_cannot_reach_the_program_is_dropped_whole() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.sh(1, "stty -echo; printf hi; cat");
    server.watch(1, 0).unwrap();
    server.read_until(1, "hi");
    server.answer(1, 3, "bad\n");
    assert_eq!(dropped(&mut server, 1), (4, Reason::NoSuchPlace));
    server.type_in(9, "x");
    assert_eq!(dropped(&mut server, 9), (1, Reason::NoSuchProgram));
    server.type_in(1, "good\n");
    assert_eq!(server.read_until(1, "good\r\n"), "good\r\n");
    drop(server);
    let (mut server, programs) = worker.serve();
    assert_eq!(answered(&programs[0]), 0);
    server.answer(1, 2, "");
    drop(server);
    let (mut server, programs) = worker.serve();
    assert_eq!(answered(&programs[0]), 2);

    // It never reads.
    server.sh(2, "stty raw; printf up; sleep 1000");
    server.watch(2, 0).unwrap();
    server.read_until(2, "up");
    let much = "x".repeat(1 << 20);
    for _ in 0..4 {
        server.type_in(2, &much);
    }
    assert_eq!(dropped(&mut server, 2), (1 << 20, Reason::InputFull));

    server.start_plain(3, &["sleep", "1000"]).unwrap();
    server.type_in(3, "x");
    assert_eq!(dropped(&mut server, 3), (1, Reason::NoTerminal));
    assert_eq!(server.resize(3, size(9, 9)), Err(Reason::NoTerminal));
    let int = server.signal(3, Target::Foreground, Signal::Int);
    assert_eq!(int, Err(Reason::NoTerminal));

    server.sh(4, "true");
    server.ended(4);
    server.type_in(4, "x");
    assert_eq!(dropped(&mut server, 4), (1, Reason::Ended));
    assert_eq!(server.resize(4, size(9, 9)), Err(Reason::Ended));
    for id in [2, 3] {
        server.signal(id, Target::Session, Signal::Kill).unwrap();
    }
}

// ---- Starting ----

#[test]
fn a_start_that_does_not_work_says_why() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let mut with = |change: &dyn Fn(&mut kea_protocol::worker::Start)| {
        let mut start = start(1, &["cat"]);
        change(&mut start);
        let size = size(80, 24);
        server.ask(Ask::Start { start, size }).map(|_| ())
    };
    let text = |text: &str| Text::Utf8(text.into());
    assert_eq!(with(&|s| s.folder = text("/no/such")), Err(Reason::Folder));
    assert_eq!(
        with(&|s| s.folder = text("tmp")),
        Err(Reason::InvalidParams)
    );
    assert_eq!(with(&|s| s.command = text("no-such")), Err(Reason::Command));
    assert_eq!(with(&|s| s.command = text("/")), Err(Reason::Command));
    // The `PATH` that counts is the one in `env`.
    let nowhere = Environment(vec![(text("PATH"), text("/no/such"))]);
    assert_eq!(with(&|s| s.env = nowhere.clone()), Err(Reason::Command));
    let long = "x".repeat(3 << 20);
    assert_eq!(with(&|s| s.args = vec![text(&long)]), Err(Reason::System));
    assert_eq!(with(&|_| {}), Ok(()));
    assert_eq!(with(&|_| {}), Err(Reason::IdInUse));
}

#[test]
fn a_program_gets_its_environment_and_usual_signals_and_nothing_else() {
    // A server that was started with `nohup`.
    let worker = Worker::with(kea_after("trap '' HUP"));
    let (mut server, _) = worker.serve();
    let mut start = start(1, &["/usr/bin/env"]);
    start.env = Environment(vec![(Text::Utf8("A".into()), Text::Utf8("b c".into()))]);
    server.ask(Ask::StartPlain { start }).unwrap();
    server.watch(1, 0).unwrap();
    assert_eq!(server.read_until(1, "\n"), "A=b c\n");
    assert_eq!(server.ended(1), (Exit::Code(0), 6));

    server.start(2, &["sleep", "1000"]).unwrap();
    server.signal(2, Target::Program, Signal::Hup).unwrap();
    assert_eq!(server.ended(2).0, Exit::Signal(1));
}

#[test]
fn a_program_gets_no_file_of_the_worker() {
    // Also none that the worker got from whoever started it.
    let worker = Worker::with(kea_after("exec 9</dev/null"));
    let (mut server, _) = worker.serve();
    server.start(1, &["cat"]).unwrap();
    server.start_plain(2, &["true"]).unwrap();
    let _guest = worker.connect();
    new_programs_get_no_file(&mut server, 3, 4);
    update::good(server);
    new_programs_get_no_file(&mut worker.serve().0, 5, 6);
}

/// Starts two that say what they have open: one in a terminal, and one without.
fn new_programs_get_no_file(server: &mut Server, terminal: u64, plain: u64) {
    // Asks for each number, so that no folder has to be open to list them.
    let list = "
import fcntl
def is_open(fd):
    try: return fcntl.fcntl(fd, fcntl.F_GETFD) >= 0
    except OSError: return False
print([fd for fd in range(1024) if is_open(fd)])
";
    let list = ["python3", "-c", list];
    server.start(terminal, &list).unwrap();
    server.start_plain(plain, &list).unwrap();
    for id in [terminal, plain] {
        server.watch(id, 0).unwrap();
        let files = server.read_until(id, "]");
        assert_eq!(files.trim_end(), "[0, 1, 2]");
    }
}

#[test]
fn a_worker_uses_what_the_system_allows_and_its_programs_get_what_is_usual() {
    let worker = Worker::with(kea_after("ulimit -Sn 40"));
    let (mut server, _) = worker.serve();
    for id in 1..=50 {
        server.start(id, &["cat"]).unwrap();
    }
    let limit = |server: &mut Server, id| {
        server.start_plain(id, &["sh", "-c", "ulimit -n"]).unwrap();
        server.watch(id, 0).unwrap();
        server.read_until(id, "\n")
    };
    assert_eq!(limit(&mut server, 51), "40\n");
    update::good(server);
    assert_eq!(limit(&mut worker.serve().0, 52), "40\n");
}

#[test]
fn too_many_programs_are_refused_and_the_others_go_on() {
    let worker = Worker::with(kea_after("ulimit -n 40"));
    let (mut server, _) = worker.serve();
    let mut count = 0;
    let refused = loop {
        match server.start(count, &["cat"]) {
            Ok(_) => count += 1,
            Err(reason) => break reason,
        }
        assert!(count < 40);
    };
    assert_eq!(refused, Reason::System);
    assert!(server.why.contains("too many programs"), "{}", server.why);
    let (mut server, programs) = worker.serve();
    assert_eq!(programs.len() as u64, count);
    server.signal(0, Target::Program, Signal::Kill).unwrap();
    server.ended(0);
    server.forget(0).unwrap();
    server.start(count, &["cat"]).unwrap();
}

#[test]
fn nothing_secret_is_in_an_error_or_printed() {
    const SECRET: &str = "hunter2";
    let mut kea = Command::new(env!("CARGO_BIN_EXE_kea"));
    kea.stderr(Stdio::piped());
    let mut worker = Worker::with(kea);
    let (mut server, _) = worker.serve();
    let text = |text: &str| Text::Utf8(text.into());
    let mut said = String::new();
    let long = "x".repeat(3 << 20);
    for (command, folder, arg) in [
        ("no-such", "/", ""),
        ("cat", "/no/such", ""),
        ("cat", "not/absolute", ""),
        ("cat", "/", &long[..]),
        ("cat", "/", ""),
    ] {
        let mut start = start(1, &[command, SECRET, arg]);
        start.folder = text(folder);
        start.env.0.push((text("TOKEN"), text(SECRET)));
        let size = size(80, 24);
        if server.ask(Ask::Start { start, size }).is_err() {
            said += &server.why;
        }
    }
    let json = r#"{"jsonrpc":"2.0","id":99,"method":"start_plain","params":{"env":"hunter2"}}"#;
    let len = (json.len() as u32 + 1).to_be_bytes();
    server.send([&len[..], &[2], json.as_bytes()].concat());
    said += &server.until(|got| match got {
        Got::Refused(refused) => Some(refused.why.clone()),
        _ => None,
    });
    server.type_in(1, SECRET);
    server.type_in(9, SECRET);
    dropped(&mut server, 9);

    worker.process.kill().unwrap();
    let mut printed = String::new();
    let stderr = worker.process.stderr.as_mut().unwrap();
    stderr.read_to_string(&mut printed).unwrap();
    assert!(!said.is_empty() && !said.contains(SECRET), "{said}");
    assert_eq!(printed, "");
}

#[test]
fn a_program_that_left_its_terminal_lives_and_can_come_back() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.sh(
        1,
        "exec </dev/null >/dev/null 2>&1; sleep 0.3; echo password: >/dev/tty; sleep 1000",
    );
    server.watch(1, 0).unwrap();
    server.read_until(1, "password:");
    server.signal(1, Target::Session, Signal::Kill).unwrap();
}

// ---- Processes and signals ----

#[test]
fn inspect_shows_what_a_shell_has_running() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let mut shell = |id: u64, line: &str| {
        let pid = server.start(id, SHELL).unwrap();
        server.watch(id, 0).unwrap();
        server.read_until(id, "ready> ");
        server.type_in(id, line);
        let mut seen = (None, Vec::new());
        eventually("the shell runs it", || {
            seen = server.inspect(id);
            line.is_empty() || seen.1.iter().any(|(_, name)| name == "sleep")
        });
        // Back at the prompt, after a job in the background.
        if line.ends_with("&\n") {
            eventually("the shell is in front", || {
                seen = server.inspect(id);
                seen.0 == Some(pid)
            });
        }
        let names: Vec<_> = seen.1.iter().map(|(_, name)| name.clone()).collect();
        server.signal(id, Target::Session, Signal::Kill).unwrap();
        (seen.0 == Some(pid), names)
    };
    let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    assert_eq!(shell(1, ""), (true, names(&["bash"])));
    let (in_front, mut both) = shell(2, "sleep 1000\n");
    both.sort();
    assert_eq!((in_front, both), (false, names(&["bash", "sleep"])));
    let (in_front, mut both) = shell(3, "sleep 1000 &\n");
    both.sort();
    assert_eq!((in_front, both), (true, names(&["bash", "sleep"])));
    assert_eq!(shell(4, "exec sleep 1000\n"), (true, names(&["sleep"])));

    let plain = server.start_plain(5, &["sleep", "1000"]).unwrap();
    assert_eq!(server.inspect(5), (None, vec![(plain, "sleep".into())]));
    server.signal(5, Target::Program, Signal::Kill).unwrap();
}

#[test]
fn a_signal_reaches_its_target() {
    // Its name too: before its `exec`, it is still the shell, which ignores some signals.
    fn sleep_is_in_front(server: &mut Server) {
        eventually("sleep is in front", || {
            let (foreground, all) = server.inspect(1);
            (all.iter()).any(|(pid, name)| Some(*pid) == foreground && name == "sleep")
        });
    }
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let pid = server.start(1, SHELL).unwrap();
    server.watch(1, 0).unwrap();
    server.read_until(1, "ready> ");
    server.type_in(1, "sleep 1000\n");
    sleep_is_in_front(&mut server);
    server.signal(1, Target::Foreground, Signal::Int).unwrap();
    server.read_until(1, "ready> ");

    // A stopped job acts on `hup` only once it goes on.
    server.type_in(1, "sleep 1000\n");
    sleep_is_in_front(&mut server);
    server.type_in(1, "\x1a");
    server.read_until(1, "Stopped");
    eventually("the shell is in front", || server.inspect(1).0 == Some(pid));
    server.signal(1, Target::Session, Signal::Hup).unwrap();
    server.signal(1, Target::Session, Signal::Cont).unwrap();
    server.ended(1);
    eventually("nothing is left", || server.inspect(1).1.is_empty());

    // Only the program itself.
    server.sh(2, "sleep 1000 & exec sleep 1001");
    eventually("both run", || {
        let names = server.inspect(2).1;
        names.len() == 2 && names.iter().all(|(_, name)| name == "sleep")
    });
    server.signal(2, Target::Program, Signal::Kill).unwrap();
    assert_eq!(server.ended(2).0, Exit::Signal(9));
    server.signal(2, Target::Session, Signal::Kill).unwrap();
}

#[test]
fn a_group_in_front_whose_processes_are_gone_gets_no_signal() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    // Puts a child in front, and does not come back to the front when that ended. Its number is
    // free then, and could go to any process of the user.
    let script = "
import os, time
child = os.fork()
if child == 0:
    time.sleep(1000)
os.setpgid(child, child)
os.tcsetpgrp(0, child)
print('in front', flush=True)
while not os.path.exists(os.environ['GO']): time.sleep(0.01)
os.kill(child, 9)
os.waitpid(child, 0)
print('gone', flush=True)
time.sleep(1000)
";
    let go = worker.folder.join("go");
    let mut start = start(1, &["python3", "-c", script]);
    let text = |text: &str| Text::Utf8(text.into());
    (start.env.0).push((text("GO"), text(go.to_str().unwrap())));
    let size = size(80, 24);
    server.ask(Ask::Start { start, size }).unwrap();
    server.watch(1, 0).unwrap();
    server.read_until(1, "in front");
    let (foreground, all) = server.inspect(1);
    assert!(all.iter().any(|(pid, _)| Some(*pid) == foreground));

    std::fs::write(go, "").unwrap();
    server.read_until(1, "gone");
    let (foreground, all) = server.inspect(1);
    assert_eq!((foreground, all.len()), (None, 1));
    // That it reaches nobody cannot be seen here: no test can choose the number of a stranger.
    server.signal(1, Target::Foreground, Signal::Kill).unwrap();
    assert_eq!(server.inspect(1).1.len(), 1);
}

/// Ends a program as a server does, by "Ending a program" in `docs/protocol.md`.
#[test]
fn a_signal_to_the_session_also_reaches_what_starts_meanwhile() {
    // Starts one process after the other, until the signal ends it. Some of them start while the
    // worker lists the processes, and on macOS one can even come after that. They end by
    // themselves too, for a test that fails.
    let script = "
import os, time
for count in range(300):
    if os.fork() == 0:
        time.sleep(60)
        os._exit(0)
    if count == 0: print('up', flush=True)
time.sleep(60)
";
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    // So that the worker goes on after each `forget`.
    server.start(0, &["cat"]).unwrap();
    // Not only once, because often nothing starts at the wrong moment. Without a terminal: when
    // that closes, the system itself ends what is left.
    let mut missed = 0;
    for id in 1..=20 {
        server.start_plain(id, &["python3", "-c", script]).unwrap();
        server.watch(id, 0).unwrap();
        server.read_until(id, "up");
        server.signal(id, Target::Session, Signal::Kill).unwrap();
        // Not to wait for something: what got the signal is gone by then.
        std::thread::sleep(Duration::from_millis(50));
        missed += u32::from(!server.inspect(id).1.is_empty());

        let nothing_left = (0..40).any(|round| {
            if round > 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            server.signal(id, Target::Session, Signal::Kill).unwrap();
            server.inspect(id).1.is_empty()
        });
        assert!(nothing_left, "{:?}", server.inspect(id));
        server.ended(id);
        server.forget(id).unwrap();
    }
    // One `kill` misses none on Linux, and on macOS about 1 of 20. From a worker that does not look
    // again, it misses nearly all.
    assert!(missed < 15, "one signal was not enough for {missed} of 20");
}

#[test]
fn an_end_is_told_once() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.sh(1, "exit 3");
    server.start_plain(2, &["true"]).unwrap();
    for id in [1, 2] {
        server.ended(id);
    }
    for _ in 0..2 {
        assert_eq!(server.resize(1, size(9, 9)), Err(Reason::Ended));
        assert_eq!(server.resize(2, size(9, 9)), Err(Reason::NoTerminal));
    }
    // What the last request caused comes before this answer.
    server.inspect(1);
    let again = server.kept();
    assert!(again.is_empty(), "{again:?}");
}

/// On the Mac, this shows if `getsid` works for the others when the shell has ended.
#[test]
fn what_an_ended_program_left_can_be_seen_and_ended() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    // So that the worker goes on after the `forget`.
    server.start(1, &["cat"]).unwrap();
    let pid = server.sh(2, "trap '' HUP; sleep 1000 & exit 0");
    assert_eq!(server.ended(2).0, Exit::Code(0));

    server.signal(2, Target::Session, Signal::Hup).unwrap();
    // Before its `exec`, it still has the name of the shell.
    eventually("only sleep is left", || {
        let (foreground, left) = server.inspect(2);
        assert_eq!((foreground, left.len()), (None, 1), "{left:?}");
        left[0].1 == "sleep"
    });
    for to in [Target::Foreground, Target::Program] {
        assert_eq!(server.signal(2, to, Signal::Kill), Err(Reason::Ended));
    }
    server.signal(2, Target::Session, Signal::Kill).unwrap();
    eventually("it is gone", || server.inspect(2).1.is_empty());

    assert!(kill("-0", pid), "the ID is still taken");
    server.forget(2).unwrap();
    assert!(!kill("-0", pid), "the ID is free");
}
