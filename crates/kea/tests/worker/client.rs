//! A real `kea worker` in a folder of its own, and a small server for it.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::num::NonZeroU64;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use kea_protocol::frame;
use kea_protocol::hello::{Hello, MachineId, Role, Versions};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::text::{Environment, Text};
use kea_protocol::worker::{
    Answer, Ask, Done, Exit, FromWorker, Input, Listed, Place, Processes, Program, ProgramId,
    ProgramState, Request, Signal, Size, Start, Started, State, Target, Tell, Time, Told, Unread,
    VERSIONS,
};

use crate::guard::{self, Guard};
use crate::room::Room;

/// The most of a program that is on its way, when [`Server::watch_with_window`] watches it.
pub const WINDOW: u64 = 64 << 10;

/// Far more than anything here takes. A test that needs it has failed.
const LIMIT: Duration = Duration::from_secs(30);

pub const MACHINE: &str = "00112233445566778899aabbccddeeff";

/// Asks until it is so. Only for what nothing tells.
pub fn eventually(what: &str, mut so: impl FnMut() -> bool) {
    let until = Instant::now() + LIMIT;
    while !so() {
        assert!(Instant::now() < until, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Runs the system's `kill`, and says if it worked.
pub fn kill(signal: &str, pid: u32) -> bool {
    let mut kill = Command::new("kill");
    kill.args([signal, &pid.to_string()]).stderr(Stdio::null());
    kill.status().unwrap().success()
}

/// How many children a process has, also those that ended and that it did not collect.
pub fn children(pid: u32) -> usize {
    let all = Command::new("ps").args(["-A", "-o", "ppid="]).output();
    let all = String::from_utf8(all.unwrap().stdout).unwrap();
    (all.lines())
        .filter(|parent| parent.trim() == pid.to_string())
        .count()
}

// ---- The worker ----

pub struct Worker {
    pub process: Child,
    /// Its state folder. Short, because the path of a socket has at most 104 bytes on macOS.
    pub folder: PathBuf,
    guard: Guard,
    /// Given back when all of this test has ended.
    _room: Room,
}

impl Worker {
    pub fn new() -> Worker {
        Worker::with(Command::new(env!("CARGO_BIN_EXE_kea")))
    }

    /// For a test that floods or has a limit: no other test runs meanwhile.
    pub fn alone() -> Worker {
        Worker::start(Room::alone(), Command::new(env!("CARGO_BIN_EXE_kea")))
    }

    /// `kea` is the binary, or something that becomes it with the arguments that it gets.
    pub fn with(kea: Command) -> Worker {
        Worker::start(Room::beside_others(), kea)
    }

    fn start(room: Room, kea: Command) -> Worker {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        // A run that was stopped can have left a folder with the same process ID.
        let folder = loop {
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::var("KEA_TEST_FOLDER").unwrap_or_else(|_| "/tmp".to_owned());
            let folder = PathBuf::from(format!("{root}/kea-w{}-{count}", std::process::id()));
            match fs::create_dir(&folder) {
                Ok(()) => break folder,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => panic!("{}: {e}", folder.display()),
            }
        };
        let process = Worker::command(kea, &folder).spawn().unwrap();
        Worker::of(room, process, folder)
    }

    /// A process that is a worker already, or becomes one.
    pub fn of(room: Room, process: Child, folder: PathBuf) -> Worker {
        // Not the folder whose name only begins the same.
        let guard = Guard::new(
            &format!("{}[ /]", folder.display()),
            None,
            "",
            Path::new(""),
        );
        Worker {
            process,
            folder,
            guard,
            _room: room,
        }
    }

    pub fn command(mut kea: Command, state: &Path) -> Command {
        kea.arg("worker").arg("--state").arg(state);
        kea.args(["--project", "shop", "--machine", MACHINE]);
        kea.env(guard::RUN, guard::run());
        kea
    }

    pub fn socket(&self) -> PathBuf {
        self.folder.join("socket")
    }

    /// A connection that said nothing yet.
    pub fn connect(&self) -> Server {
        let mut stream = None;
        eventually("the worker listens", || {
            stream = UnixStream::connect(self.socket()).ok();
            stream.is_some()
        });
        let stream = stream.unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        Server {
            stream,
            buffer: Vec::new(),
            later: VecDeque::new(),
            ends: BTreeMap::new(),
            last: 0,
            why: String::new(),
        }
    }

    /// A server that said hello, and got the list of programs.
    pub fn serve(&self) -> (Server, Vec<Program>) {
        let mut server = self.connect();
        server.send(hello(VERSIONS, Role::Server, MACHINE).encode().unwrap());
        let programs = server.greeted(self.process.id());
        (server, programs)
    }

    /// Says hello, and gives the process that is the worker now, with its programs.
    fn meet(&self) -> Option<(UnixStream, u32, Vec<ProgramId>)> {
        let mut stream = UnixStream::connect(self.socket()).ok()?;
        let second = Some(Duration::from_secs(1));
        stream.set_read_timeout(second).ok()?;
        let hello = hello(VERSIONS, Role::Server, MACHINE).encode().ok()?;
        stream.write_all(&hello).ok()?;
        let mut buffer = Vec::new();
        let frame = frame::read(&mut stream, &mut buffer).ok()??;
        let Ok(FromWorker::Hello(hello)) = FromWorker::decode(frame) else {
            return None;
        };
        let Role::Worker { pid } = hello.role else {
            return None;
        };
        let frame = frame::read(&mut stream, &mut buffer).ok()??;
        let Ok(FromWorker::Tell(Tell::Programs { programs, .. })) = FromWorker::decode(frame)
        else {
            return None;
        };
        let programs = (programs.iter())
            .filter_map(|listed| match listed {
                Listed::Program(program) => Some(program.program),
                Listed::Unreadable { program } => *program,
            })
            .collect();
        Some((stream, pid, programs))
    }

    /// Ends every process of every program, and then the worker. `None`: there is no worker.
    fn end(&self) -> Option<()> {
        let (mut stream, pid, programs) = self.meet()?;
        for (id, program) in (1..).zip(&programs) {
            let (program, to, signal) = (*program, Target::Session, Signal::Kill);
            let ask = Ask::Signal {
                program,
                to,
                signal,
            };
            let _ = stream.write_all(&Request { id, ask }.encode().ok()?);
        }
        let (mut answers, mut buffer) = (0, Vec::new());
        while answers < programs.len()
            && let Ok(Some(frame)) = frame::read(&mut stream, &mut buffer)
        {
            let answer = FromWorker::decode(frame);
            answers += usize::from(matches!(
                answer,
                Ok(FromWorker::Answer(_) | FromWorker::Refused(_))
            ));
        }
        kill("-KILL", pid);
        Some(())
    }

    /// As `serve`, after a way back: the worker is another process now, which this gives too.
    pub fn serve_copy(&self) -> (Server, Vec<Program>, u32) {
        let (_, copy, _) = self.meet().expect("a copy goes on as the worker");
        assert_ne!(copy, self.process.id());
        let mut server = self.connect();
        server.send(hello(VERSIONS, Role::Server, MACHINE).encode().unwrap());
        let programs = server.greeted(copy);
        (server, programs, copy)
    }

    /// Waits until the worker did everything that it was sent before this. It lets connections in
    /// first in each turn, so the second one is let in after the whole turn of the first.
    pub fn takes_a_turn(&self) {
        for _ in 0..2 {
            let mut guest = self.connect();
            guest.send(vec![0; 4]);
            assert!(matches!(guest.next(), Got::Over));
        }
    }

    /// Waits until it ended by itself, as it should.
    pub fn ends(&mut self) {
        let mut status = None;
        eventually("the worker ends", || {
            status = self.process.try_wait().unwrap();
            status.is_some()
        });
        assert!(status.unwrap().success());
        assert!(!self.socket().exists(), "it leaves no socket");
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // One that a failed test left stopped can do nothing.
        kill("-CONT", self.process.id());
        self.end();
        let _ = self.process.kill();
        let _ = self.process.wait();
        // After a way back, or in the middle of one, a copy of it is the worker.
        while self.end().is_some() {}
        self.guard.end();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

pub fn hello(versions: Versions, role: Role, machine: &str) -> Hello {
    let machine = MachineId::try_from(machine.to_owned()).unwrap();
    let build = "test".to_owned();
    Hello {
        versions,
        role,
        machine,
        build,
    }
}

// ---- The server ----

pub struct Server {
    pub stream: UnixStream,
    buffer: Vec<u8>,
    /// What came while it waited for something else.
    later: VecDeque<Got>,
    /// Each program that ended, as `ended` or the list said. It can come before anybody waits.
    ends: BTreeMap<u64, (Exit, u64)>,
    last: u64,
    /// The text of the last refusal.
    pub why: String,
}

/// One frame from the worker.
#[derive(Debug)]
pub enum Got {
    Hello(Hello),
    Answer(Answer<Unread>),
    Refused(Refused),
    Tell(Tell),
    Output(Output),
    State {
        at: u64,
        bytes: Vec<u8>,
    },
    /// The worker closed the connection.
    Over,
}

pub struct Output {
    pub program: ProgramId,
    pub at: u64,
    pub time: Time,
    pub bytes: Vec<u8>,
}

impl Output {
    pub fn end(&self) -> u64 {
        self.at + self.bytes.len() as u64
    }
}

impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (program, len) = (self.program.0, self.bytes.len());
        write!(f, "Output of {program} at {}, {len} bytes", self.at)
    }
}

impl Server {
    pub fn send(&mut self, bytes: Vec<u8>) {
        self.stream.write_all(&bytes).unwrap();
    }

    fn receive(&mut self) -> Got {
        let mut piece = [0; 64 << 10];
        loop {
            if let Some((frame, len)) = frame::split(&self.buffer).unwrap() {
                let got = match FromWorker::decode(frame).unwrap() {
                    FromWorker::Hello(hello) => Got::Hello(hello),
                    FromWorker::Answer(answer) => Got::Answer(answer),
                    FromWorker::Refused(refused) => Got::Refused(refused),
                    FromWorker::Tell(tell) => {
                        if let Tell::Ended { program, exit, end } = &tell {
                            self.ends.insert(program.0, (*exit, end.0));
                        }
                        Got::Tell(tell)
                    }
                    FromWorker::Output(output) => Got::Output(Output {
                        program: output.program,
                        at: output.at.0,
                        time: output.time,
                        bytes: output.bytes.to_vec(),
                    }),
                    FromWorker::State(state) => Got::State {
                        at: state.at.0,
                        bytes: state.bytes.to_vec(),
                    },
                    FromWorker::Unknown { kind } => panic!("a frame of kind {kind}"),
                };
                self.buffer.drain(..len);
                return got;
            }
            match self.stream.read(&mut piece) {
                Ok(0) => return Got::Over,
                Ok(n) => self.buffer.extend(&piece[..n]),
                Err(e) if e.kind() == ErrorKind::ConnectionReset => return Got::Over,
                // A read with a time limit is not started again by the system.
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => panic!("nothing comes: {e}"),
            }
        }
    }

    /// How many bytes came and were not read yet.
    pub fn unread(&self) -> usize {
        let mut count: libc::c_int = 0;
        #[expect(unsafe_code, reason = "the standard library cannot ask this")]
        // SAFETY: Writes one number to a local.
        let done = unsafe { libc::ioctl(self.stream.as_raw_fd(), libc::FIONREAD, &mut count) };
        assert_eq!(done, 0);
        count as usize
    }

    /// Asks for more room for what the worker did not read yet. The system can give less.
    pub fn ask_for_room(&self, bytes: libc::c_int) {
        let len = size_of_val(&bytes) as libc::socklen_t;
        let (fd, value) = (self.stream.as_raw_fd(), (&raw const bytes).cast());
        #[expect(unsafe_code, reason = "the standard library cannot ask this")]
        // SAFETY: Reads one number from a local.
        unsafe {
            libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_SNDBUF, value, len)
        };
    }

    /// Everything that came while it waited for an answer.
    pub fn kept(&mut self) -> Vec<Got> {
        self.later.drain(..).collect()
    }

    /// The next frame.
    pub fn next(&mut self) -> Got {
        self.later.pop_front().unwrap_or_else(|| self.receive())
    }

    /// Reads the hello of the worker and its list.
    pub fn greeted(&mut self, worker: u32) -> Vec<Program> {
        let Got::Hello(hello) = self.next() else {
            panic!("no hello");
        };
        assert_eq!(hello.role, Role::Worker { pid: worker });
        let Got::Tell(Tell::Programs { project, programs }) = self.next() else {
            panic!("no list");
        };
        assert_eq!(project, "shop");
        let programs: Vec<_> = (programs.into_iter())
            .map(|listed| match listed {
                Listed::Program(program) => program,
                Listed::Unreadable { program } => panic!("{program:?} cannot be read"),
            })
            .collect();
        for program in &programs {
            // No `ended` comes for it any more.
            if let ProgramState::Ended(exit) = program.state {
                self.ends.insert(program.program.0, (exit, program.end.0));
            }
        }
        programs
    }

    /// Sends a request, and does not wait for its answer.
    pub fn request(&mut self, ask: Ask) -> u64 {
        self.last += 1;
        let id = self.last;
        self.send(Request { id, ask }.encode().unwrap());
        id
    }

    /// Sends a request and gives its answer. What comes before that is for `next`.
    pub fn ask(&mut self, ask: Ask) -> Result<Answer<Unread>, Reason> {
        let wanted = self.request(ask);
        loop {
            match self.receive() {
                Got::Answer(answer) if answer.id == wanted => return Ok(answer),
                Got::Refused(refused) if refused.id == Some(wanted) => {
                    // Shown only when the test fails, which often knows no more than the reason.
                    eprintln!("refused: {refused:?}");
                    self.why = refused.why;
                    return Err(refused.reason);
                }
                Got::Over => panic!("the connection ended"),
                other => self.later.push_back(other),
            }
        }
    }

    fn done(&mut self, ask: Ask) -> Result<(), Reason> {
        let answer = self.ask(ask)?;
        answer.read::<Done>().unwrap();
        Ok(())
    }

    /// Starts `sh -c script` in a terminal, and gives its process ID.
    pub fn sh(&mut self, program: u64, script: &str) -> u32 {
        self.start(program, &["sh", "-c", script]).unwrap()
    }

    pub fn start(&mut self, program: u64, command: &[&str]) -> Result<u32, Reason> {
        let (start, size) = (start(program, command), size(80, 24));
        let answer = self.ask(Ask::Start { start, size })?;
        Ok(answer.read::<Started>().unwrap().result.pid)
    }

    pub fn start_plain(&mut self, program: u64, command: &[&str]) -> Result<u32, Reason> {
        let start = start(program, command);
        let answer = self.ask(Ask::StartPlain { start })?;
        Ok(answer.read::<Started>().unwrap().result.pid)
    }

    pub fn watch(&mut self, program: u64, from: u64) -> Result<(), Reason> {
        let (program, from) = (ProgramId(program), Place(from));
        self.done(Ask::Watch {
            program,
            from,
            window: None,
        })
    }

    /// With a window of 64 KiB.
    pub fn watch_with_window(&mut self, program: u64, from: u64) {
        let (program, from) = (ProgramId(program), Place(from));
        let window = NonZeroU64::new(WINDOW);
        self.done(Ask::Watch {
            program,
            from,
            window,
        })
        .unwrap();
    }

    /// Everything of a program before this place is done.
    pub fn taken(&mut self, program: u64, at: u64) {
        let (program, at) = (ProgramId(program), Place(at));
        self.send(Told::Taken { program, at }.encode().unwrap());
    }

    /// The next output, which must begin at `at`, and must not come before the window allows it.
    pub fn output_at(&mut self, at: u64, taken: u64) -> Output {
        let output = self.output();
        assert_eq!(output.at, at);
        assert!(output.end() - taken <= WINDOW, "more than the window");
        output
    }

    pub fn resize(&mut self, program: u64, size: Size) -> Result<(), Reason> {
        let program = ProgramId(program);
        self.done(Ask::Resize { program, size })
    }

    pub fn signal(&mut self, program: u64, to: Target, signal: Signal) -> Result<(), Reason> {
        let program = ProgramId(program);
        self.done(Ask::Signal {
            program,
            to,
            signal,
        })
    }

    pub fn forget(&mut self, program: u64) -> Result<(), Reason> {
        let program = ProgramId(program);
        self.done(Ask::Forget { program })
    }

    /// The foreground group, and each process with its name, sorted.
    pub fn inspect(&mut self, program: u64) -> (Option<u32>, Vec<(u32, String)>) {
        let program = ProgramId(program);
        let answer = self.ask(Ask::Inspect { program }).unwrap();
        let Processes {
            foreground,
            processes,
            ..
        } = answer.read().unwrap().result;
        let mut processes: Vec<_> = (processes.into_iter())
            .map(|process| match process.name {
                Text::Utf8(name) => (process.pid, name),
                Text::Bytes(name) => panic!("{name:?}"),
            })
            .collect();
        processes.sort();
        (foreground, processes)
    }

    pub fn answer(&mut self, program: u64, answers: u64, text: &str) {
        let input = Input {
            program: ProgramId(program),
            answers: Place(answers),
            bytes: text.as_bytes(),
        };
        self.send(input.encode().unwrap());
    }

    pub fn type_in(&mut self, program: u64, text: &str) {
        self.answer(program, 0, text);
    }

    pub fn save(&mut self, program: u64, at: u64, text: &str) {
        let state = State {
            program: ProgramId(program),
            at: Place(at),
            size: size(80, 24),
            bytes: text.as_bytes(),
        };
        self.send(state.encode().unwrap());
    }

    /// Skips everything until this gives something.
    pub fn until<T>(&mut self, mut find: impl FnMut(&Got) -> Option<T>) -> T {
        loop {
            let got = self.next();
            if let Some(found) = find(&got) {
                return found;
            }
            assert!(!matches!(got, Got::Over), "the connection ended");
        }
    }

    /// The next output of any program.
    pub fn output(&mut self) -> Output {
        loop {
            match self.next() {
                Got::Output(output) => return output,
                Got::Over => panic!("the connection ended"),
                _ => {}
            }
        }
    }

    /// The output of a watched program, until `text` is in it.
    pub fn read_until(&mut self, program: u64, text: &str) -> String {
        let mut all = String::new();
        // Searches only what is new. In all of a long output, that takes so long on a busy machine
        // that the worker closes the connection, because this server takes nothing.
        let mut searched = 0;
        while !all[searched..].contains(text) {
            searched = all.floor_char_boundary(all.len().saturating_sub(text.len()));
            let output = self.output();
            if output.program.0 == program {
                all += &String::from_utf8_lossy(&output.bytes);
            }
        }
        all
    }

    /// Waits for the end of a program: how, and the end of its output.
    pub fn ended(&mut self, program: u64) -> (Exit, u64) {
        loop {
            if let Some(end) = self.ends.get(&program) {
                return *end;
            }
            assert!(!matches!(self.next(), Got::Over), "the connection ended");
        }
    }
}

pub fn size(cols: u16, rows: u16) -> Size {
    Size {
        cols: cols.try_into().unwrap(),
        rows: rows.try_into().unwrap(),
        cell_width: 9,
        cell_height: 20,
    }
}

/// The `PATH` of the tests, with the folder of the real `python3` in front. The one on the `PATH`
/// can be a shim, as from mise, which does not work without the user's own `HOME`.
static PATH: LazyLock<String> = LazyLock::new(|| {
    let ask = ["-c", "import sys; print(sys.executable)"];
    let python = Command::new("python3").args(ask).output().unwrap();
    let python = PathBuf::from(String::from_utf8(python.stdout).unwrap().trim_end());
    let folder = python.parent().expect("python3 says where it is");
    format!("{}:{}", folder.display(), std::env::var("PATH").unwrap())
});

/// With a small environment of its own, and a prompt that is easy to wait for.
pub fn start(program: u64, command: &[&str]) -> Start {
    let text = |text: &str| Text::Utf8(text.to_owned());
    Start {
        program: ProgramId(program),
        command: text(command[0]),
        args: command[1..].iter().map(|arg| text(arg)).collect(),
        folder: text("/"),
        env: Environment(vec![
            (text("PATH"), text(&PATH)),
            // Not the user's, and an empty `HISTFILE` keeps bash from writing there.
            (text("HOME"), text("/tmp")),
            (text("HISTFILE"), text("")),
            (text("TERM"), text("dumb")),
            (text("PS1"), text("ready> ")),
            (text(guard::RUN), text(&guard::run())),
        ]),
    }
}
