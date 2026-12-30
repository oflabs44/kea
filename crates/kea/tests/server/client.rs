//! A real `kea serve` in a folder of its own, the real command line, and a small raw client.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use kea_protocol::client::{
    Ask, Called, Changed, Event, FromServer, Hello, RequestId, Role, VERSIONS, read_result,
};
use kea_protocol::frame;
use kea_protocol::hello::{MachineId, Versions};
use kea_protocol::rpc::{Cause, Reason};
use kea_protocol::state::{Position, State};
use serde_json::{Map, Value};

use crate::guard::Guard;
use crate::room::{self, Room};

/// As the server knows it.
pub const NO_AGENT: &str = ".kea-test-no-agent";

/// Far more than anything here takes. A test that needs it has failed.
pub const LIMIT: Duration = Duration::from_secs(60);

/// Everything that belongs to one test: a home folder with the state of its profiles.
pub struct Home {
    pub path: PathBuf,
    profile: String,
    /// The name of the folder with the state of the profiles.
    state: &'static str,
    way: Way,
    /// Whether its servers wait until the disk has each state, as the one of a person does.
    syncs: bool,
    guard: Guard,
    /// Given back when all of this test has ended.
    _room: Room,
}

/// How the server of a home starts workers.
#[allow(dead_code, reason = "each system has its own")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// As services of the user's systemd.
    Systemd,
    /// With jobs of launchd.
    Launchd,
    /// As children. The server gets no way to reach a systemd or launchd.
    Session,
}

#[allow(dead_code, reason = "each system has its own")]
impl Way {
    /// Whether this can be tested here. A Linux without a user manager fails, and a Mac without a
    /// user at the screen, unless somebody says so, so that nobody thinks that it was tested.
    pub fn works(self) -> bool {
        let (name, skip, mut ask) = match self {
            Way::Session => return true,
            Way::Systemd => {
                let mut ask = Command::new("systemctl");
                ask.args(["--user", "show", "-P", "Version"]);
                ("systemd", "KEA_TEST_NO_SYSTEMD", ask)
            }
            Way::Launchd => {
                let user = Command::new("id").arg("-u").output().unwrap().stdout;
                let user = String::from_utf8(user).unwrap();
                let mut ask = Command::new("launchctl");
                ask.args(["print", &format!("gui/{}", user.trim())]);
                ("launchd", "KEA_TEST_NO_LAUNCHD", ask)
            }
        };
        if std::env::var_os(skip).is_some_and(|no| no == "1") {
            // Not `eprintln!`, which the test harness keeps to itself.
            let said = format!("NOT TESTED with {name}, because of {skip}\n");
            std::io::stderr().write_all(said.as_bytes()).unwrap();
            return false;
        }
        assert!(
            ask.output().is_ok_and(|out| out.status.success()),
            "there is no {name} for this user. Set {skip}=1 to test without it"
        );
        true
    }
}

impl Home {
    /// The server has the profile `dev`.
    pub fn new() -> Home {
        Home::with(Room::beside_others(), Way::Session, "state", |_| {
            "dev".to_owned()
        })
    }

    /// For real workers. They have a profile of their own, because their services share one place.
    pub fn with_workers(way: Way) -> Home {
        Home::with(Room::beside_others(), way, "state", Home::own_profile)
    }

    /// The same, for a test that floods or has a limit: no other test runs meanwhile.
    pub fn alone(way: Way) -> Home {
        Home::with(Room::alone(), way, "state", Home::own_profile)
    }

    /// The folder of the workers has a name that systemd must not replace. In a longer word, it
    /// does that only with the brackets. An old systemd gets it wrong when it reads its files again
    /// at the moment of a start, so the one test that makes it do so is the one with this.
    ///
    /// For launchd, it also has what XML must not have as it is: a job file is XML.
    pub fn with_a_dollar(way: Way) -> Home {
        let state = match way {
            Way::Launchd => "${A}&<é>",
            Way::Systemd | Way::Session => "${A}",
        };
        Home::with(Room::beside_others(), way, state, Home::own_profile)
    }

    /// For a test of a crash or a restart: its servers save as the one of a person does.
    pub fn that_syncs(mut self) -> Home {
        self.syncs = true;
        self
    }

    fn own_profile(count: u32) -> String {
        format!("test-{}-{count}", std::process::id())
    }

    fn with(room: Room, way: Way, state: &'static str, profile: impl Fn(u32) -> String) -> Home {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        // Short, because the path of a socket has at most 103 bytes on macOS. A run that was
        // stopped can have left a folder with the same process ID.
        // Neovim says a file by its real path, and on macOS `/tmp` is a link.
        let root = fs::canonicalize(room::root()).unwrap();
        loop {
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!("kea-s{}-{count}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => {
                    let profile = profile(count);
                    let units = match way {
                        Way::Systemd => format!("kea-{profile}-*"),
                        Way::Launchd | Way::Session => String::new(),
                    };
                    let jobs = path.join(state).join(format!("kea-{profile}/jobs"));
                    // The user can have a server of the profile `dev`.
                    let own = Some(&*profile).filter(|profile| *profile != "dev");
                    // No test starts a real agent by making a project. Those of that have a fake one, and take this
                    // away.
                    fs::write(path.join(NO_AGENT), "").unwrap();
                    let mark = format!("{}/", path.display());
                    let guard = Guard::new(&mark, own, &units, &jobs);
                    if cfg!(target_os = "macos") && way == Way::Session {
                        // One that knows no user at the screen.
                        let launchctl = path.join("no-launchd/launchctl");
                        fs::create_dir(launchctl.parent().unwrap()).unwrap();
                        // Not a script: macOS can look at each new program before it runs it.
                        std::os::unix::fs::symlink("/usr/bin/false", &launchctl).unwrap();
                    }
                    return Home {
                        path,
                        profile,
                        state,
                        way,
                        syncs: false,
                        guard,
                        _room: room,
                    };
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => panic!("{}: {e}", path.display()),
            }
        }
    }

    pub fn folder(&self) -> PathBuf {
        (self.path.join(self.state)).join(format!("kea-{}", self.profile))
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// The jobs of this profile that launchd has. Only for tests: its output is no interface.
    #[cfg(target_os = "macos")]
    pub fn jobs(&self) -> Vec<String> {
        let out = Command::new("launchctl").arg("list").output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let list = String::from_utf8_lossy(&out.stdout);
        let ours = format!("kea.{}.", self.profile);
        let jobs = list.lines().filter(|line| line.contains(&ours));
        jobs.map(str::to_owned).collect()
    }

    pub fn socket(&self) -> PathBuf {
        self.folder().join("socket")
    }

    pub fn state_file(&self) -> PathBuf {
        self.folder().join("state.json")
    }

    /// The real `kea`, by a path in this home. For a shell that becomes it, so that the guard finds
    /// it all the same.
    pub fn own_kea(&self) -> String {
        // Not `kea`: the server makes `~/kea` for the projects, and this is the home.
        let kea = self.path.join("own-kea/kea");
        fs::create_dir_all(kea.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_kea"), &kea).unwrap();
        kea.to_str().unwrap().to_owned()
    }

    /// A shell that Kea takes for Claude Code, by the name of its process. A link would not do: macOS
    /// names a process after the file that the link leads to.
    pub fn shell_named_claude(&self) -> PathBuf {
        // Signed once for all tests: many `codesign` at once have failed here by chance. Each test
        // writes only the bytes, as `fs::copy` would take the attributes and flags along.
        static SHELL: OnceLock<Vec<u8>> = OnceLock::new();
        let claude = self.path.join("claude");
        let write = |bytes: &[u8]| {
            fs::write(&claude, bytes).unwrap();
            fs::set_permissions(&claude, Permissions::from_mode(0o755)).unwrap();
        };
        write(SHELL.get_or_init(|| {
            let bytes = fs::read("/bin/bash").unwrap();
            // macOS ends a copy of a system program, unless it is signed again.
            if !cfg!(target_os = "macos") {
                return bytes;
            }
            write(&bytes);
            let signed = (Command::new("codesign").args(["-s", "-", "-f"]))
                .arg(&claude)
                .status();
            assert!(signed.unwrap().success());
            fs::read(&claude).unwrap()
        }));
        claude
    }

    /// Lets the disk stand still for the server, until the path is removed and this is dropped. The
    /// server writes its state here first, and this pipe is full. An empty one that nobody reads
    /// would do too, but then the server goes on when any program opens it, such as a scanner.
    pub fn stop_disk(&self) -> (PathBuf, File) {
        let pipe = self.path.join("full");
        let made = Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let mut open = OpenOptions::new();
        open.read(true).write(true).custom_flags(libc::O_NONBLOCK);
        let mut full = open.open(&pipe).unwrap();
        while full.write(&[b'x'; 1024]).is_ok() {}
        while full.write(b"x").is_ok() {}
        let new = self.folder().join("state.json.new");
        // Not while the server is just writing there.
        eventually("the place is free", || fs::hard_link(&pipe, &new).is_ok());
        (new, full)
    }

    /// Changes the state on disk, while no server runs.
    pub fn change_state(&self, change: impl FnOnce(&mut Value)) {
        let mut state = serde_json::from_slice(&fs::read(self.state_file()).unwrap()).unwrap();
        change(&mut state);
        fs::write(self.state_file(), state.to_string()).unwrap();
    }

    /// Any program, which sees this home and no profile.
    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(&program);
        // The home is in its arguments, so that the guard finds it.
        let name = Path::new(&program).file_name().unwrap();
        command
            .arg0(self.path.join(name))
            .env("HOME", &self.path)
            .env("XDG_STATE_HOME", self.path.join(self.state))
            // Not the shell of the person who runs the tests: zsh on macOS does not read `.profile`.
            .env("SHELL", "/bin/bash")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("KEA_PROFILE")
            .env_remove("KEA_PANE")
            .env_remove("KEA_STARTED")
            .env_remove("KEA_BIN")
            .current_dir(&self.path)
            .stdin(Stdio::null());
        if !self.syncs {
            // The state is saved thousands of times here, and a disk is slow when many wait for it.
            command.env("KEA_TEST_NO_SYNC", "1");
        }
        if self.profile != "dev" {
            command.env("KEA_PROFILE", &self.profile);
        }
        if self.way == Way::Session {
            command.env_remove("XDG_RUNTIME_DIR");
            command.env_remove("DBUS_SESSION_BUS_ADDRESS");
            if cfg!(target_os = "macos") {
                let path = std::env::var("PATH").unwrap();
                let first = self.path.join("no-launchd");
                command.env("PATH", format!("{}:{path}", first.display()));
            }
        }
        command
    }

    /// What only the processes of this test have in their arguments.
    pub fn mark(&self) -> String {
        format!("{}/", self.path.display())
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

    /// Of a server that runs already.
    pub fn client(&self) -> Client {
        connect(&self.socket()).greeted(VERSIONS)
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
    /// Ends all that the test started, also when it failed.
    fn drop(&mut self) {
        self.guard.end();
        #[cfg(target_os = "macos")]
        if self.way == Way::Launchd && !std::thread::panicking() {
            // The guard knows the job files, so a job that is left has none.
            eventually("launchd has no job of this test", || self.jobs().is_empty());
        }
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
        // A group of its own, so that a test can end it as a terminal does.
        let command = command.stdout(Stdio::piped()).process_group(0);
        let mut process = command.spawn().unwrap();
        let mut line = String::new();
        let out = process.stdout.take().unwrap();
        BufReader::new(out).read_line(&mut line).unwrap();
        let server = Server { process, socket };
        assert!(line.contains("listens on"), "it did not start: {line:?}");
        server
    }

    /// Waits until the server asked the login shell, and gives whether it got its environment. On a
    /// busy machine, the shell can take longer than the 5 seconds that it has.
    pub fn has_login(&self) -> bool {
        let mut client = self.client();
        let mut environment = Value::Null;
        eventually("the login shell was asked", || {
            let shown = client.call("server.show", Value::Object(Map::new()));
            environment = shown.unwrap().result["environment"].take();
            environment != "not_read"
        });
        environment == "login"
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
        cause: None,
    }
}

pub struct Client {
    pub stream: UnixStream,
    last: u64,
    pub machine: Option<MachineId>,
    /// Of the last refusal.
    pub cause: Option<Cause>,
}

impl Client {
    pub fn greeted(mut self, versions: Versions) -> Client {
        let (role, build) = (Role::App, "test".to_owned());
        let hello = Hello {
            versions,
            role,
            build,
            here: true,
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
            Some(FromServer::Refused(refused)) if refused.id == Some(asked) => {
                self.cause = refused.cause;
                Err(refused.reason)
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
            Some(FromServer::Event(Event::Changed(changed))) => *changed,
            other => panic!("no change: {other:?}"),
        }
    }
}

/// By a process of its own. Another test can fork while this one has the file open to write, and then
/// nobody can run it for a moment: "Text file busy".
pub fn copy_program(from: impl AsRef<Path>, to: &Path) {
    let copied = Command::new("cp").arg(from.as_ref()).arg(to).status();
    assert!(copied.unwrap().success());
}

/// Asks until it is so. Only for what nothing tells.
#[track_caller]
pub fn eventually(what: &str, mut so: impl FnMut() -> bool) {
    let until = Instant::now() + LIMIT;
    while !so() {
        assert!(Instant::now() < until, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What a program sends that calls one command: its greeting, and the call.
pub fn calls(command: &str, args: Map<String, Value>) -> [Vec<u8>; 2] {
    let hello = Hello {
        versions: VERSIONS,
        role: Role::CommandLine,
        build: "test".to_owned(),
        here: true,
    };
    let command = command.to_owned();
    let ask = Ask::CallCommand { command, args };
    [
        hello.encode().unwrap(),
        ask.encode(&RequestId::Number(1)).unwrap(),
    ]
}
