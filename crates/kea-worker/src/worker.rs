//! The loop, and what each message does.

mod update;

pub use update::take_over;

use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io;
use std::ops::Bound::{Excluded, Unbounded};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kea_protocol::frame::{self, Frame};
use kea_protocol::hello::{Hello, MachineId, Role};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::worker::{
    Answer, Ask, Done, FromServer, Input, Listed, Output, Place, ProgramId, Size, Start, Started,
    State, Tell, Told, VERSIONS,
};

use crate::Config;
use crate::connection::{Greeting, Guest, Line, Link, Out, Server};
use crate::log::{Next, Saved, Watch};
use crate::program::{Dropped, No, Program, no};
use crate::sys::{self, OpenFiles, Ready, Waiter};

/// While so much waits for the server in the worker's memory, no output is added, in bytes. Not
/// more, because what waits here cannot be overtaken by an answer.
const OUT: usize = 256 << 10;

/// After so many bytes of answers, the programs get their turn, and one piece of output is added
/// also above [`OUT`]. So answers cannot keep output waiting, and output alone never fills more.
const ANSWERS: usize = 64 << 10;

/// When so much waits for the server, the worker does not read what it says, in bytes. Answers have
/// no other limit. Above the largest state, so that a server that takes what it gets never sees it.
const MOST_OUT: usize = 32 << 20;

/// So long the worker does what the server says before the programs get their turn, and so long it
/// sends before it listens again. A frame that began is done to its end.
const TURN: Duration = Duration::from_millis(10);

/// A program waits when its watcher is so far behind in its log, in bytes. Far below the limit of
/// the log, which must never drop what a watcher did not get.
const BEHIND: u64 = 256 << 10;

/// So many connections may be open that said no hello yet. Then the oldest goes, so that silent
/// ones cannot keep a server out.
const GUESTS: usize = 8;

/// So long a new worker waits for its first server. A server connects at once, and one that comes
/// too late only starts another worker, because this one has no program.
const UNCLAIMED: Duration = Duration::from_secs(10);

/// The most that is read at once, in bytes.
const BUFFER: usize = 64 << 10;

/// How often to look at what nothing tells: the end of a program that is not a child.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

/// `Unclaimed` → `Empty` → `Working` → `Ending`. Without a program, the first two end too: when
/// the time is over, and when the server is gone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Life {
    /// No server came yet.
    Unclaimed {
        until: Instant,
    },
    /// A server came, and started no program yet.
    Empty,
    Working,
    /// The last program is forgotten. Only the answer to that still goes out.
    Ending,
}

impl Life {
    /// A worker that no server knows yet.
    fn without_server(has_programs: bool) -> Life {
        match has_programs {
            true => Life::Working,
            false => Life::Unclaimed {
                until: Instant::now() + UNCLAIMED,
            },
        }
    }
}

/// What becomes of a connection after a frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Then {
    GoOn,
    Close,
}

struct Worker {
    waiter: Waiter,
    listener: UnixListener,
    /// The folder of the worker, and the socket in it.
    state: PathBuf,
    socket: PathBuf,
    /// The locked folder. The system frees the lock when the process ends, however that happens.
    lock: File,
    project: String,
    machine: MachineId,
    /// How many files a program may open.
    files: OpenFiles,
    life: Life,
    guests: Vec<Guest>,
    server: Option<Server>,
    programs: BTreeMap<ProgramId, Program>,
    /// For everything that is read.
    buffer: Vec<u8>,
}

/// Is the worker of a project, until its last program is forgotten.
pub fn run(config: Config) -> io::Result<()> {
    let Config {
        state,
        project,
        machine,
    } = config;
    sys::keep_open_files()?;
    let lock = File::open(&state)?;
    lock.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => io::Error::other("this project already has a worker"),
        TryLockError::Error(e) => e,
    })?;
    let socket = state.join("socket");
    let address = address(&socket)?;
    // The lock says for sure that no worker lives, so its socket can go. Nothing else can.
    if fs::symlink_metadata(&socket).is_ok_and(|file| file.file_type().is_socket()) {
        fs::remove_file(&socket)?;
    }
    let listener = sys::private(|| UnixListener::bind_addr(&address))?;
    listener.set_nonblocking(true)?;
    let mut worker = Worker {
        waiter: Waiter::new()?,
        listener,
        state,
        socket,
        lock,
        project,
        machine,
        files: OpenFiles::raise()?,
        life: Life::without_server(false),
        guests: Vec::new(),
        server: None,
        programs: BTreeMap::new(),
        buffer: vec![0; BUFFER],
    };
    worker.work()
}

/// The system has room for about 100 bytes, less on macOS than on Linux.
fn address(socket: &Path) -> io::Result<SocketAddr> {
    SocketAddr::from_pathname(socket).map_err(|_| {
        io::Error::other(format!(
            "the path of the state folder is too long for a socket in it: {}",
            socket.display()
        ))
    })
}

/// Reads a program, and notes for the server when it ended in this.
fn read(id: ProgramId, program: &mut Program, server: Option<&mut Server>, buffer: &mut [u8]) {
    let before = program.ended().is_some();
    program.read(buffer);
    if !before
        && program.ended().is_some()
        && let Some(server) = server
    {
        server.untold.insert(id);
    }
}

fn say_dropped(server: &mut Server, program: ProgramId, dropped: Dropped) {
    let Dropped { bytes, reason } = dropped;
    let tell = Tell::InputDropped {
        program,
        bytes,
        reason,
    };
    server.say(tell.encode());
}

impl Worker {
    /// Works until its last program is forgotten.
    fn work(&mut self) -> io::Result<()> {
        // First the programs, because they waited while the worker became this binary.
        let mut ready = Ready::nothing();
        loop {
            self.run_programs(&ready);
            self.talk();
            if self.is_over() {
                break;
            }
            ready = self.wait()?;
            self.greet();
            self.listen();
        }
        // Before the lock goes, so it is not the socket of the next worker.
        let _ = fs::remove_file(&self.socket);
        Ok(())
    }

    fn is_over(&self) -> bool {
        let alone = self.server.is_none() && self.guests.is_empty();
        match self.life {
            Life::Unclaimed { until } => alone && Instant::now() >= until,
            Life::Empty => alone,
            Life::Working => false,
            Life::Ending => (self.server.as_ref()).is_none_or(|server| server.out.is_empty()),
        }
    }

    /// Whether the server that watches this program is so far behind that the program must wait.
    /// Not for ever: a server that takes nothing gets a cut.
    fn is_held(server: Option<&Server>, id: ProgramId, program: &Program) -> bool {
        (server.and_then(|server| server.watches.get(&id))).is_some_and(|watch| {
            let gave_up = watch.gives_up().is_some_and(|when| when <= Instant::now());
            program.log().end().0 - watch.at.0 >= BEHIND && !gave_up
        })
    }

    /// Whether the worker does what the server says now. It waits when too much waits for the
    /// server, and hears nothing after the last program is forgotten or a way back.
    fn hears(&self, server: &Server) -> bool {
        let listens = self.life != Life::Ending && server.link != Link::Leaving;
        listens && server.out.len() < MOST_OUT
    }

    fn wait(&mut self) -> io::Result<Ready> {
        let (mut read, mut write) = (Vec::new(), Vec::new());
        let mut until = Vec::new();
        read.push(self.listener.as_raw_fd());
        for guest in &self.guests {
            read.push(guest.stream.socket.as_raw_fd());
            until.push(guest.until);
        }
        if let Some(server) = &self.server {
            let socket = server.stream.socket.as_raw_fd();
            if self.hears(server) {
                read.push(socket);
                if server.stream.has_frame() {
                    until.push(Instant::now());
                }
            }
            if let Some(time) = server.until() {
                write.push(socket);
                until.push(time);
            }
        }
        for (id, program) in &mut self.programs {
            write.extend(program.writable());
            if program.ends_unseen() {
                until.push(Instant::now() + LOOK_AGAIN);
            }
            if Worker::is_held(self.server.as_ref(), *id, program) {
                program.hold();
                let watch = (self.server.as_ref()).and_then(|server| server.watches.get(id));
                until.extend(watch.and_then(Watch::gives_up));
            } else if program.drains() {
                until.push(Instant::now());
            } else {
                read.extend(program.readable());
            }
        }
        if let Life::Unclaimed { until: time } = self.life {
            until.push(time);
        }
        let until = until.into_iter().min();
        let time = until.map(|until| until.saturating_duration_since(Instant::now()));
        self.waiter.wait(&read, &write, time)
    }

    // ---- Connections ----

    /// Lets new connections in, and makes one with a good hello the server.
    fn greet(&mut self) {
        for _ in 0..GUESTS {
            let Ok((socket, _)) = self.listener.accept() else {
                break;
            };
            self.guests.extend(Guest::new(socket));
        }
        for mut guest in std::mem::take(&mut self.guests) {
            match guest.greet(&self.machine, &mut self.buffer) {
                Greeting::Waiting => self.guests.push(guest),
                Greeting::Good(hello) => self.take_over(Server::new(guest, &hello)),
                Greeting::Bad => {}
            }
        }
        // Only now, so that none goes whose hello is here. The oldest are in front.
        let excess = self.guests.len().saturating_sub(GUESTS);
        self.guests.drain(..excess);
    }

    /// The new server takes the place of the old one, which is finished first. So the list has
    /// everything that the old one asked for.
    fn take_over(&mut self, mut server: Server) {
        if let Some(old) = self.server.take() {
            self.finish(old);
        }
        match self.life {
            Life::Ending => return,
            Life::Unclaimed { .. } => self.life = Life::Empty,
            Life::Empty | Life::Working => {}
        }
        let hello = Hello {
            versions: VERSIONS,
            role: Role::Worker {
                pid: std::process::id(),
            },
            machine: self.machine.clone(),
            build: env!("CARGO_PKG_VERSION").to_owned(),
        };
        server.say(hello.encode());
        if server.link == Link::Agreed {
            let programs = (self.programs.iter())
                .map(|(id, program)| Listed::Program(program.listed(*id)))
                .collect();
            let project = self.project.clone();
            server.say(Tell::Programs { project, programs }.encode());
        }
        self.server = Some(server);
    }

    /// Does everything that already came on this connection, and closes it. Not what comes from now
    /// on: a server that goes on sending must not hold up the programs.
    fn finish(&mut self, mut server: Server) {
        let mut left = sys::unread(&server.stream.socket);
        while server.link != Link::Leaving {
            if !server.stream.has_frame() {
                if left == 0 {
                    return;
                }
                let before = server.stream.inbox.len();
                server.stream.receive(&mut self.buffer);
                match server.stream.inbox.len() - before {
                    0 => return,
                    came => left = left.saturating_sub(came),
                }
            }
            if self.handle(&mut server) == Then::Close || self.life == Life::Ending {
                return;
            }
            // Nobody takes the answers any more.
            server.out = Out::Nothing;
        }
    }

    /// Does what the server says.
    fn listen(&mut self) {
        let Some(mut server) = self.server.take() else {
            return;
        };
        if self.hears(&server) {
            // What came before goes first, so the inbox does not grow.
            if !server.stream.has_frame() && server.stream.receive(&mut self.buffer) == Line::Over {
                return self.finish(server);
            }
            if self.handle(&mut server) == Then::Close {
                return;
            }
        }
        self.server = Some(server);
    }

    /// Handles the whole frames in the inbox, for one [`TURN`] or until the answers are
    /// [`ANSWERS`]. The rest stays there.
    fn handle(&mut self, server: &mut Server) -> Then {
        let inbox = std::mem::take(&mut server.stream.inbox);
        let (mut used, mut then) = (0, Then::GoOn);
        let (until, before) = (Instant::now() + TURN, server.out.len());
        while then == Then::GoOn && self.hears(server) {
            match frame::split(&inbox[used..]) {
                Ok(Some((frame, len))) => {
                    used += len;
                    then = self.frame(server, frame);
                    if server.out.len() - before >= ANSWERS || Instant::now() >= until {
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => then = Then::Close,
            }
        }
        server.stream.inbox = inbox;
        server.stream.done(used);
        then
    }

    fn frame(&mut self, server: &mut Server, frame: Frame) -> Then {
        let unfit = server.link == Link::Unfit;
        let (id, refused) = match FromServer::decode(frame) {
            Ok(FromServer::Hello(_)) => return Then::Close,
            Ok(FromServer::Told(told)) => {
                if let Told::Taken { program, at } = told
                    && let Some(watch) = server.watches.get_mut(&program)
                {
                    watch.taken(at);
                }
                return Then::GoOn;
            }
            Ok(FromServer::Request(request)) => match request.ask {
                ask @ Ask::Become { .. } => (Some(request.id), self.ask(server, request.id, ask)),
                _ if unfit => (Some(request.id), Err(version())),
                ask => (Some(request.id), self.ask(server, request.id, ask)),
            },
            Ok(_) if unfit => (None, Err(version())),
            Ok(FromServer::Input(input)) => {
                self.input(server, input);
                return Then::GoOn;
            }
            Ok(FromServer::State(State {
                program,
                at,
                size,
                bytes,
            })) => {
                if let Some(program) = self.programs.get_mut(&program) {
                    let bytes = bytes.to_vec();
                    program.save(Saved { at, size, bytes });
                }
                return Then::GoOn;
            }
            Ok(FromServer::Unknown { .. }) => {
                let why = "this worker does not know this kind of frame";
                (None, Err(no(Reason::UnknownMessage, why)))
            }
            Err(_) if frame.kind == kea_protocol::hello::KIND => return Then::Close,
            Err(malformed) if unfit => (malformed.id, Err(version())),
            Err(malformed) => (malformed.id, Err(no(malformed.reason, malformed.why))),
        };
        if let Err(No { reason, cause, why }) = refused {
            let refused = Refused {
                id,
                reason,
                cause,
                why,
            };
            server.say(refused.encode());
            if reason == Reason::WayBack {
                server.link = Link::Leaving;
            }
        }
        Then::GoOn
    }

    // ---- Requests ----

    /// Does what is asked and answers it. An error is not answered yet.
    fn ask(&mut self, server: &mut Server, id: u64, ask: Ask) -> Result<(), No> {
        match ask {
            Ask::Start { start, size } => return self.start(server, id, start, Some(size)),
            Ask::StartPlain { start } => return self.start(server, id, start, None),
            Ask::Watch {
                program,
                from,
                window,
            } => {
                if from > self.program(program)?.log().end() {
                    let why = "the output does not go that far";
                    return Err(no(Reason::NoSuchPlace, why));
                }
                let watch = Watch::new(from, window, server.watches.get(&program));
                server.watches.insert(program, watch);
            }
            Ask::Resize { program: id, size } => {
                let held = Worker::is_held(Some(server), id, self.program(id)?);
                let program = self.programs.get_mut(&id).ok_or_else(no_such_program)?;
                if !held {
                    // What it wrote for the old size goes in first.
                    read(id, program, Some(server), &mut self.buffer);
                }
                program.resize(size)?;
            }
            Ask::Signal {
                program,
                to,
                signal,
            } => self.program(program)?.signal(to, signal)?,
            Ask::Inspect { program } => {
                let result = self.program(program)?.inspect()?;
                server.say(Answer { id, result }.encode());
                return Ok(());
            }
            Ask::Forget { program } => {
                self.program(program)?.forget()?;
                self.programs.remove(&program);
                server.watches.remove(&program);
                server.untold.remove(&program);
                if self.programs.is_empty() {
                    self.life = Life::Ending;
                }
            }
            Ask::Become { binary } => return Err(self.turn_into(server, binary)),
            Ask::Unknown => {
                let why = "this worker does not know this method";
                return Err(no(Reason::UnknownMessage, why));
            }
        }
        let result = Done {};
        server.say(Answer { id, result }.encode());
        Ok(())
    }

    fn program(&self, id: ProgramId) -> Result<&Program, No> {
        self.programs.get(&id).ok_or_else(no_such_program)
    }

    fn start(
        &mut self,
        server: &mut Server,
        id: u64,
        start: Start,
        size: Option<Size>,
    ) -> Result<(), No> {
        let program = start.program;
        if self.programs.contains_key(&program) {
            return Err(no(Reason::IdInUse, "a program with this ID exists"));
        }
        let started = Program::start(start, size, self.files)?;
        let result = Started { pid: started.pid() };
        self.programs.insert(program, started);
        self.life = Life::Working;
        server.say(Answer { id, result }.encode());
        Ok(())
    }

    fn input(&mut self, server: &mut Server, input: Input) {
        let id = input.program;
        let taken = match self.programs.get_mut(&id) {
            Some(program) => program.input(input),
            None => Err(Dropped {
                bytes: input.bytes.len() as u64,
                reason: Reason::NoSuchProgram,
            }),
        };
        if let Err(dropped) = taken {
            say_dropped(server, id, dropped);
        }
    }

    // ---- Programs ----

    fn run_programs(&mut self, ready: &Ready) {
        for (id, program) in &mut self.programs {
            if let Err(dropped) = program.write()
                && let Some(server) = &mut self.server
            {
                say_dropped(server, *id, dropped);
            }
            // Before the read, so that the read takes everything that it wrote before its end.
            program.look_for_exit();
            let now = program.drains() || program.readable().is_some_and(|fd| ready.readable(fd));
            if !now || Worker::is_held(self.server.as_ref(), *id, program) {
                continue;
            }
            read(*id, program, self.server.as_mut(), &mut self.buffer);
        }
    }

    /// Gives the server what comes next, as far as it takes it, for one [`TURN`].
    fn talk(&mut self) {
        let Some(mut server) = self.server.take() else {
            return;
        };
        let until = Instant::now() + TURN;
        loop {
            if server.link == Link::Agreed {
                self.fill(&mut server);
            }
            let all = server.out.is_empty();
            if !all && Instant::now() >= until {
                // Because something waits, the next turn begins as soon as the server takes it.
                self.server = Some(server);
                return;
            }
            if server.flush() == Line::Over {
                // It can have said something before it went.
                return self.finish(server);
            }
            if all && server.link == Link::Leaving {
                return;
            }
            // Either there is nothing more, or it takes no more now.
            if all || !server.out.is_empty() {
                self.server = Some(server);
                return;
            }
        }
    }

    /// Takes the next frames of the watched programs, one of each in turn, while there is room or
    /// the answers had their share.
    fn fill(&self, server: &mut Server) {
        for id in server.untold.clone() {
            self.tell_end(server, id);
        }
        let after = (Excluded(server.turn), Unbounded);
        let ids: Vec<_> = (server.watches.range(after))
            .chain(server.watches.range(..=server.turn))
            .map(|(id, _)| *id)
            .collect();
        loop {
            let mut nothing = true;
            for id in &ids {
                if server.out.len() >= OUT && server.since_output < ANSWERS {
                    return;
                }
                if self.fill_one(server, *id) {
                    nothing = false;
                    server.turn = *id;
                    server.since_output = 0;
                    self.tell_end(server, *id);
                }
            }
            if nothing {
                return;
            }
        }
    }

    /// Takes the next frame of one program. `false`: there is none.
    fn fill_one(&self, server: &mut Server, id: ProgramId) -> bool {
        let (Some(program), Some(watch)) = (self.programs.get(&id), server.watches.get_mut(&id))
        else {
            return false;
        };
        let Some(next) = program.log().next(watch) else {
            return false;
        };
        watch.moved();
        let program = id;
        server.say(match next {
            Next::State(Saved { at, size, bytes }) => State {
                program,
                at: *at,
                size: *size,
                bytes,
            }
            .encode(),
            Next::Cut { from, to } => Tell::Cut { program, from, to }.encode(),
            Next::Size { at, size } => Tell::Size { program, at, size }.encode(),
            Next::Output { at, time, bytes } => Output {
                program,
                at,
                time,
                bytes,
            }
            .encode(),
        });
        true
    }

    /// Says that a program ended, once the server has all its output or does not watch it.
    fn tell_end(&self, server: &mut Server, id: ProgramId) {
        let ended = self.programs.get(&id).and_then(Program::ended);
        let has = |end: Place| (server.watches.get(&id)).is_none_or(|watch| watch.at >= end);
        if let Some((exit, end)) = ended
            && has(end)
            && server.untold.remove(&id)
        {
            let program = id;
            server.say(Tell::Ended { program, exit, end }.encode());
        }
    }
}

fn no_such_program() -> No {
    no(Reason::NoSuchProgram, "there is no program with this ID")
}

fn version() -> No {
    no(Reason::Version, "the versions do not fit")
}
