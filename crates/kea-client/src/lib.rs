//! The other end of the server: finds it, connects, and asks. The command line uses it, and the
//! app will.

mod profile;

use std::fmt;
use std::io;
use std::path::Path;
use std::time::Duration;

pub use kea_protocol::client::{Ask, Called, Command, Commands, Field, Kind, Role};
use kea_protocol::client::{FromServer, Hello, RequestId, VERSIONS, read_result};
use kea_protocol::frame::{self, Malformed};
use kea_protocol::hello::Agreement;
pub use kea_protocol::rpc::{Reason, Refused};
pub use kea_protocol::state::{Axis, Content, Layout, Pane, Project};
pub use kea_protocol::text::Text;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

pub use profile::{Profile, home};

/// How long the server has for its hello.
const HELLO: Duration = Duration::from_secs(5);

/// A connection to a server that speaks a version that we know.
pub struct Connection {
    stream: UnixStream,
    buffer: Vec<u8>,
    last: u64,
}

#[derive(Debug)]
pub enum Error {
    /// Nothing listens there.
    NoServer,
    /// The server must be updated.
    ServerTooOld,
    /// This program must be updated.
    ServerTooNew,
    /// The connection ended, or the server says what makes no sense.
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
            Error::Lost(why) => write!(f, "lost the Kea server: {why}"),
            Error::Refused(refused) => write!(f, "{}", refused.why),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Lost(e.to_string())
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
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => Error::NoServer,
                _ => e.into(),
            })?;
        let mut connection = Connection {
            stream,
            buffer: Vec::new(),
            last: 0,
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

    pub async fn call(
        &mut self,
        command: String,
        args: serde_json::Map<String, serde_json::Value>,
    ) -> Result<Called, Error> {
        self.ask(&Ask::CallCommand { command, args }).await
    }

    async fn ask<T: serde::de::DeserializeOwned>(&mut self, ask: &Ask) -> Result<T, Error> {
        self.last += 1;
        let asked = RequestId::Number(self.last);
        self.write(ask.encode(&asked)).await?;
        loop {
            match self.next().await? {
                FromServer::Answer { id, result } if id == asked => {
                    return Ok(read_result(result)?);
                }
                // Only one request is ever open, so it is about this one, also without an ID.
                FromServer::Refused(refused) => return Err(Error::Refused(refused)),
                _ => {}
            }
        }
    }

    async fn write(&mut self, frame: Result<Vec<u8>, frame::TooLong>) -> Result<(), Error> {
        let frame = frame.map_err(|e| Error::Lost(e.to_string()))?;
        Ok(self.stream.write_all(&frame).await?)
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
                return Err(Error::Lost("it closed the connection".to_owned()));
            }
        }
    }
}
