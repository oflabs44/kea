//! Drives the real `kea worker` from outside, through its socket, as a server does.
//!
//! No test waits for a time that should be long enough: each waits for a message, or for something
//! that it can see. Those that need real time need it for a rule of the protocol, in seconds.

mod client;

use std::process::Command;
use std::time::{Duration, Instant};

use client::{Got, MACHINE, Output, Server, Worker, eventually, hello, kill, size, start};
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
    // Until the worker can do it. Nothing changed, and the connection goes on.
    let binary = Text::Utf8("/bin/true".into());
    for _ in 0..2 {
        let binary = binary.clone();
        let answer = server.ask(Ask::Become { binary });
        assert_eq!(answer, Err(Reason::Rehearsal));
    }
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
    let second = Worker::command(kea, &worker.folder, "second").output();
    let second = second.unwrap();
    assert_eq!(second.status.code(), Some(1));
    let why = String::from_utf8(second.stderr).unwrap();
    assert!(why.contains("already has a worker"), "{why}");
    assert!(!worker.folder.join("second").exists());
    server.start(1, &["cat"]).unwrap();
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
    worker.process = Worker::command(kea, &worker.folder, "socket")
        .spawn()
        .unwrap();
    let (_server, programs) = worker.serve();
    assert!(programs.is_empty());
    let mode = worker.socket().metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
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
    let again = server.request(Ask::Watch { program, from });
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

/// 5 seconds.
#[test]
fn a_server_that_takes_nothing_is_closed_and_the_program_goes_on() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let done = worker.folder.join("done");
    let script = format!("{}; : > {}; cat", letters(4 << 20, 'x'), done.display());
    server.sh(1, &script);
    let began = Instant::now();
    server.watch(1, 0).unwrap();
    eventually("the program goes on", || done.exists());
    let took = began.elapsed();
    assert!(took > Duration::from_secs(4), "it waited only {took:?}");
    std::fs::remove_file(done).unwrap();
    server.until(|got| matches!(got, Got::Over).then_some(()));

    let (mut server, programs) = worker.serve();
    assert_eq!(programs[0].state, ProgramState::Running);
    assert_eq!(programs[0].end.0, 4 << 20, "nothing is lost");
    server.watch(1, 0).unwrap();
    assert_eq!(server.output().at, 0);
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
    for id in 0..3 {
        server.watch(id, 0).unwrap();
    }
    // Each has more to say than there is room for. When the first is done, the others are not far.
    let mut ends = [0; 3];
    while ends.iter().all(|end| *end < LONG) {
        let output = server.output();
        ends[output.program.0 as usize] = output.end();
    }
    assert!(ends.iter().all(|end| *end > LONG / 2), "{ends:?}");
}

// ---- The time of output ----

#[test]
fn output_of_different_times_is_not_in_one_frame() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.sh(1, "printf a; sleep 0.4; printf b; sleep 0.4; printf c");
    server.ended(1);
    server.watch(1, 0).unwrap();
    let frames = [(); 3].map(|()| server.output());
    let bytes = frames.each_ref().map(|output| &output.bytes[..]);
    assert_eq!(bytes, [b"a", b"b", b"c"]);
    assert!(frames[0].time.0 + 250 <= frames[1].time.0);
    assert!(frames[1].time.0 + 250 <= frames[2].time.0);
}

/// 4 seconds.
#[test]
fn output_that_waited_for_the_server_has_its_old_time() {
    // Writes the time on the protocol's clock, again and again, whenever the terminal has room.
    const STAMPS: &str = "
import os, time
clock = getattr(time, 'CLOCK_BOOTTIME', None) or time.CLOCK_MONOTONIC_RAW
os.set_blocking(1, False)
stamp = lambda: b'%063d;' % (time.clock_gettime_ns(clock) // 1000000)
rest = stamp()
while True:
    try: rest = rest[os.write(1, rest):] or stamp()
    except BlockingIOError:
        time.sleep(0.001)
        if len(rest) == 64: rest = stamp()
";
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.sh(1, "read x; printf '?'; cat");
    server.start(2, &["python3", "-c", STAMPS]).unwrap();
    for id in [1, 2] {
        server.watch(id, 0).unwrap();
    }
    server.type_in(1, "\n");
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

#[test]
fn a_shell_can_be_typed_into_and_gets_its_size() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    server.start(1, SHELL).unwrap();
    server.watch(1, 0).unwrap();
    server.read_until(1, "ready> ");
    server.type_in(
        1,
        "echo $((40+2)); stty size; stty -a | tr ' ;' '\\n\\n' | grep iutf8\n",
    );
    server.read_until(1, "\r\n42\r\n24 80\r\niutf8\r\n");

    server.resize(1, size(100, 30)).unwrap();
    let told = server.until(|got| match got {
        Got::Tell(Tell::Size { size, .. }) => Some(*size),
        _ => None,
    });
    assert_eq!(told, size(100, 30));
    server.type_in(1, "stty size\n");
    server.read_until(1, "30 100\r\n");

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
fn input_that_cannot_reach_the_program_is_dropped_whole() {
    let worker = Worker::new();
    let (mut server, _) = worker.serve();
    let dropped = |server: &mut Server, wanted: u64| {
        server.until(|got| match got {
            Got::Tell(Tell::InputDropped {
                program,
                bytes,
                reason,
            }) if program.0 == wanted => Some((*bytes, *reason)),
            _ => None,
        })
    };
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
    let mut nohup = Command::new("sh");
    let kea = env!("CARGO_BIN_EXE_kea");
    nohup.args(["-c", "trap '' HUP; exec \"$0\" \"$@\"", kea]);
    let worker = Worker::with(nohup);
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
    let (foreground, left) = server.inspect(2);
    assert_eq!(foreground, None);
    let [(_, name)] = &left[..] else {
        panic!("{left:?}");
    };
    assert_eq!(name, "sleep");
    for to in [Target::Foreground, Target::Program] {
        assert_eq!(server.signal(2, to, Signal::Kill), Err(Reason::Ended));
    }
    server.signal(2, Target::Session, Signal::Kill).unwrap();
    eventually("it is gone", || server.inspect(2).1.is_empty());

    assert!(kill("-0", pid), "the ID is still taken");
    server.forget(2).unwrap();
    assert!(!kill("-0", pid), "the ID is free");
}
