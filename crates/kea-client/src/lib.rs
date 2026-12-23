//! The other end of the server: finds it, connects, and asks. The command line uses it, and the
//! app will.
//!
//! # What the milestone of the app must change
//!
//! A [`Connection`] does one thing at a time: [`Connection::call`] and [`Connection::changed`] both
//! need all of it. So the app could not follow the changes while a call is open, and a call that is
//! dropped halfway can cost the connection. The app needs **one task that reads and writes, and a
//! handle that can be copied**. The task then writes each request whole, also when nobody waits for
//! its answer any more.
//!
//! The protocol does not change for that. Each request has an `id`, answers can come in any order,
//! and events can come between them.

mod copy;
mod profile;

use std::fmt;
use std::io;
use std::path::Path;
use std::time::Duration;

pub use kea_protocol::client::{Ask, Called, Changed, Command, Commands, Field, Kind, Role};
use kea_protocol::client::{Event, FromServer, Hello, RequestId, VERSIONS, read_result};
use kea_protocol::frame::{self, Malformed};
use kea_protocol::hello::Agreement;
pub use kea_protocol::rpc::{Reason, Refused};
pub use kea_protocol::state::{
    Axis, Content, Layout, Life, Pane, PaneId, Position, Project, ProjectId, TabId, Terminal,
    Worker, WorkerState,
};
pub use kea_protocol::text::{Environment, Text};
use kea_protocol::worker::Done;
pub use kea_protocol::worker::Exit;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

pub use copy::StateCopy;
pub use profile::{Profile, home};

/// How long the server has for its hello.
const HELLO: Duration = Duration::from_secs(5);

/// A connection to a server that speaks a version that we know.
pub struct Connection {
    stream: UnixStream,
    buffer: Vec<u8>,
    /// The ID of the last request.
    last: u64,
    requests: Requests,
    /// What came while a request waited for its answer. One and not a list: nobody may ever take
    /// it, and the server cannot see that, because this client reads everything.
    waiting: Option<Changed>,
}

/// What the server got of the requests.
enum Requests {
    Whole,
    /// The writing of one began and did not end. The server takes what comes next for the rest
    /// of it, so nothing can be asked any more.
    Cut,
}

#[derive(Debug)]
pub enum Error {
    /// Nothing listens there, or what did is just ending: it closed the connection before its hello,
    /// or before it read what was asked. Nothing was done, so it can be asked again.
    NoServer,
    /// The server must be updated.
    ServerTooOld,
    /// This program must be updated.
    ServerTooNew,
    /// The connection ended. Nobody knows if the last request was done.
    Ended(io::Error),
    /// The server says what makes no sense, or nothing.
    Lost(String),
    /// The server understood, and said no.
    Refused(Refused<RequestId>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoServer => write!(f, "no Kea server runs"),
            Error::ServerTooOld => write!(f, "the Kea server is too old for this program"),
            Error::ServerTooNew => write!(f, "this program is too old for the Kea server"),
            Error::Ended(why) => write!(f, "lost the Kea server: {why}"),
            Error::Lost(why) => write!(f, "lost the Kea server: {why}"),
            Error::Refused(refused) => write!(f, "{}", refused.why),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Ended(e)
    }
}

impl<Id> From<Malformed<Id>> for Error {
    fn from(malformed: Malformed<Id>) -> Error {
        Error::Lost(malformed.why)
    }
}

impl Connection {
    pub async fn open(socket: &Path, role: Role) -> Result<Connection, Error> {
        let stream = UnixStream::connect(socket)
            .await
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound
                | io::ErrorKind::ConnectionRefused
                // It ended before it accepted this one.
                | io::ErrorKind::ConnectionReset => Error::NoServer,
                _ => e.into(),
            })?;
        let mut connection = Connection {
            stream,
            buffer: Vec::new(),
            last: 0,
            requests: Requests::Whole,
            waiting: None,
        };
        let build = env!("CARGO_PKG_VERSION").to_owned();
        let hello = Hello {
            versions: VERSIONS,
            role,
            build,
        };
        // A server without a place for us says so and closes, maybe before this is written. So
        // what it said counts first.
        let said = connection.write(hello.encode()).await;
        let theirs = match tokio::time::timeout(HELLO, connection.next()).await {
            Ok(Ok(FromServer::Hello(hello))) => hello.versions,
            Ok(Ok(FromServer::Refused(refused))) => return Err(Error::Refused(refused)),
            Ok(Ok(_)) => return Err(Error::Lost("it did not say hello".to_owned())),
            Ok(Err(Error::Ended(_))) => return Err(Error::NoServer),
            Ok(Err(e)) => return Err(said.err().unwrap_or(e)),
            Err(_) => return Err(Error::Lost("it does not answer".to_owned())),
        };
        match VERSIONS.agree(theirs) {
            Agreement::Agreed { .. } => Ok(connection),
            Agreement::TooOld => Err(Error::ServerTooOld),
            Agreement::TooNew => Err(Error::ServerTooNew),
        }
    }

    /// Every command of the server.
    pub async fn commands(&mut self) -> Result<Vec<Command>, Error> {
        let commands: Commands = self.ask(&Ask::ListCommands {}).await?;
        Ok(commands.commands)
    }

    /// Do not drop it before it ends, for example with a time limit: when a part of the request
    /// was written, the connection is of no use, and everything after that is refused with
    /// [`Error::Lost`]. After a drop, open a new connection. The command can still have been done.
    pub async fn call(
        &mut self,
        command: String,
        args: serde_json::Map<String, serde_json::Value>,
    ) -> Result<Called, Error> {
        self.ask(&Ask::CallCommand { command, args }).await
    }

    /// From now on, [`Connection::changed`] gives each change after this position, and first one
    /// that says what is now. Without a position, the first one has everything.
    pub async fn subscribe(&mut self, after: Option<Position>) -> Result<(), Error> {
        let Done {} = self.ask(&Ask::Subscribe { after }).await?;
        Ok(())
    }

    /// Waits for the next change. Several that came during a call are one. It can be dropped at
    /// any moment without losing one.
    pub async fn changed(&mut self) -> Result<Changed, Error> {
        self.check()?;
        if let Some(changed) = self.waiting.take() {
            return Ok(changed);
        }
        loop {
            match self.next().await? {
                FromServer::Event(Event::Changed(changed)) => return Ok(changed),
                FromServer::Refused(refused) if refused.id.is_none() => {
                    return Err(Error::Lost(refused.why));
                }
                _ => {}
            }
        }
    }

    async fn ask<T: serde::de::DeserializeOwned>(&mut self, ask: &Ask) -> Result<T, Error> {
        use io::ErrorKind::{BrokenPipe, ConnectionReset};
        let answer = self.exchange(ask).await;
        answer.map_err(|error| match error {
            // The other side was closed before it got all of the request, or with the request
            // still unread in it. macOS does not tell the second from an end after the reading.
            Error::Ended(e) if matches!(e.kind(), BrokenPipe | ConnectionReset) => Error::NoServer,
            error => error,
        })
    }

    async fn exchange<T: serde::de::DeserializeOwned>(&mut self, ask: &Ask) -> Result<T, Error> {
        self.check()?;
        self.last += 1;
        let asked = RequestId::Number(self.last);
        self.write(ask.encode(&asked)).await?;
        loop {
            match self.next().await? {
                FromServer::Answer { id, result } if id == asked => {
                    return Ok(read_result(result)?);
                }
                FromServer::Refused(refused) if refused.id.as_ref() == Some(&asked) => {
                    return Err(Error::Refused(refused));
                }
                // The server could not read a message of ours, and does not know which one. It
                // can be this one, and then no answer comes.
                FromServer::Refused(refused) if refused.id.is_none() => {
                    return Err(Error::Lost(refused.why));
                }
                FromServer::Event(Event::Changed(changed)) => {
                    self.waiting = Some(match self.waiting.take() {
                        Some(before) => copy::join(before, changed),
                        None => changed,
                    });
                }
                // For an earlier request that nobody waits for any more, or from a newer server.
                FromServer::Answer { .. }
                | FromServer::Refused(_)
                | FromServer::Hello(_)
                | FromServer::Event(Event::Unknown)
                | FromServer::Unknown { .. } => {}
            }
        }
    }

    fn check(&self) -> Result<(), Error> {
        match self.requests {
            Requests::Whole => Ok(()),
            Requests::Cut => {
                let why = "a request before was not written whole, so a new connection is needed";
                Err(Error::Lost(why.to_owned()))
            }
        }
    }

    async fn write(&mut self, frame: Result<Vec<u8>, frame::TooLong>) -> Result<(), Error> {
        let frame = frame.map_err(|e| Error::Lost(e.to_string()))?;
        // It stays so when this is dropped, or fails.
        self.requests = Requests::Cut;
        self.stream.write_all(&frame).await?;
        self.requests = Requests::Whole;
        Ok(())
    }

    async fn next(&mut self) -> Result<FromServer, Error> {
        loop {
            let split = frame::split(&self.buffer).map_err(|e| Error::Lost(e.to_string()))?;
            if let Some((frame, len)) = split {
                let message = FromServer::decode(frame);
                self.buffer.drain(..len);
                return Ok(message?);
            }
            self.buffer.reserve(64 << 10);
            if self.stream.read_buf(&mut self.buffer).await? == 0 {
                let why = "it closed the connection";
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, why).into());
            }
        }
    }
}
