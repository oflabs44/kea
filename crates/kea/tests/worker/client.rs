//! A real `kea worker` in a folder of its own, and a small server for it.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use kea_protocol::frame;
use kea_protocol::hello::{Hello, MachineId, Role, Versions};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::text::{Environment, Text};
use kea_protocol::worker::{
    Answer, Ask, Done, Exit, FromWorker, Input, Listed, Place, Processes, Program, ProgramId,
    Request, Signal, Size, Start, Started, State, Target, Tell, Time, Unread, VERSIONS,
};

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

// ---- The worker ----

pub struct Worker {
    pub process: Child,
    /// Short, because the path of a socket has at most 104 bytes on macOS.
    pub folder: PathBuf,
}

impl Worker {
    pub fn new() -> Worker {
        Worker::with(Command::new(env!("CARGO_BIN_EXE_kea")))
    }

    /// `kea` is the binary, or something that becomes it with the arguments that it gets.
    pub fn with(kea: Command) -> Worker {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = PathBuf::from(format!("/tmp/kea-w{}-{count}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        fs::create_dir(folder.join("state")).unwrap();
        let process = Worker::command(kea, &folder, "socket").spawn().unwrap();
        Worker { process, folder }
    }

    pub fn command(mut kea: Command, folder: &std::path::Path, socket: &str) -> Command {
        kea.arg("worker").arg("--socket").arg(folder.join(socket));
        kea.arg("--state").arg(folder.join("state"));
        kea.args(["--project", "shop", "--machine", MACHINE]);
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
        }
    }

    /// A server that said hello, and got the list of programs.
    pub fn serve(&self) -> (Server, Vec<Program>) {
        let mut server = self.connect();
        server.send(hello(VERSIONS, Role::Server, MACHINE).encode().unwrap());
        let programs = server.greeted(self.process.id());
        (server, programs)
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
        // Its programs lose their terminals, and end.
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_file(self.socket());
        let _ = fs::remove_dir(self.folder.join("state"));
        let _ = fs::remove_dir(&self.folder);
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
    /// Each program that ended. It can come before anybody waits for it.
    ends: BTreeMap<u64, (Exit, u64)>,
    last: u64,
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
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => return Got::Over,
                Err(e) => panic!("nothing comes: {e}"),
            }
        }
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
        (programs.into_iter())
            .map(|listed| match listed {
                Listed::Program(program) => program,
                Listed::Unreadable { program } => panic!("{program:?} cannot be read"),
            })
            .collect()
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
                Got::Refused(refused) if refused.id == Some(wanted) => return Err(refused.reason),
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
        self.done(Ask::Watch { program, from })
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
        while !all.contains(text) {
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

/// With a small environment of its own, and a prompt that is easy to wait for.
pub fn start(program: u64, command: &[&str]) -> Start {
    let text = |text: &str| Text::Utf8(text.to_owned());
    let path = std::env::var("PATH").unwrap();
    Start {
        program: ProgramId(program),
        command: text(command[0]),
        args: command[1..].iter().map(|arg| text(arg)).collect(),
        folder: text("/"),
        env: Environment(vec![
            (text("PATH"), text(&path)),
            (text("TERM"), text("dumb")),
            (text("PS1"), text("ready> ")),
        ]),
    }
}
