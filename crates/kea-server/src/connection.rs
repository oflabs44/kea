//! One client. Its task reads a request, does it, and writes the answer, one after the other. So a
//! client that does not read stops only itself, and nothing piles up for it. A command that waits
//! for a worker runs beside that, and its answer comes when it is done.

use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::client::{
    self, Ask, Called, Commands, Event, FromClient, RequestId, encode_answer,
};
use kea_protocol::frame::{self, TooLong};
use kea_protocol::hello::{Agreement, Hello, Role};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::state::Position;
use kea_protocol::worker::Done;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use crate::core::{Core, Phase};
use crate::model::Refusal;

/// How long a client has for its hello.
const HELLO: Duration = Duration::from_secs(5);

const READ: usize = 64 << 10;

/// So many slow commands of one client run at the same time. Then it is not read.
const SLOW: usize = 16;

/// What the client gets without asking.
enum Subscription {
    None,
    /// It has everything up to here.
    From(Position),
}

struct Connection {
    core: Arc<Core>,
    stream: UnixStream,
    /// What came and is not read yet.
    buffer: Vec<u8>,
    agreement: Agreement,
    subscription: Subscription,
    revisions: watch::Receiver<u64>,
    slow: Slow,
}

type Finished = (RequestId, Result<Called, Refusal>);

/// The slow commands of this client. They go on when it goes, so that none is half done.
struct Slow {
    open: usize,
    tell: mpsc::Sender<Finished>,
    done: mpsc::Receiver<Finished>,
}

/// Serves a client until it goes, or until it says something after which nobody knows where the
/// next frame starts.
pub async fn serve(core: Arc<Core>, stream: UnixStream) {
    let (tell, done) = mpsc::channel(SLOW);
    let mut connection = Connection {
        slow: Slow {
            open: 0,
            tell,
            done,
        },
        revisions: core.revisions(),
        core,
        stream,
        buffer: Vec::new(),
        agreement: Agreement::TooOld,
        subscription: Subscription::None,
    };
    let greeted = tokio::time::timeout(HELLO, connection.greet()).await;
    if matches!(greeted, Ok(Ok(()))) {
        // An error says only that the client is gone or makes no sense. Both end here.
        let _ = connection.talk().await;
    }
}

/// Tells a client that the server has no place for it.
pub fn turn_away(stream: UnixStream) {
    let refused = Refused::<RequestId> {
        id: None,
        reason: Reason::NoRoom,
        why: "the server has too many connections".to_owned(),
    };
    // It never waits: a new socket has room for this, and the stream does not block.
    if let (Ok(frame), Ok(mut stream)) = (refused.encode(), stream.into_std()) {
        let _ = stream.write_all(&frame);
    }
}

impl Connection {
    async fn greet(&mut self) -> io::Result<()> {
        let hello = next(&mut self.stream, &mut self.buffer).await?;
        let FromClient::Hello(hello) = hello.map_err(refused_hello)? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        self.agreement = client::VERSIONS.agree(hello.versions);
        let hello = Hello {
            versions: client::VERSIONS,
            role: Role::Server,
            machine: self.core.machine.clone(),
            build: env!("CARGO_PKG_VERSION").to_owned(),
        };
        self.write(hello.encode()).await
    }

    async fn talk(&mut self) -> io::Result<()> {
        loop {
            let mut revisions = self.revisions.clone();
            let is_subscribed = matches!(self.subscription, Subscription::From(_));
            let (open, buffer, stream) = (self.slow.open, &mut self.buffer, &mut self.stream);
            // Each can be dropped at any moment without losing anything.
            let core = self.core.clone();
            let message = tokio::select! {
                message = next(stream, buffer), if open < SLOW => message,
                Some((id, called)) = self.slow.done.recv(), if open > 0 => {
                    self.slow.open -= 1;
                    self.done(id, called).await?;
                    continue;
                }
                _ = revisions.changed(), if is_subscribed => {
                    self.tell_changes().await?;
                    continue;
                }
                () = core.reaches(Phase::Closed), if open == 0 => return Ok(()),
            };
            let message = match message {
                Ok(message) => message,
                Err(e) => return self.last_answers(e).await,
            };
            match message {
                Err(refused) => self.write(refused.encode()).await?,
                Ok(FromClient::Hello(_)) => return Err(io::ErrorKind::InvalidData.into()),
                Ok(FromClient::Notification) => {}
                Ok(FromClient::Unknown { .. }) => {
                    let why = "this server does not know this kind of frame";
                    self.refuse(None, Reason::UnknownMessage, why).await?;
                }
                Ok(FromClient::Request { id, ask }) => self.answer(id, ask).await?,
            }
        }
    }

    /// A client can say that it asks nothing more, and still wait for answers.
    async fn last_answers(&mut self, e: io::Error) -> io::Result<()> {
        while e.kind() == io::ErrorKind::UnexpectedEof && self.slow.open > 0 {
            if let Some((id, called)) = self.slow.done.recv().await {
                self.slow.open -= 1;
                self.done(id, called).await?;
            }
        }
        Err(e)
    }

    async fn answer(&mut self, id: RequestId, ask: Ask) -> io::Result<()> {
        if !matches!(self.agreement, Agreement::Agreed { .. }) {
            let why = "the versions of the client and the server do not fit";
            return self.refuse(Some(id), Reason::Version, why).await;
        }
        let core = self.core.clone();
        match ask {
            Ask::ListCommands {} => {
                let commands = core.commands();
                self.done(id, Ok(Commands { commands })).await
            }
            Ask::DescribeCommand { command } => self.done(id, core.describe(&command)).await,
            Ask::CallCommand { command, args } if core.is_slow(&command) => {
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    let called = core.call(&command, args).await;
                    // The client can be gone.
                    let _ = tell.send((id, called)).await;
                });
                Ok(())
            }
            Ask::CallCommand { command, args } => {
                let called = core.call(&command, args).await;
                self.done(id, called).await
            }
            Ask::GetState {} => self.done(id, Ok(core.state())).await,
            Ask::Subscribe { after } => {
                self.done(id, Ok(Done {})).await?;
                self.revisions.borrow_and_update();
                self.tell(after).await
            }
            Ask::Unknown => {
                let why = "this server does not know this method";
                self.refuse(Some(id), Reason::UnknownMessage, why).await
            }
        }
    }

    async fn done(
        &mut self,
        id: RequestId,
        result: Result<impl Serialize, Refusal>,
    ) -> io::Result<()> {
        match result {
            Ok(result) => self.write(encode_answer(&id, &result)).await,
            Err(Refusal { reason, why }) => self.refuse(Some(id), reason, &why).await,
        }
    }

    async fn refuse(&mut self, id: Option<RequestId>, reason: Reason, why: &str) -> io::Result<()> {
        let why = why.to_owned();
        self.write(Refused { id, reason, why }.encode()).await
    }

    /// Several changes while a client was slow come as one.
    async fn tell_changes(&mut self) -> io::Result<()> {
        self.revisions.borrow_and_update();
        match std::mem::replace(&mut self.subscription, Subscription::None) {
            Subscription::From(after) => self.tell(Some(after)).await,
            Subscription::None => Ok(()),
        }
    }

    async fn tell(&mut self, after: Option<Position>) -> io::Result<()> {
        let changed = self.core.since(after.as_ref());
        self.subscription = Subscription::From(changed.position.clone());
        self.write(Event::Changed(changed).encode()).await
    }

    async fn write(&mut self, frame: Result<Vec<u8>, TooLong>) -> io::Result<()> {
        // The state has a limit that keeps every message below its own.
        let frame = frame.map_err(io::Error::other)?;
        self.stream.write_all(&frame).await
    }
}

/// The next frame, or the refusal of one that makes no sense. An error ends the connection.
async fn next(
    stream: &mut UnixStream,
    buffer: &mut Vec<u8>,
) -> io::Result<Result<FromClient, Refused<RequestId>>> {
    loop {
        if let Some((frame, len)) = frame::split(buffer).map_err(io::Error::other)? {
            let message = FromClient::decode(frame).map_err(Refused::from);
            buffer.drain(..len);
            return Ok(message);
        }
        buffer.reserve(READ);
        if stream.read_buf(buffer).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
}

fn refused_hello(refused: Refused<RequestId>) -> io::Error {
    io::Error::other(refused.why)
}
