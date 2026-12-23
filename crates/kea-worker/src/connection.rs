//! The connections of the worker. Nothing here ever waits for the other side.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use kea_protocol::frame::{self, TooLong};
use kea_protocol::hello::{Agreement, Hello, MachineId, Role};
use kea_protocol::worker::{FromServer, ProgramId, VERSIONS};

use crate::log::Watch;

/// So long may the other side take: for its hello, and to take something of what waits for it.
/// On the clock of [`Instant`], which stops while the machine sleeps, because the other side
/// sleeps then too.
pub const PATIENCE: Duration = Duration::from_secs(5);

/// About the most that is read at once, in bytes.
const AT_ONCE: usize = 1 << 20;

/// What is kept of the memory for a large frame, in bytes.
const KEEP: usize = 64 << 10;

pub struct Stream {
    pub socket: UnixStream,
    /// What came and is no whole frame yet.
    pub inbox: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Open,
    /// Nothing more will come.
    Over,
}

impl Stream {
    fn new(socket: UnixStream) -> io::Result<Stream> {
        socket.set_nonblocking(true)?;
        let inbox = Vec::new();
        Ok(Stream { socket, inbox })
    }

    /// Reads what came into the inbox.
    pub fn receive(&mut self, buffer: &mut [u8]) -> Line {
        let mut taken = 0;
        while taken < AT_ONCE {
            match self.socket.read(buffer) {
                Ok(0) => return Line::Over,
                Ok(n) => {
                    self.inbox.extend(&buffer[..n]);
                    taken += n;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Line::Open,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Line::Over,
            }
        }
        Line::Open
    }

    /// Whether the inbox has something to do: a whole frame, or one that makes no sense.
    pub fn has_frame(&self) -> bool {
        !matches!(frame::split(&self.inbox), Ok(None))
    }

    /// Drops the first `used` bytes of the inbox: whole frames that are done.
    pub fn done(&mut self, used: usize) {
        self.inbox.drain(..used);
        if self.inbox.len() < KEEP {
            self.inbox.shrink_to(KEEP);
        }
    }
}

/// A connection that said no hello yet.
pub struct Guest {
    pub stream: Stream,
    pub until: Instant,
}

pub enum Greeting {
    Waiting,
    Good(Hello),
    /// Close it, and say nothing.
    Bad,
}

impl Guest {
    pub fn new(socket: UnixStream) -> io::Result<Guest> {
        let stream = Stream::new(socket)?;
        let until = Instant::now() + PATIENCE;
        Ok(Guest { stream, until })
    }

    /// Reads its hello, if that is there.
    pub fn greet(&mut self, machine: &MachineId, buffer: &mut [u8]) -> Greeting {
        let line = self.stream.receive(buffer);
        let (hello, used) = match frame::split(&self.stream.inbox) {
            Ok(Some((frame, used))) => match FromServer::decode(frame) {
                Ok(FromServer::Hello(hello)) => (hello, used),
                _ => return Greeting::Bad,
            },
            Ok(None) if line == Line::Open && Instant::now() < self.until => {
                return Greeting::Waiting;
            }
            _ => return Greeting::Bad,
        };
        self.stream.done(used);
        match hello.role {
            Role::Server if hello.machine == *machine => Greeting::Good(hello),
            _ => Greeting::Bad,
        }
    }
}

/// What the two hellos allow.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Agreed,
    /// The versions do not fit: only `become` is possible.
    Unfit,
    /// The worker went on as a copy after a failed `become`. It only says what waits, and closes.
    Leaving,
}

/// What the server did not take yet.
pub enum Out {
    Nothing,
    Waiting {
        /// Never empty.
        bytes: VecDeque<u8>,
        /// When the server last took something, or when the first of this came.
        since: Instant,
    },
}

impl Out {
    pub fn len(&self) -> usize {
        match self {
            Out::Nothing => 0,
            Out::Waiting { bytes, .. } => bytes.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Out::Nothing)
    }
}

/// The one server.
pub struct Server {
    pub stream: Stream,
    pub link: Link,
    pub out: Out,
    /// How much was said since the last piece of output, in bytes.
    pub since_output: usize,
    pub watches: BTreeMap<ProgramId, Watch>,
    /// Programs that ended, and it was not told so yet: it first gets their output.
    pub untold: BTreeSet<ProgramId>,
    /// The program that last had its turn.
    pub turn: ProgramId,
}

impl Server {
    pub fn new(guest: Guest, hello: &Hello) -> Server {
        Server {
            stream: guest.stream,
            link: match VERSIONS.agree(hello.versions) {
                Agreement::Agreed { .. } => Link::Agreed,
                Agreement::TooOld | Agreement::TooNew => Link::Unfit,
            },
            out: Out::Nothing,
            since_output: 0,
            watches: BTreeMap::new(),
            untold: BTreeSet::new(),
            turn: ProgramId(0),
        }
    }

    /// Puts a frame behind what waits already. One that is too long is left out: only a list of
    /// some thousand programs or processes could be.
    pub fn say(&mut self, frame: Result<Vec<u8>, TooLong>) {
        let Ok(frame) = frame else { return };
        self.since_output += frame.len();
        match &mut self.out {
            Out::Waiting { bytes, .. } => bytes.extend(frame),
            Out::Nothing => {
                let (bytes, since) = (frame.into(), Instant::now());
                self.out = Out::Waiting { bytes, since };
            }
        }
    }

    /// Gives it what waits, as far as it takes it.
    pub fn flush(&mut self) -> Line {
        while let Out::Waiting { bytes, since } = &mut self.out {
            match self.stream.socket.write(bytes.as_slices().0) {
                Ok(0) => return Line::Over,
                Ok(n) if n == bytes.len() => self.out = Out::Nothing,
                Ok(n) => {
                    bytes.drain(..n);
                    *since = Instant::now();
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    return match since.elapsed() < PATIENCE {
                        true => Line::Open,
                        false => Line::Over,
                    };
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Line::Over,
            }
        }
        Line::Open
    }

    /// When it is too slow, if it takes nothing until then.
    pub fn until(&self) -> Option<Instant> {
        match self.out {
            Out::Nothing => None,
            Out::Waiting { since, .. } => Some(since + PATIENCE),
        }
    }
}
