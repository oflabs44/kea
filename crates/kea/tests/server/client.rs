//! A real `kea serve` in a folder of its own, the real command line, and a small raw client.

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use kea_protocol::client::{
    Ask, Called, Changed, Event, FromServer, Hello, RequestId, Role, VERSIONS, read_result,
};
use kea_protocol::frame;
use kea_protocol::hello::{MachineId, Versions};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::state::{Position, State};
use serde_json::Value;

/// Far more than anything here takes. A test that needs it has failed.
pub const LIMIT: Duration = Duration::from_secs(60);

/// Everything that belongs to one test: a home folder with the state of its profiles.
pub struct Home {
    pub path: PathBuf,
}

impl Home {
    pub fn new() -> Home {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        // Short, because the path of a socket has at most 103 bytes on macOS. A run that was
        // stopped can have left a folder with the same process ID.
        loop {
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(format!("/tmp/kea-s{}-{count}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Home { path },
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => panic!("{}: {e}", path.display()),
            }
        }
    }

    /// The folder of the profile `dev`.
    pub fn folder(&self) -> PathBuf {
        self.path.join("state/kea-dev")
    }

    pub fn socket(&self) -> PathBuf {
        self.folder().join("socket")
    }

    pub fn state_file(&self) -> PathBuf {
        self.folder().join("state.json")
    }

    /// Any program, which sees this home and no profile.
    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        command
            .env("HOME", &self.path)
            .env("XDG_STATE_HOME", self.path.join("state"))
            .env_remove("KEA_PROFILE")
            .env_remove("KEA_PANE")
            .current_dir(&self.path)
            .stdin(Stdio::null());
        command
    }

    pub fn kea(&self, args: &[&str]) -> Output {
        let mut kea = self.command(env!("CARGO_BIN_EXE_kea"));
        kea.args(args).output().unwrap()
    }

    /// Runs a command that works, and gives its result. A new pane is empty, unless the arguments
    /// say what it has: most tests are about something else, and each shell would need a worker.
    pub fn call(&self, args: &[&str]) -> Value {
        let mut args = args.to_vec();
        let opens = args.join(" ").replace('.', " ");
        if (opens.contains("tab new") || opens.contains("pane split")) && !opens.contains("-- ") {
            args.extend(["--app", "empty"]);
        }
        self.run(&args)
    }

    /// The same, as it is.
    pub fn run(&self, args: &[&str]) -> Value {
        let (json, args) = match args.iter().position(|arg| *arg == "--") {
            Some(at) => ([&args[..at], &["--json"], &args[at..]].concat(), args),
            None => ([args, &["--json"]].concat(), args),
        };
        let out = self.kea(&json);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && error.is_empty(),
            "{args:?}: {error}"
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// Runs a command that does not work: its exit code, and the reason and the text of its error.
    pub fn fails(&self, args: &[&str]) -> (i32, String, String) {
        let out = self.kea(&[args, &["--json"]].concat());
        assert!(out.stdout.is_empty(), "{args:?}: errors go to stderr");
        let error: Value = serde_json::from_slice(&out.stderr).expect("an error is JSON");
        let text = |name: &str| error["error"][name].as_str().unwrap().to_owned();
        (out.status.code().unwrap(), text("reason"), text("message"))
    }

    pub fn serve(&self) -> Server {
        let mut kea = self.command(env!("CARGO_BIN_EXE_kea"));
        kea.arg("serve");
        Server::start(kea, self.socket())
    }

    /// A server that must not start: what it says.
    pub fn serve_fails(&self) -> String {
        let mut kea = self.command(env!("CARGO_BIN_EXE_kea"));
        kea.arg("serve").stdout(Stdio::piped());
        let mut process = kea.stderr(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        let out = process.stdout.take().unwrap();
        BufReader::new(out).read_line(&mut line).unwrap();
        if !line.is_empty() {
            // One that starts would never end.
            process.kill().unwrap();
        }
        let out = process.wait_with_output().unwrap();
        assert_eq!((line.as_str(), out.status.code()), ("", Some(1)));
        String::from_utf8(out.stderr).unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// It is killed when this is dropped.
pub struct Server {
    pub process: Child,
    pub socket: PathBuf,
}

impl Server {
    /// Waits until it says that it listens.
    pub fn start(mut command: Command, socket: PathBuf) -> Server {
        let mut process = command.stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        let out = process.stdout.take().unwrap();
        BufReader::new(out).read_line(&mut line).unwrap();
        let server = Server { process, socket };
        assert!(line.contains("listens on"), "it did not start: {line:?}");
        server
    }

    /// With `SIGKILL`, at any moment.
    pub fn kill(mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
    }

    pub fn connect(&self) -> Client {
        connect(&self.socket)
    }

    pub fn client(&self) -> Client {
        self.connect().greeted(VERSIONS)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn connect(socket: &Path) -> Client {
    let stream = UnixStream::connect(socket).unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    stream.set_write_timeout(Some(LIMIT)).unwrap();
    Client {
        stream,
        last: 0,
        machine: None,
    }
}

pub struct Client {
    pub stream: UnixStream,
    last: u64,
    pub machine: Option<MachineId>,
}

impl Client {
    pub fn greeted(mut self, versions: Versions) -> Client {
        let (role, build) = (Role::App, "test".to_owned());
        let hello = Hello {
            versions,
            role,
            build,
        };
        self.send(&hello.encode().unwrap());
        match self.next() {
            Some(FromServer::Hello(hello)) => self.machine = Some(hello.machine),
            other => panic!("no hello: {other:?}"),
        }
        self
    }

    pub fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).unwrap();
    }

    /// One frame of any kind.
    pub fn frame(&mut self, kind: u8, content: &[u8]) {
        let len = u32::try_from(content.len() + 1).unwrap().to_be_bytes();
        self.send(&[&len[..], &[kind], content].concat());
    }

    /// `None`: the server closed the connection.
    pub fn next(&mut self) -> Option<FromServer> {
        match frame::read(&mut self.stream, &mut Vec::new()) {
            Ok(frame) => frame.map(|frame| FromServer::decode(frame).unwrap()),
            Err(frame::FrameError::Io(e)) if e.kind() == ErrorKind::ConnectionReset => None,
            Err(e) => panic!("{e}"),
        }
    }

    /// The answer to one request. No event may come first.
    pub fn ask(&mut self, ask: &Ask) -> Result<Value, Reason> {
        self.last += 1;
        let asked = RequestId::Number(self.last);
        self.send(&ask.encode(&asked).unwrap());
        match self.next() {
            Some(FromServer::Answer { id, result }) if id == asked => Ok(result),
            Some(FromServer::Refused(Refused { id, reason, .. })) if id == Some(asked) => {
                Err(reason)
            }
            other => panic!("{ask:?}: {other:?}"),
        }
    }

    /// A new pane is empty, unless the arguments say what it has.
    pub fn call(&mut self, command: &str, args: Value) -> Result<Called, Reason> {
        let Value::Object(mut args) = args else {
            panic!("arguments are an object")
        };
        if matches!(command, "tab.new" | "pane.split") && !args.contains_key("app") {
            args.insert("app".to_owned(), "empty".into());
        }
        let command = command.to_owned();
        let called = self.ask(&Ask::CallCommand { command, args })?;
        Ok(read_result(called).unwrap())
    }

    /// Calls a command that works, and gives one field of its result.
    pub fn get(&mut self, command: &str, args: Value, field: &str) -> u64 {
        self.call(command, args).unwrap().result[field]
            .as_u64()
            .unwrap()
    }

    pub fn state(&mut self) -> State {
        read_result(self.ask(&Ask::GetState {}).unwrap()).unwrap()
    }

    /// Subscribes, and gives what comes at once.
    pub fn subscribe(&mut self, after: Option<Position>) -> Changed {
        self.ask(&Ask::Subscribe { after }).unwrap();
        self.changed()
    }

    pub fn changed(&mut self) -> Changed {
        match self.next() {
            Some(FromServer::Event(Event::Changed(changed))) => changed,
            other => panic!("no change: {other:?}"),
        }
    }
}

/// Asks until it is so. Only for what nothing tells.
pub fn eventually(what: &str, mut so: impl FnMut() -> bool) {
    let until = Instant::now() + LIMIT;
    while !so() {
        assert!(Instant::now() < until, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}
