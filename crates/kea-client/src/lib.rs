//! The other end of the server: finds it, connects, and asks. The command line uses it, and the
//! app will.
//!
//! A [`Connection`] is a handle: one task reads and writes ([`task`]), and every copy of the handle
//! can ask, follow the changes, and show terminals ([`Stream`]), all at the same time.

mod copy;
mod profile;
mod stream;
mod task;

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

pub use kea_protocol::client::{
    Ask, Called, Changed, Command, Commands, Field, Kind, PaneName, Role,
};
use kea_protocol::client::{FromServer, Hello, RequestId, VERSIONS};
use kea_protocol::frame::{self, Malformed};
use kea_protocol::hello::Agreement;
pub use kea_protocol::rpc::{Reason, Refused};
pub use kea_protocol::state::{
    Axis, Content, Layout, Life, Pane, PaneId, Position, Project, ProjectId, ScreenState, TabId,
    Terminal, Worker, WorkerState,
};
pub use kea_protocol::text::Text;
use kea_protocol::worker::Done;
pub use kea_protocol::worker::{Exit, Size};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};

pub use copy::StateCopy;
pub use profile::{Profile, home};
pub use stream::{Input, News, Output, Stream};
use task::{Job, Listener, Shared, Task};

/// How long the server has for its hello.
const HELLO: Duration = Duration::from_secs(5);

/// A connection to a server that speaks a version that we know. It closes with the last copy, and
/// the last stream of it.
#[derive(Clone)]
pub struct Connection {
    jobs: mpsc::UnboundedSender<Job>,
    shared: Arc<Shared>,
}

/// The changes of the state, for the one who subscribed.
pub struct Changes(Connection);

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
    /// Needs a tokio runtime, which then has the task of the connection.
    pub async fn open(socket: &Path, role: Role) -> Result<Connection, Error> {
        let mut stream = UnixStream::connect(socket)
            .await
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound
                | io::ErrorKind::ConnectionRefused
                // It ended before it accepted this one.
                | io::ErrorKind::ConnectionReset
                // On macOS.
                | io::ErrorKind::NotConnected => Error::NoServer,
                _ => e.into(),
            })?;
        let build = env!("CARGO_PKG_VERSION").to_owned();
        let hello = Hello {
            versions: VERSIONS,
            role,
            build,
        };
        let hello = hello.encode().map_err(|e| Error::Lost(e.to_string()))?;
        // A server without a place for us says so and closes, maybe before this is written. So
        // what it said counts first.
        let said = stream.write_all(&hello).await;
        let mut buffer = Vec::new();
        let theirs = match tokio::time::timeout(HELLO, first(&mut stream, &mut buffer)).await {
            Ok(Ok(FromServer::Hello(hello))) => hello.versions,
            Ok(Ok(FromServer::Refused(refused))) => return Err(Error::Refused(refused)),
            Ok(Ok(_)) => return Err(Error::Lost("it did not say hello".to_owned())),
            Ok(Err(Error::Ended(_))) => return Err(Error::NoServer),
            Ok(Err(e)) => return Err(said.err().map_or(e, Error::Ended)),
            Err(_) => return Err(Error::Lost("it does not answer".to_owned())),
        };
        match VERSIONS.agree(theirs) {
            Agreement::Agreed { .. } => {}
            Agreement::TooOld => return Err(Error::ServerTooOld),
            Agreement::TooNew => return Err(Error::ServerTooNew),
        }
        let (jobs, todo) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared::default());
        let task = Task::new(stream, buffer, todo, jobs.downgrade(), shared.clone());
        tokio::spawn(task.run());
        Ok(Connection { jobs, shared })
    }

    /// Every command of the server.
    pub async fn commands(&self) -> Result<Vec<Command>, Error> {
        let commands: Commands = self.ask(Ask::ListCommands {}).await?;
        Ok(commands.commands)
    }

    /// The command is done also when this is dropped, unless the connection ends first.
    pub async fn call(
        &self,
        command: String,
        args: serde_json::Map<String, serde_json::Value>,
    ) -> Result<Called, Error> {
        self.ask(Ask::CallCommand { command, args }).await
    }

    /// From now on, the [`Changes`] give each change after this position, and first one that says
    /// what is now. Without a position, the first one has everything. Once for each connection:
    /// two would take the changes from each other.
    pub async fn subscribe(&self, after: Option<Position>) -> Result<Changes, Error> {
        let Done {} = self.ask(Ask::Subscribe { after }).await?;
        Ok(Changes(self.clone()))
    }

    /// Shows the terminal of a pane. `size`: that of this client, or nothing for one that only
    /// looks. `from`: the pane that this program runs in, as in `KEA_PANE`.
    pub async fn attach(
        &self,
        pane: PaneName,
        size: Option<Size>,
        from: Option<String>,
    ) -> Result<Stream, Error> {
        let (tell_news, news) = mpsc::unbounded_channel();
        let (tell_taken, taken) = watch::channel(0);
        let listener = Listener {
            news: tell_news,
            taken: tell_taken,
        };
        let ask = task::attach(pane, size, from);
        let open = self.wait(|answer| Job::Attach {
            ask,
            listener,
            answer,
        });
        Ok(Stream::new(open.await?, news, taken, self.shared.clone()))
    }

    async fn ask<T: serde::de::DeserializeOwned>(&self, ask: Ask) -> Result<T, Error> {
        task::read(self.wait(|answer| Job::Ask(ask, answer)).await?)
    }

    async fn wait<T>(&self, job: impl FnOnce(task::Answer<T>) -> Job) -> Result<T, Error> {
        let (answer, answered) = oneshot::channel();
        if self.jobs.send(job(answer)).is_err() {
            return Err(self.shared.ended());
        }
        answered.await.unwrap_or_else(|_| Err(self.shared.ended()))
    }
}

impl Changes {
    /// Waits for the next change. Several that came since the last one are one. It can be dropped
    /// at any moment without losing one.
    pub async fn next(&mut self) -> Result<Changed, Error> {
        let Changes(Connection { jobs, shared }) = self;
        loop {
            if let Some(changed) = shared.changes.take() {
                return Ok(changed);
            }
            if jobs.is_closed() {
                return Err(shared.ended());
            }
            shared.changes.came.notified().await;
        }
    }
}

/// The first message, before there is a task.
async fn first(stream: &mut UnixStream, buffer: &mut Vec<u8>) -> Result<FromServer, Error> {
    loop {
        let split = frame::split(buffer).map_err(|e| Error::Lost(e.to_string()))?;
        if let Some((frame, len)) = split {
            let message = FromServer::decode(frame);
            buffer.drain(..len);
            return Ok(message?);
        }
        if stream.read_buf(buffer).await? == 0 {
            let why = "it closed the connection";
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, why).into());
        }
    }
}
