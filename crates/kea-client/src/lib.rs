//! The other end of the server: finds it, connects, and asks. The command line uses it, and the
//! app will.
//!
//! A [`Connection`] is a handle: one task reads and writes ([`task`]), and every copy of the handle
//! can ask, follow the changes, and show terminals ([`Stream`]), all at the same time. It goes to a
//! server of this machine, or over SSH to one of another [`Machine`].

mod copy;
pub mod dropped;
mod keys;
pub mod look;
mod machine;
mod pick;
mod profile;
mod settings;
mod ssh;
mod stream;
mod task;
pub mod theme;
pub mod words;

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
pub use kea_protocol::agent::Harness;
pub use kea_protocol::client::{
    Ask, Called, Cells, Changed, Colours, Command, Commands, Connections, Draws, EARLIER_ROWS,
    Earlier, EditorRoom, Field, FromMachine, Highlight, ImageStep, Kind, LinkIs, Look, MOST_COPIED,
    MachineLink, PaneImage, PaneName, PickRow, PickSource, PickState, Picked, Plugin, PluginState,
    Register, Role, ToMachine, Tried, Tries, Turn, TurnEnd, same_host,
};
use kea_protocol::client::{
    FromServer, Hello, ImagePiece, MOST_DROPPED, RequestId, StreamId, Tell, VERSIONS,
};
pub use kea_protocol::conversation;
use kea_protocol::frame::{self, Malformed};
pub use kea_protocol::hello::MachineId;
use kea_protocol::hello::{self, Agreement};
use kea_protocol::rpc;
pub use kea_protocol::rpc::{Cause, Reason};
pub use kea_protocol::state::{
    Action, After, Agent, AgentRole, Asked, Axis, Comment, CommentId, CommentState, Computer,
    Content, Diagnosis, Direction, Doubt, Editor, EditorView, Entry, EntryKind, FarProject,
    FooterWord, Giver, Guest, Helps, HiddenPane, Holds, Label, Layout, Level, Life, Need,
    Notification, NotificationState, Owner, PAGE_ICONS, Pane, PaneId, PaneStatus, Part, Place,
    Places, PluginPage, PluginView, Position, Project, ProjectId, ProjectKey, Question, QuestionId,
    Reported, Ring, ScreenState, Section, Seen, Selected, Selection, Sender, Severity, Spot, Stage,
    Status as ProgramStatus, Tab, TabId, Task, TaskState, Terminal, There, Truth, View, WaitsFor,
    Wanted, Watch, Who, Worker, WorkerState, with_worker,
};
pub use kea_protocol::text::Text;
use kea_protocol::worker::Done;
pub use kea_protocol::worker::{Exit, ProgramId, Size};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

pub use copy::StateCopy;
pub use keys::{Calls, KeysFile, NewPane, Placed, Wrong};
use machine::AtHome;
pub use machine::{Contact, Lent, Link, Machine, Start, Status, lasted};
pub use pick::Pick;
pub use profile::{Profile, home};
pub use settings::{Allows, Settings, Variables, name_of};
pub use stream::{Before, Clipboard, EditorStream, Input, News, Output, Stream, Wish};
use task::{Carrier, Job, Listener, Shared};

/// Where a command wants the window to go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Goes {
    Tab(TabId),
    /// `board`, `settings`, or the name of a plugin. `None`: back from the page that shows.
    Page {
        page: Option<String>,
        /// The page of a plugin switches to it.
        account: Option<String>,
    },
}

/// A command that the server did not do.
pub type Refused = rpc::Refused<RequestId>;

/// How long the server has for its hello.
const HELLO: Duration = Duration::from_secs(5);

/// A connection to a server that speaks a version that we know. It closes with the last copy, and
/// the last stream of it.
#[derive(Clone)]
pub struct Connection {
    jobs: mpsc::UnboundedSender<Job>,
    shared: Arc<Shared>,
    /// Which Kea it is.
    machine: MachineId,
}

/// The changes of the state, for the one who subscribed.
pub struct Changes(Connection);

#[derive(Debug)]
pub enum Error {
    /// Nothing listens there, or what did is just ending: it closed the connection before its hello,
    /// or before it read what was asked. Nothing was done, so it can be asked again.
    NoServer,
    /// No address of a machine led to its server. Nothing was done.
    Unreachable(String),
    /// `ssh` was not let in. Nothing was done.
    SignInRefused(String),
    /// Another Kea answers in the place of the one that was there before. Nothing was done.
    WrongMachine(String),
    /// The server must be updated.
    ServerTooOld(Theirs),
    /// This program must be updated.
    ServerTooNew(Theirs),
    /// The connection ended. Nobody knows if the last request was done.
    Ended(io::Error),
    /// The server says what makes no sense, or nothing.
    Lost(String),
    /// The server understood, and said no.
    Refused(Refused),
}

/// What the server says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theirs {
    versions: hello::Versions,
    build: String,
}

impl fmt::Display for Theirs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Theirs { versions, build } = self;
        write!(
            f,
            "it is {build} and speaks the versions {} to {} of the protocol, and this program is {} \
             and speaks {} to {}",
            versions.oldest(),
            versions.version(),
            env!("CARGO_PKG_VERSION"),
            VERSIONS.oldest(),
            VERSIONS.version(),
        )
    }
}

impl Error {
    /// The connection or the server is gone, and a new one can go on.
    pub fn is_lost(&self) -> bool {
        match self {
            Error::NoServer | Error::Ended(_) => true,
            Error::Refused(refused) => refused.reason == Reason::Stopped,
            _ => false,
        }
    }

    /// The server there does not know what was asked, or is too old for this program.
    pub fn is_too_old(&self) -> bool {
        match self {
            Error::ServerTooOld(_) => true,
            Error::Refused(refused) => refused.reason == Reason::UnknownMessage,
            _ => false,
        }
    }

    /// Only an update of one side helps.
    fn needs_update(&self) -> bool {
        matches!(self, Error::ServerTooOld(_) | Error::ServerTooNew(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoServer => write!(f, "no Kea server runs"),
            Error::Unreachable(why) | Error::SignInRefused(why) | Error::WrongMachine(why) => {
                write!(f, "{why}")
            }
            Error::ServerTooOld(theirs) => {
                write!(f, "the Kea server is too old for this program: {theirs}")
            }
            Error::ServerTooNew(theirs) => {
                write!(f, "this program is too old for the Kea server: {theirs}")
            }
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
        let mut buffer = Vec::new();
        let greeted = greet(&mut stream, &mut buffer, role, Expects::Hello, true);
        match tokio::time::timeout(HELLO, greeted).await {
            Ok(Ok(hello)) => {
                let machine = hello.machine;
                Ok(Connection::begin(
                    stream,
                    buffer,
                    Carrier::Socket,
                    machine,
                    None,
                ))
            }
            Ok(Err(Error::Ended(_))) => Err(Error::NoServer),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(Error::Lost("it does not answer".to_owned())),
        }
    }

    /// After the hellos. `buffer`: what came after that of the server.
    fn begin(
        stream: UnixStream,
        buffer: Vec<u8>,
        carrier: Carrier,
        machine: MachineId,
        home: Option<AtHome>,
    ) -> Connection {
        let (jobs, todo) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared::default());
        let task = task::Task::new(
            stream,
            carrier,
            buffer,
            todo,
            jobs.downgrade(),
            shared.clone(),
            home,
        );
        tokio::spawn(task.run());
        Connection {
            jobs,
            shared,
            machine,
        }
    }

    /// Which Kea it is.
    pub fn identity(&self) -> &MachineId {
        &self.machine
    }

    /// Whether nothing came from another machine for 2 seconds, although it says something each second.
    /// After 5, the connection ends. Always false on this machine.
    pub fn silent(&self) -> watch::Receiver<bool> {
        self.shared.silent.subscribe()
    }

    /// Where a command wants the window to go. Only the last one counts.
    pub fn shows(&self) -> watch::Receiver<Option<Goes>> {
        self.shared.shows.subscribe()
    }

    /// What commands want of the large image in the window, from now on.
    pub fn image_steps(&self) -> broadcast::Receiver<ImageStep> {
        self.shared.images.0.subscribe()
    }

    /// What commands want to open in the window, from now on: addresses and whole paths. Of a file, also what it is.
    pub fn links(&self) -> broadcast::Receiver<(String, Option<LinkIs>)> {
        self.shared.links.0.subscribe()
    }

    /// A file of the computer of the server. `percent` hears how much is here. An error is for the person.
    pub async fn file(&self, file: Text, percent: impl Fn(u64)) -> Result<Vec<u8>, String> {
        let mut all = Vec::new();
        loop {
            let (file, from) = (file.clone(), all.len() as u64);
            let piece = self.ask(Ask::LinkPiece { file, from }).await;
            let piece: ImagePiece = piece.map_err(|error| match error {
                Error::Refused(refused) if refused.reason == Reason::UnknownMessage => {
                    "the Kea there is too old to give files. Update it there".to_owned()
                }
                error => error.to_string(),
            })?;
            let bytes = BASE64_STANDARD.decode(piece.bytes);
            let bytes = bytes.map_err(|e| e.to_string())?;
            let whole = (from + bytes.len() as u64).saturating_add(piece.more);
            if whole > MOST_DROPPED {
                let most = MOST_DROPPED >> 20;
                return Err(format!("it has more than {most} MB"));
            }
            if bytes.is_empty() && piece.more > 0 {
                return Err("it changed meanwhile".to_owned());
            }
            all.extend(bytes);
            if piece.more == 0 {
                return Ok(all);
            }
            percent(all.len() as u64 * 100 / whole);
        }
    }

    /// Which machines are connected with the server.
    pub async fn connections(&self) -> Result<Connections, Error> {
        self.ask(Ask::Connections { reached: None }).await
    }

    /// The server tries at once to connect with this machine, or with all, and says what became of it.
    pub async fn connect_machines(&self, name: Option<String>) -> Result<Tries, Error> {
        self.ask(Ask::Connect { name }).await
    }

    /// Every command of the server.
    pub async fn commands(&self) -> Result<Vec<Command>, Error> {
        let commands: Commands = self.ask(Ask::ListCommands {}).await?;
        Ok(commands.commands)
    }

    /// Says that this program runs in a pane of another machine than the server. Before all else.
    pub async fn calls_from(&self, there: There) -> Result<(), Error> {
        let _: Done = self.ask(Ask::Caller(there)).await?;
        Ok(())
    }

    /// The command is done also when this is dropped, unless the connection ends first.
    pub async fn call(
        &self,
        command: String,
        args: serde_json::Map<String, serde_json::Value>,
    ) -> Result<Called, Error> {
        self.ask(Ask::CallCommand { command, args }).await
    }

    /// Says how the window looks, for the programs that ask.
    pub fn looks(&self, look: Look) {
        // When the connection ended, the next one says it.
        let _ = self.jobs.send(Job::Tell(Tell::Look(look)));
    }

    /// From now on, the [`Changes`] give each change after this position, and first one that says
    /// what is now. Without a position, the first one has everything. Once for each connection:
    /// two would take the changes from each other.
    pub async fn subscribe(&self, after: Option<Position>) -> Result<Changes, Error> {
        let Done {} = self.ask(Ask::Subscribe { after }).await?;
        Ok(Changes(self.clone()))
    }

    /// The same with only the projects of the account.
    pub async fn subscribe_account(&self, after: Option<Position>) -> Result<Changes, Error> {
        let Done {} = self.ask(Ask::SubscribeAccount { after }).await?;
        Ok(Changes(self.clone()))
    }

    /// The turns of agents that end from now on. They come only with [`Changes`], and an older server says none.
    pub fn turns(&self) -> broadcast::Receiver<Turn> {
        self.shared.turns.0.subscribe()
    }

    /// Shows the terminal of a pane. `size`: that of this client, or nothing for one that only
    /// looks. `from`: the pane that this program runs in, as in `KEA_PANE`.
    pub async fn attach(
        &self,
        pane: PaneName,
        size: Option<Size>,
        from: Option<String>,
    ) -> Result<Stream, Error> {
        let (stream, _) = self.open_stream(task::attach(pane, size, from)).await?;
        Ok(stream)
    }

    /// Shows the editor of a pane. `room`: that of this client, or nothing for one that only looks. `draws`: what it
    /// draws itself.
    pub async fn attach_editor(
        &self,
        pane: PaneName,
        room: Option<EditorRoom>,
        draws: Vec<Draws>,
    ) -> Result<EditorStream, Error> {
        let ask = move |stream| Ask::AttachEditor {
            stream,
            pane,
            room,
            draws,
        };
        let (stream, wishes) = self.open_stream(Box::new(ask)).await?;
        Ok(EditorStream::new(stream, wishes))
    }

    async fn open_stream(
        &self,
        ask: Box<dyn FnOnce(StreamId) -> Ask + Send>,
    ) -> Result<(Stream, mpsc::UnboundedReceiver<Wish>), Error> {
        let (tell_news, news) = mpsc::unbounded_channel();
        let (tell_taken, taken) = watch::channel(0);
        let (tell_wishes, wishes) = mpsc::unbounded_channel();
        let listener = Listener {
            news: tell_news,
            taken: tell_taken,
            wishes: tell_wishes,
        };
        let open = self.wait(|answer| Job::Attach {
            ask,
            listener,
            answer,
        });
        let stream = Stream::new(open.await?, news, taken, self.shared.clone());
        Ok((stream, wishes))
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
        let Changes(Connection { jobs, shared, .. }) = self;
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

/// What can come before the hello of the server.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expects {
    Hello,
    /// First what the startup files of a far shell print.
    Noise,
}

/// The two hellos. When the connection ended before that of the server, it is [`Error::Ended`], and
/// `buffer` has what came in its place. `here`: the server is certainly that of this machine.
async fn greet(
    stream: &mut UnixStream,
    buffer: &mut Vec<u8>,
    role: Role,
    expects: Expects,
    here: bool,
) -> Result<hello::Hello, Error> {
    let hello = Hello {
        versions: VERSIONS,
        role,
        build: env!("CARGO_PKG_VERSION").to_owned(),
        here,
    };
    let hello = hello.encode().map_err(|e| Error::Lost(e.to_string()))?;
    // A server without a place for us says so and closes, maybe before this is written. So what it
    // said counts first.
    let said = stream.write_all(&hello).await;
    let theirs = match first(stream, buffer, expects).await {
        Ok(FromServer::Hello(hello)) => hello,
        Ok(FromServer::Refused(refused)) => return Err(Error::Refused(refused)),
        Ok(_) => return Err(Error::Lost("it did not say hello".to_owned())),
        Err(Error::Ended(e)) => return Err(Error::Ended(e)),
        Err(e) => return Err(said.err().map_or(e, Error::Ended)),
    };
    let (versions, build) = (theirs.versions, theirs.build.clone());
    match VERSIONS.agree(versions) {
        Agreement::Agreed { .. } => Ok(theirs),
        Agreement::TooOld => Err(Error::ServerTooOld(Theirs { versions, build })),
        Agreement::TooNew => Err(Error::ServerTooNew(Theirs { versions, build })),
    }
}

/// The most noise that is skipped.
const MOST_NOISE: usize = 64 << 10;

/// The first message, before there is a task.
async fn first(
    stream: &mut UnixStream,
    buffer: &mut Vec<u8>,
    expects: Expects,
) -> Result<FromServer, Error> {
    loop {
        if expects == Expects::Hello || skip_noise(buffer) {
            let split = frame::split(buffer).map_err(|e| Error::Lost(e.to_string()))?;
            if let Some((frame, len)) = split {
                let message = FromServer::decode(frame);
                buffer.drain(..len);
                return Ok(message?);
            }
        } else if buffer.len() > MOST_NOISE {
            let why = "something else than Kea answers there: the startup files of the shell print too \
                       much, or without an end";
            return Err(Error::Unreachable(why.to_owned()));
        }
        if stream.read_buf(buffer).await? == 0 {
            let why = "it closed the connection";
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, why).into());
        }
    }
}

/// Whether the first frame begins in the buffer, which then begins with it. A first frame is a hello or a
/// refusal: JSON of less than 64 KiB. Its length has zero bytes in front, and text has none.
fn skip_noise(buffer: &mut Vec<u8>) -> bool {
    let begins = |at: &[u8]| matches!(at, [0, 0, _, _, hello::KIND | rpc::KIND, b'{']);
    match buffer.windows(6).position(begins) {
        Some(at) => {
            buffer.drain(..at);
            true
        }
        None => false,
    }
}
