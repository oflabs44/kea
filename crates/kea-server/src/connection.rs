//! One client. Its task reads, does what is asked, and writes, and no part of that waits for
//! another: a key gets through while output goes out. What the client does not take has a limit:
//! answers stop the reading of requests, and the streams drop output ([`crate::streams`]). A command
//! that waits for a worker runs beside that, and its answer comes when it is done.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use kea_protocol::client::{
    self, ALIVE_EVERY, ALIVE_MISSED, Ask, Called, Commands, DROP_PIECE, Draws, DropId, Earlier,
    EditorRoom, Event, FromClient, ImagePiece, Level, Look, PICK_BYTES, PICK_ROWS, PaneName,
    PickSource, PickState, Picked, Piece, RequestId, StreamId, Tell, Tries, Turn, encode_answer,
};
use kea_protocol::frame::{self, TooLong};
use kea_protocol::hello::{Agreement, Hello, MachineId, Role};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::state::{
    Notification, PaneId, PaneStatus, PluginView, Position, Project, ProjectId, Task, There,
};
use kea_protocol::worker::{Done, Size};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Notify, broadcast, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, Interval, MissedTickBehavior, interval, sleep_until};

use crate::core::{Core, Phase, Takes};
use crate::dropped::{self, Copying};
use crate::editor::Editor;
use crate::engine::Terminal;
use crate::hears::{HEARS, HeardFolders, Hears, Named};
use crate::links;
use crate::messages::{CALLER, Caller};
use crate::model::{Model, ProjectRef, Refusal};
use crate::nvim::Nvim;
use crate::pick::given::{Given, What};
use crate::pick::{self, Pick};
use crate::plugin::view;
use crate::streams::{Next, Source, Stream};
use crate::{commands, comments, levels, review, sys};

/// How long a client has for its hello.
const HELLO: Duration = Duration::from_secs(5);

const READ: usize = 64 << 10;

/// So many slow commands of one client run at the same time. Then it is not read.
const SLOW: usize = 16;

/// So many commands of one client wait for the end of a program at the same time.
const MOST_WAITING: usize = 256;

/// So many bytes can wait for a client that does not take its answers. Then it is not read. One
/// more answer can come on top, and those of the slow commands.
const MOST_WAITS: usize = 1 << 20;

/// So many panes can one client show, because each can keep some output for it.
const MOST_STREAMS: usize = 256;
/// So many drops of one client can be on their way at once.
const MOST_DROPS: usize = 16;

/// What the client gets without asking.
enum Subscription {
    None,
    /// It has everything up to here that this level may see.
    From(Position, Level),
}

/// What the client can still do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Talks,
    /// It asks nothing more, but can still take the answers.
    OnlyListens,
    /// The server stops. The client gets its last answers, and hears that its streams are over.
    Closes,
}

struct Connection {
    core: Arc<Core>,
    /// Of this server only.
    id: u64,
    caller: Caller,
    reader: OwnedReadHalf,
    /// What came and is not read yet.
    buffer: Vec<u8>,
    writer: OwnedWriteHalf,
    out: Out,
    agreement: Agreement,
    stage: Stage,
    subscription: Subscription,
    revisions: watch::Receiver<u64>,
    /// What commands want of windows, each with its client.
    tells: broadcast::Receiver<(u64, Event)>,
    turns: broadcast::Receiver<Turn>,
    slow: Slow,
    /// The commands that only wait. They end with this.
    waits: JoinSet<(RequestId, Result<Called, Refusal>)>,
    streams: Shows,
    /// The picker that is open. Its rows wake the connection as a stream does.
    pick: Option<Pick>,
    /// What the last picker shows.
    pick_of: (PickSource, Option<ProjectId>),
    /// The files that the client copies here, by the number of the drop. One is not here while a piece of it is written.
    drops: HashMap<u64, Copying>,
    /// The highest number of a drop.
    last_drop: u64,
    /// As the client said it. A command line has none.
    look: Option<Look>,
    alive: Alive,
    /// Only for a client from another machine: somebody here wants a connection from there.
    wanted: Option<broadcast::Receiver<()>>,
    is_window: bool,
    /// It says that it is one. Of a computer of the account, it is no [`Connection::is_window`].
    is_app: bool,
    /// Of a connection that came backwards, until its caller said its pane: the only Kea that it can be.
    unnamed: Option<MachineId>,
    /// Of the account only, from the first time that it subscribed to that.
    hears: Hears,
}

/// What becomes of a connection when its talk is over.
enum After {
    Ends,
    /// The server of this machine lent it to us.
    Lends(There),
    /// Its bytes go to and from this connection from now on.
    Joins(crate::far::Use),
}

/// Whether the client is still there. Only one that says so itself is asked for it: one on this
/// machine closes its socket when it ends.
#[derive(Default)]
struct Alive {
    /// From its first word about it.
    every: Option<Interval>,
    /// Some bytes came since the last time.
    heard: bool,
    /// So many times nothing came. Not a time: this counts only while the server reads.
    missed: u32,
}

impl Alive {
    fn begin(&mut self) {
        self.every.get_or_insert_with(|| {
            let mut every = interval(ALIVE_EVERY);
            every.set_missed_tick_behavior(MissedTickBehavior::Delay);
            every
        });
    }

    /// Whether it is gone. `reads`: whether it could be heard.
    fn missed(&mut self, reads: bool) -> bool {
        self.missed = match std::mem::take(&mut self.heard) || !reads {
            true => 0,
            false => self.missed + 1,
        };
        self.missed >= ALIVE_MISSED
    }
}

/// The next time to look. It can be dropped at any moment.
async fn tick(every: &mut Option<Interval>) {
    match every {
        Some(every) => drop(every.tick().await),
        None => std::future::pending().await,
    }
}

/// The next wish for a connection. It can be dropped at any moment.
async fn is_wanted(wanted: &mut Option<broadcast::Receiver<()>>) {
    match wanted {
        // One that was missed is one too, and the sender lives as long as the server.
        Some(wanted) => drop(wanted.recv().await),
        None => std::future::pending().await,
    }
}

/// What goes to the client next.
#[derive(Default)]
struct Out {
    bytes: Vec<u8>,
    written: usize,
}

impl Out {
    fn waits(&self) -> usize {
        self.bytes.len() - self.written
    }

    fn push(&mut self, frame: Vec<u8>) {
        if self.waits() == 0 {
            // This also gives the room of a large answer back.
            (self.bytes, self.written) = (frame, 0);
        } else {
            self.bytes.extend(frame);
        }
    }
}

/// The terminals that the client shows.
#[derive(Default)]
struct Shows {
    /// Whose turn it is comes first.
    turns: VecDeque<Arc<Stream>>,
    /// The highest number that the client used.
    last: Option<StreamId>,
    /// The one that the client typed in last. It has every second turn, so that no echo waits for
    /// the output of all others, and so that it does not stop them either.
    typed: Option<StreamId>,
    typed_had_its_turn: bool,
    /// The Neovim of these restarts. Until the client asks for the pane again, it may not know that, and what it
    /// types is for the next Neovim.
    restarting: Vec<Arc<Stream>>,
    /// Something changed for one of them.
    wake: Arc<Notify>,
}

impl Shows {
    fn find(&self, id: StreamId) -> Option<&Arc<Stream>> {
        self.turns.iter().find(|stream| stream.id == id)
    }

    fn take(&mut self, id: StreamId) -> Option<Arc<Stream>> {
        let at = self.turns.iter().position(|stream| stream.id == id)?;
        self.turns.remove(at)
    }
}

enum Finished {
    Command(RequestId, Result<Called, Refusal>),
    Commands(RequestId, Commands),
    Connect(RequestId, Tries),
    /// The pane of a stream can be shown now, or not.
    Attach(RequestId, Attach, Result<(), Refusal>),
    Earlier(RequestId, Option<PaneName>, Result<Earlier, Refusal>),
    Image(RequestId, Option<PaneName>, Result<ImagePiece, Refusal>),
    LinkPiece(RequestId, Result<ImagePiece, Refusal>),
    /// Files that a client copies here can come now.
    BeginDrop(RequestId, Result<Copying, Refusal>),
    /// A piece of them is on the disk. The drop comes back until all are there.
    Dropped(RequestId, u64, Result<Option<Copying>, Refusal>),
    /// The same for an editor.
    AttachEditor {
        id: RequestId,
        stream: StreamId,
        room: Option<EditorRoom>,
        draws: Vec<Draws>,
        found: Result<(PaneId, Editor, Nvim), Refusal>,
    },
}

/// What a client wants to show.
struct Attach {
    stream: StreamId,
    pane: PaneName,
    size: Option<Size>,
    from: Option<String>,
}

/// The slow commands of this client. They go on when it goes, so that none is half done.
struct Slow {
    open: usize,
    tell: mpsc::Sender<Finished>,
    done: mpsc::Receiver<Finished>,
}

/// Serves a client until it goes, or until it says something after which nobody knows where the
/// next frame starts.
pub async fn serve(core: Arc<Core>, stream: UnixStream) {
    let process = (stream.peer_cred().ok()).and_then(|peer| peer.pid()?.try_into().ok());
    let caller = process.map_or(Caller::Unknown, |process| Caller::Process {
        process,
        came: sys::starts_now(),
        is_here: false,
    });
    run(core, stream, caller, None).await;
}

/// Serves what comes backwards over a connection that this server lent to the one with this name. It is a caller of
/// that machine from its first byte on, and nothing that it says makes it more.
pub async fn serve_back(core: Arc<Core>, stream: UnixStream, machine: MachineId, name: String) {
    let there = There {
        machine: machine.clone(),
        host: name,
        pane: None,
        name: None,
        app: None,
        project: None,
    };
    let caller = Caller::Machine(there, Level::Message);
    run(core, stream, caller, Some(machine)).await;
}

async fn run(core: Arc<Core>, stream: UnixStream, caller: Caller, unnamed: Option<MachineId>) {
    let (tell, done) = mpsc::channel(SLOW);
    let (reader, writer) = stream.into_split();
    let mut connection = Connection {
        slow: Slow {
            open: 0,
            tell,
            done,
        },
        waits: JoinSet::new(),
        revisions: core.revisions(),
        tells: core.told_windows(),
        turns: core.turns(),
        id: core.clients.fetch_add(1, Ordering::Relaxed),
        caller,
        core,
        reader,
        buffer: Vec::new(),
        writer,
        out: Out::default(),
        agreement: Agreement::TooOld,
        stage: Stage::Talks,
        subscription: Subscription::None,
        streams: Shows::default(),
        pick: None,
        pick_of: (PickSource::Unknown, None),
        drops: HashMap::new(),
        last_drop: 0,
        look: None,
        alive: Alive::default(),
        wanted: None,
        is_window: false,
        is_app: false,
        unnamed,
        hears: Hears::All,
    };
    let greeted = tokio::time::timeout(HELLO, connection.greet()).await;
    if !matches!(greeted, Ok(Ok(()))) {
        return;
    }
    let windows = usize::from(connection.is_window);
    connection
        .core
        .windows
        .fetch_add(windows, Ordering::Relaxed);
    // An error says only that the client is gone or makes no sense. Both end here.
    let after = connection.talk().await;
    connection
        .core
        .windows
        .fetch_sub(windows, Ordering::Relaxed);
    connection.detach_all();
    connection.core.forgets_look(connection.id);
    let Connection {
        core,
        reader,
        writer,
        buffer,
        ..
    } = connection;
    let Ok(mut stream) = reader.reunite(writer) else {
        return;
    };
    match after {
        Ok(After::Lends(there)) => crate::far::keep(&core, stream, buffer, there).await,
        Ok(After::Joins(mut used)) => {
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut stream, &mut used.stream) => {}
                () = core.reaches(Phase::Closed) => {}
            }
        }
        Ok(After::Ends) | Err(_) => {}
    }
}

/// Tells a client that the server has no place for it.
pub fn turn_away(stream: UnixStream) {
    let refused = Refused::<RequestId> {
        id: None,
        reason: Reason::NoRoom,
        cause: None,
        why: "the server has too many connections".to_owned(),
    };
    // It never waits: a new socket has room for this, and the stream does not block.
    if let (Ok(frame), Ok(mut stream)) = (refused.encode(), stream.into_std()) {
        let _ = stream.write_all(&frame);
    }
}

impl Connection {
    async fn greet(&mut self) -> io::Result<()> {
        let hello = next(&mut self.reader, &mut self.buffer, &mut self.alive.heard).await?;
        let FromClient::Hello(hello) = hello.map_err(refused_hello)? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        self.agreement = client::VERSIONS.agree(hello.versions);
        // A window is where the person sits, and this caller is on another machine.
        self.is_app = hello.role == client::Role::App;
        self.is_window = self.is_app && self.unnamed.is_none();
        if let Caller::Process { is_here, .. } = &mut self.caller {
            *is_here = hello.here;
        }
        let hello = Hello {
            versions: client::VERSIONS,
            role: Role::Server,
            machine: self.core.machine.clone(),
            build: env!("CARGO_PKG_VERSION").to_owned(),
        };
        self.write(hello.encode())
    }

    async fn talk(&mut self) -> io::Result<After> {
        loop {
            // Answers never wait for the output of a terminal, except for one frame.
            if self.out.waits() == 0
                && let Some(mut picked) = self.pick.as_ref().and_then(Pick::take)
            {
                if self.allowed(Level::Control).is_err()
                    || self.hears.hides_pick(&self.core, &self.pick_of)
                {
                    self.pick = None;
                    picked = Picked {
                        number: picked.number,
                        state: PickState::Failed,
                        total: 0,
                        rows: Vec::new(),
                        missing: Vec::new(),
                        says: None,
                    };
                }
                self.write(Event::Picked(picked).encode())?;
            }
            let pause = match self.out.waits() {
                0 => self.take_turns()?,
                _ => None,
            };
            let (open, waits) = (self.slow.open, self.out.waits());
            let is_last = self.stage != Stage::Talks;
            if is_last
                && open == 0
                && waits == 0
                && self.waits.is_empty()
                && self.streams.turns.is_empty()
            {
                return Ok(After::Ends);
            }
            let mut revisions = self.revisions.clone();
            let is_subscribed = matches!(self.subscription, Subscription::From(..));
            let Connection {
                core,
                id: own,
                tells,
                turns,
                reader,
                buffer,
                writer,
                out,
                slow,
                waits: waiting,
                streams,
                alive,
                wanted,
                ..
            } = self;
            let reads = !is_last && open < SLOW && waits < MOST_WAITS;
            // Each can be dropped at any moment without losing anything.
            let message = tokio::select! {
                written = writer.write(&out.bytes[out.written..]), if waits > 0 => {
                    match written? {
                        0 => return Err(io::ErrorKind::WriteZero.into()),
                        some => out.written += some,
                    }
                    continue;
                }
                message = next(reader, buffer, &mut alive.heard), if reads => message,
                Some(finished) = slow.done.recv(), if open > 0 => {
                    slow.open -= 1;
                    self.finish(finished)?;
                    continue;
                }
                Some(done) = waiting.join_next(), if waits < MOST_WAITS => {
                    // An error is a panic, and says nothing about whose it was.
                    let (id, called) = done.map_err(io::Error::other)?;
                    self.done(id, called)?;
                    continue;
                }
                // Several changes while a client is slow come as one.
                _ = revisions.changed(), if is_subscribed && waits == 0 => {
                    self.tell_changes()?;
                    continue;
                }
                told = tells.recv() => {
                    if let Ok((client, event)) = told && client == *own {
                        self.write(event.encode())?;
                    }
                    continue;
                }
                // A slow client misses the oldest of very many.
                turn = turns.recv(), if waits == 0 => {
                    if let Ok(turn) = turn && self.hears_turn(turn.pane) {
                        self.write(Event::Turn(turn).encode())?;
                    }
                    continue;
                }
                () = is_wanted(wanted) => {
                    self.write(Event::ConnectBack {}.encode())?;
                    continue;
                }
                () = streams.wake.notified() => continue,
                () = tick(&mut alive.every) => {
                    if self.alive.missed(reads) {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    if waits == 0 {
                        // Nothing else tells of a change of the settings.
                        if self.is_behind() || self.lost_its_level() {
                            self.tell_changes()?;
                        }
                        self.write(Event::Alive {}.encode())?;
                    }
                    continue;
                }
                () = sleep_until(pause.unwrap_or_else(Instant::now)), if pause.is_some() => continue,
                () = core.reaches(Phase::Closed), if self.stage != Stage::Closes => {
                    self.stage = Stage::Closes;
                    for stream in &self.streams.turns {
                        stream.stop();
                    }
                    continue;
                }
            };
            match message {
                Ok(message) => {
                    let after = match message {
                        Ok(FromClient::Request {
                            id,
                            ask: ask @ (Ask::Lend(_) | Ask::Join { .. }),
                        }) => self.hands_over(id, ask).await?,
                        message => {
                            self.hear(message).await?;
                            After::Ends
                        }
                    };
                    if !matches!(after, After::Ends) {
                        self.writer
                            .write_all(&self.out.bytes[self.out.written..])
                            .await?;
                        return Ok(after);
                    }
                }
                // A client can say that it asks nothing more, and still wait for answers.
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    self.stage = Stage::OnlyListens;
                    self.subscription = Subscription::None;
                    self.pick = None;
                    self.detach_all();
                    // Most likely nobody is there any more.
                    self.waits = JoinSet::new();
                }
                Err(e) => {
                    let out = &self.out;
                    self.writer.write_all(&out.bytes[out.written..]).await?;
                    return Err(e);
                }
            }
        }
    }

    fn end(&mut self, stream: StreamId, reason: Reason, why: String) -> io::Result<()> {
        self.detach(stream);
        let over = Event::Over {
            stream,
            reason,
            why,
        };
        self.write(over.encode())
    }

    /// Ends what is open of a pane that this connection hears no more of, such as when its project became local.
    fn end_hidden(&mut self) -> io::Result<()> {
        let (core, hears) = (&self.core, &self.hears);
        let is_hidden = |stream: &Arc<Stream>| hears.hides_pane(core, &stream.pane);
        self.drops
            .retain(|_, copying| !hears.hides_pane(core, &PaneName::Id(copying.pane())));
        self.streams.restarting.retain(|stream| !is_hidden(stream));
        let hidden = self.streams.turns.iter().filter(|stream| is_hidden(stream));
        let hidden: Vec<_> = hidden.map(|stream| stream.id).collect();
        for stream in hidden {
            let why = "there is no such pane".to_owned();
            self.end(stream, Reason::NoSuchPane, why)?;
        }
        Ok(())
    }

    /// Takes one frame from the streams. When none has one, this can give the moment to ask again.
    fn take_turns(&mut self) -> io::Result<Option<Instant>> {
        self.end_hidden()?;
        if !self.streams.turns.is_empty()
            && let Err(Refusal { reason, why, .. }) = self.allowed(Level::Read)
        {
            while let Some(stream) = self.streams.turns.front().map(|stream| stream.id) {
                self.end(stream, reason, why.clone())?;
            }
            return Ok(None);
        }
        let typed = self
            .streams
            .typed
            .filter(|_| !self.streams.typed_had_its_turn);
        let mut pause: Option<Instant> = None;
        // The one with the first turn is asked again in the round.
        for turn in 0..=self.streams.turns.len() {
            let stream = match turn {
                0 => typed.and_then(|typed| self.streams.find(typed).cloned()),
                _ => self.streams.turns.pop_front().inspect(|stream| {
                    self.streams.turns.push_back(stream.clone());
                }),
            };
            let Some(stream) = stream else { continue };
            match stream.next() {
                Next::Frame(frame) => {
                    self.streams.typed_had_its_turn = turn == 0;
                    self.write(frame)?;
                    return Ok(None);
                }
                Next::Picture(seen) => match &stream.source {
                    Source::Terminal(terminal) => {
                        (self.core.engine).show(terminal.clone(), seen, stream.clone());
                    }
                    // It wakes this again.
                    Source::Editor(shows) => shows.give_picture(&stream),
                },
                Next::Nothing(until) => {
                    pause = [pause, until].into_iter().flatten().min();
                }
                Next::Over(why) => {
                    if why == Some(Reason::Restarting) {
                        self.streams.restarting.push(stream.clone());
                    }
                    self.detach(stream.id);
                }
            }
        }
        self.streams.typed_had_its_turn = false;
        Ok(pause)
    }

    async fn hear(&mut self, message: Result<FromClient, Refused<RequestId>>) -> io::Result<()> {
        self.end_hidden()?;
        match message {
            Err(refused) => self.write(refused.encode()),
            Ok(FromClient::Hello(_)) => Err(io::ErrorKind::InvalidData.into()),
            Ok(FromClient::Tell(tell)) => {
                let changes = matches!(
                    tell,
                    Tell::Resize { .. } | Tell::ResizeEditor { .. } | Tell::Pasted { .. }
                );
                // A tell gets no answer, so what is not allowed only does nothing.
                if !changes || self.allowed(Level::Control).is_ok() {
                    self.listen(tell);
                }
                Ok(())
            }
            Ok(FromClient::Input(piece)) => {
                self.input(piece);
                Ok(())
            }
            Ok(FromClient::Unknown { .. }) => {
                let why = "this server does not know this kind of frame";
                self.refuse(None, Reason::UnknownMessage, why)
            }
            Ok(FromClient::Request { id, ask }) => self.answer(id, ask).await,
        }
    }

    /// A request after which this connection is no longer one of a client.
    async fn hands_over(&mut self, id: RequestId, ask: Ask) -> io::Result<After> {
        // A program of a pane could say that it is another machine, and a caller of one could go on to a third.
        let chain = CALLER.sync_scope(self.caller.clone(), Caller::chain);
        let local = |model: &Model| chain.iter().any(|id| model.pane_of_process(*id).is_some());
        // Also one that may only send, or has not said its pane yet.
        if matches!(self.caller, Caller::Machine(..))
            || self.unnamed.is_some()
            || !matches!(self.agreement, Agreement::Agreed { .. })
            || matches!(ask, Ask::Lend(_)) && self.core.look(local)
        {
            let why =
                "only a server of another machine lends a connection, and only one here takes it";
            self.refuse(Some(id), Reason::NotAllowed, why)?;
            return Ok(After::Ends);
        }
        match ask {
            Ask::Lend(there) => {
                self.done(id, Ok(Done {}))?;
                Ok(After::Lends(there))
            }
            Ask::Join { name, machine } => {
                match crate::far::join(&self.core, &name, machine.as_ref()).await {
                    Ok(used) => {
                        self.done(id, Ok(Done {}))?;
                        Ok(After::Joins(used))
                    }
                    Err(why) => {
                        self.refuse(Some(id), Reason::Stopped, why)?;
                        Ok(After::Ends)
                    }
                }
            }
            _ => Ok(After::Ends),
        }
    }

    // ---- Streams ----

    fn listen(&mut self, tell: Tell) {
        match tell {
            Tell::Taken { stream, bytes } => {
                if let Some(stream) = self.streams.find(stream) {
                    stream.taken(bytes);
                }
            }
            Tell::Show { stream } => {
                if let Some(stream) = self.streams.find(stream) {
                    match &stream.source {
                        Source::Terminal(terminal) => self.core.streams.show(terminal, stream),
                        Source::Editor(shows) => shows.again(stream),
                    }
                }
            }
            Tell::Resize { stream, size } => {
                if let Some(stream) = self.streams.find(stream)
                    && let Source::Terminal(terminal) = &stream.source
                    && commands::is_possible(size)
                {
                    let wanted = self.core.streams.used(terminal, stream, Some(size));
                    self.resize(terminal, wanted);
                }
            }
            Tell::ResizeEditor { stream, room } => {
                if let Some(stream) = self.streams.find(stream)
                    && let Source::Editor(shows) = &stream.source
                    && commands::is_possible_room(room)
                {
                    shows.used(stream, Some(room));
                }
            }
            Tell::Pasted {
                stream,
                paste,
                text,
            } => {
                if let Some(stream) = self.streams.find(stream)
                    && let Source::Editor(shows) = &stream.source
                {
                    shows.pasted(stream, paste, text);
                }
            }
            Tell::Detach { stream } => self.detach(stream),
            Tell::Query(query) => {
                if let Some(pick) = &self.pick {
                    pick.ask(query);
                }
            }
            Tell::ClosePick {} => self.pick = None,
            Tell::Look(look) => {
                self.core.says_look(self.id, &look);
                self.look = Some(look);
            }
            Tell::Alive {} => {
                self.alive.begin();
                let far = &self.core.far;
                self.wanted.get_or_insert_with(|| far.wishes());
            }
            // Only on a lent connection: see `far.rs`.
            Tell::Begun {} | Tell::Unknown => {}
        }
    }

    fn input(&mut self, Piece { stream, bytes }: Piece) {
        let mut restarting = self.streams.restarting.iter();
        let found = (self.streams.find(stream)).or_else(|| restarting.find(|one| one.id == stream));
        let Some(stream) = found.cloned() else {
            return;
        };
        if let Err(refusal) = self.allowed(Level::Control) {
            return stream.passed(bytes.len(), Some(refusal.reason));
        }
        if !stream.types(bytes.len()) {
            return;
        }
        self.streams.typed = Some(stream.id);
        if let Some(look) = &self.look {
            self.core.types_with_look(self.id, look);
        }
        let terminal = match &stream.source {
            Source::Terminal(terminal) => terminal,
            Source::Editor(shows) => return shows.types(&stream, &bytes),
        };
        self.core.person_talks_to(terminal);
        // The size first, so that the program answers the key in it.
        let wanted = self.core.streams.used(terminal, &stream, None);
        self.resize(terminal, wanted);
        match self.core.link(&terminal.0) {
            Some(link) => link.types(terminal.1, bytes, stream.clone()),
            None => stream.passed(bytes.len(), Some(Reason::NoWorker)),
        }
    }

    fn resize(&self, (worker, program): &Terminal, wanted: Option<Size>) {
        if let Some(size) = wanted
            && let Some(link) = self.core.link(worker)
        {
            link.wants_size(*program, size);
        }
    }

    fn detach(&mut self, id: StreamId) {
        if let Some(stream) = self.streams.take(id) {
            match &stream.source {
                Source::Terminal(terminal) => {
                    let wanted = self.core.streams.detach(terminal, &stream);
                    self.resize(terminal, wanted);
                }
                Source::Editor(shows) => shows.leave(&stream),
            }
        }
    }

    fn detach_all(&mut self) {
        while let Some(stream) = self.streams.turns.front() {
            self.detach(stream.id);
        }
    }

    fn attach(&mut self, attach: Attach) -> Result<Done, Refusal> {
        let Attach {
            stream,
            pane,
            size,
            from,
        } = attach;
        // A size changes the one of the program.
        let size = size.filter(|_| self.allowed(Level::Control).is_ok());
        let (terminal, ended) = commands::to_show(&self.core, &pane, from.as_deref())?;
        let wake = self.streams.wake.clone();
        let source = Source::Terminal(terminal.clone());
        let stream = Arc::new(Stream::new(stream, source, pane, size, wake));
        let wanted = self.core.streams.attach(&terminal, &stream, ended)?;
        self.resize(&terminal, wanted);
        self.streams.turns.push_back(stream);
        Ok(Done {})
    }

    fn attach_editor(
        &mut self,
        stream: StreamId,
        room: Option<EditorRoom>,
        draws: &[Draws],
        (pane, editor, nvim): (PaneId, Editor, Nvim),
    ) -> Done {
        (self.streams.restarting).retain(|one| match &one.source {
            Source::Editor(shows) => shows.pane() != pane,
            Source::Terminal(_) => false,
        });
        let room = room.filter(|_| self.allowed(Level::Control).is_ok());
        let source = Source::Editor(editor.shows(&nvim, pane));
        let wake = self.streams.wake.clone();
        let stream = Arc::new(Stream::new(stream, source, PaneName::Id(pane), None, wake));
        nvim.show(stream.clone(), pane, room, draws);
        if let Source::Editor(shows) = &stream.source {
            shows.used(&stream, None);
        }
        self.streams.turns.push_back(stream);
        Done {}
    }

    fn given(
        &self,
        project: Option<ProjectId>,
        what: impl FnOnce(&Model, usize) -> Result<What, Refusal>,
    ) -> Result<pick::Source, Refusal> {
        let Some(project) = project else {
            return Err(Refusal::new(Reason::InvalidParams, "`project` is missing"));
        };
        let id = ProjectRef::Id(project);
        let what = self.core.look(|model| what(model, model.position(&id)?))?;
        let given = Given::new(self.core.clone(), what, project)?;
        Ok(pick::Source::Given(Arc::new(given)))
    }

    fn open_pick(
        &mut self,
        source: PickSource,
        project: Option<ProjectId>,
        all: bool,
    ) -> Result<Done, Refusal> {
        // First, because it takes one of the places.
        self.pick = None;
        self.pick_of = (source, project);
        let source = match source {
            PickSource::Files => pick::Source::Files,
            PickSource::Text => pick::Source::Text,
            PickSource::Question(id) => {
                pick::Source::Question(self.core.look(|model| model.asks(id))?)
            }
            PickSource::Symbols => self.given(project, |_, _| Ok(What::Symbols))?,
            PickSource::Outline => self.given(project, What::outline)?,
            PickSource::Diagnostics => self.given(project, |_, _| Ok(What::Diagnostics))?,
            PickSource::Changed => self.given(project, |_, _| Ok(What::Changed(None)))?,
            PickSource::ChangedAt(pane) => {
                self.given(project, |_, _| Ok(What::Changed(Some(pane))))?
            }
            PickSource::Comments => self.given(project, |model, at| {
                Ok(What::Comments(model.projects[at].id))
            })?,
            PickSource::List(pane) => self.given(project, |_, _| Ok(What::List(pane)))?,
            PickSource::Unknown => {
                let why = "this server has no such source";
                return Err(Refusal::new(Reason::InvalidParams, why));
            }
        };
        let (folders, open_files, heard_of) = self.core.look(|model| {
            let folders = match (&source, project) {
                (pick::Source::Question(_) | pick::Source::Given(_), _) => Vec::new(),
                (_, Some(project)) => model.folders(&ProjectRef::Id(project))?,
                (_, None) => {
                    let why = "`project` is missing";
                    return Err(Refusal::new(Reason::InvalidParams, why));
                }
            };
            Ok::<_, Refusal>((folders, model.open_files(), HeardFolders::for_caller(model)))
        })?;
        let wanted = pick::Wanted {
            source,
            folders,
            hidden: heard_of.hidden(),
            open_files,
            all,
            rows: PICK_ROWS,
            bytes: PICK_BYTES,
        };
        let wake = self.streams.wake.clone();
        self.pick = Some(Pick::open(wanted, &self.core.picks, wake)?);
        Ok(Done {})
    }

    /// Whether a stream with this number can begin.
    /// `fits`: whether a pane can have the size that it gave.
    fn can_attach(&mut self, stream: StreamId, fits: bool) -> Result<(), Refusal> {
        let refuse = |reason, why: &str| Err(Refusal::new(reason, why));
        if self.streams.last >= Some(stream) {
            let why = "the number of a new stream must be higher than all before";
            return refuse(Reason::InvalidParams, why);
        }
        if !fits {
            return refuse(Reason::InvalidParams, "a pane cannot have this size");
        }
        if self.streams.turns.len() >= MOST_STREAMS {
            return refuse(Reason::NoRoom, "one client can show at most 256 panes");
        }
        self.streams.last = Some(stream);
        Ok(())
    }

    // ---- Requests ----

    fn finish(&mut self, finished: Finished) -> io::Result<()> {
        match finished {
            Finished::Command(id, called) => self.done(id, called),
            Finished::Commands(id, commands) => self.done(id, Ok(commands)),
            Finished::Connect(id, tries) => self.done(id, Ok(tries)),
            // Its pane can have become hidden while its rows were read.
            Finished::Earlier(id, pane, earlier) => {
                match pane.is_some_and(|pane| self.hears.hides_pane(&self.core, &pane)) {
                    true => self.refuse(Some(id), Reason::NoSuchPane, "there is no such pane"),
                    false => self.done(id, earlier),
                }
            }
            Finished::Image(id, pane, piece) => {
                match pane.is_some_and(|pane| self.hears.hides_pane(&self.core, &pane)) {
                    true => self.refuse(Some(id), Reason::NoSuchPane, "there is no such pane"),
                    false => self.done(id, piece),
                }
            }
            Finished::LinkPiece(id, piece) => self.done(id, piece),
            Finished::BeginDrop(id, begun) => {
                let begun = begun.map(|copying| {
                    self.last_drop += 1;
                    self.drops.insert(self.last_drop, copying);
                    let drop = self.last_drop;
                    DropId { drop }
                });
                self.done(id, begun)
            }
            Finished::Dropped(id, drop, dropped) => {
                let done = dropped.map(|copying| {
                    self.drops.extend(copying.map(|copying| (drop, copying)));
                    Done {}
                });
                self.done(id, done)
            }
            Finished::Attach(id, attach, found) => {
                let attached = match self.stage {
                    Stage::Talks => found.and_then(|()| self.attach(attach)),
                    // Nobody would take its output.
                    Stage::OnlyListens | Stage::Closes => Err(connection_ends()),
                };
                self.done(id, attached)
            }
            Finished::AttachEditor {
                id,
                stream,
                room,
                draws,
                found,
            } => {
                let attached = match self.stage {
                    Stage::Talks => {
                        found.map(|found| self.attach_editor(stream, room, &draws, found))
                    }
                    Stage::OnlyListens | Stage::Closes => Err(connection_ends()),
                };
                self.done(id, attached)
            }
        }
    }

    /// By the settings of now. One of this machine may do everything.
    fn level(&self) -> Level {
        match &self.caller {
            Caller::Machine(there, _) => level_of(&self.core, there).0,
            Caller::Unknown | Caller::Process { .. } => Level::Control,
        }
    }

    /// Whether this client may do what needs this level. One of this machine may do everything.
    fn allowed(&self, needed: Level) -> Result<(), Refusal> {
        let Caller::Machine(there, _) = &self.caller else {
            return Ok(());
        };
        let (has, wrong) = level_of(&self.core, there);
        if has >= needed {
            return Ok(());
        }
        let (id, host) = (String::from(there.machine.clone()), &there.host);
        let (needed, has) = (needed.name(), has.name());
        let file = self.core.settings.display();
        let why = match wrong {
            None => format!(
                "the person limited a caller of {host} to '{has}' on this machine, and this needs the level \
                 '{needed}'. It is this line in {file}, under [allow]: \"{id}\" = \"{has}\""
            ),
            Some(wrong) => format!(
                "a caller of {host} has only '{has}' here, and this needs the level '{needed}': the settings \
                 of this machine cannot be read: {wrong}"
            ),
        };
        Err(Refusal::new(Reason::NotAllowed, why))
    }

    fn says_caller(&mut self, there: There) -> Result<Done, Refusal> {
        let refuse = |why: &str| Err(Refusal::new(Reason::InvalidParams, why));
        let there = crate::messages::checked(there)?;
        if self.hears != Hears::All {
            return refuse("this connection is of a window");
        }
        if let Some(machine) = self.unnamed.take() {
            // Its pane and its host are what it says. Which Kea it is, is not.
            let there = There { machine, ..there };
            self.caller = Caller::Machine(there, Level::Message);
            return Ok(Done {});
        }
        // A program of a pane here is what the system says it is.
        let chain = CALLER.sync_scope(self.caller.clone(), Caller::chain);
        let local = |model: &Model| chain.iter().any(|id| model.pane_of_process(*id).is_some());
        if matches!(self.caller, Caller::Machine(..)) || self.core.look(local) {
            return refuse("this connection has its caller already");
        }
        self.caller = Caller::Machine(there, Level::Message);
        Ok(Done {})
    }

    /// Runs a command for this client. It can wait long, so what it named is looked at again before the answer.
    /// `hides`: it can hide that by its own doing, and then its yes, which says nothing of it, still goes out.
    fn calls<R, F>(
        &self,
        mut named: Named,
        hides: bool,
        called: F,
    ) -> impl Future<Output = Result<R, Refusal>> + use<R, F>
    where
        F: Future<Output = Result<R, Refusal>>,
    {
        let (core, asked) = (self.core.clone(), self.hears.clone());
        let called = async move {
            named.look_on_disk().await?;
            let called = called.await;
            if !(hides && called.is_ok()) {
                asked.still(&core, &named)?;
            }
            called
        };
        let hears = match &self.caller {
            Caller::Machine(there, Level::Message) => Hears::Account(Some(there.machine.clone())),
            _ => self.hears.clone(),
        };
        HEARS.scope(hears, CALLER.scope(self.caller.clone(), called))
    }

    async fn answer(&mut self, id: RequestId, ask: Ask) -> io::Result<()> {
        if !matches!(self.agreement, Agreement::Agreed { .. }) {
            let why = "the versions of the client and the server do not fit";
            return self.refuse(Some(id), Reason::Version, why);
        }
        let core = self.core.clone();
        // Once for each request, so that the settings count at once.
        if let Caller::Machine(there, level) = &mut self.caller {
            *level = level_of(&core, there).0;
        }
        if let Err(refusal) = self.allowed(levels::of_ask(&ask)) {
            return self.done(id, Err::<Done, _>(refusal));
        }
        let named = match self.hears.allow(&core, &ask) {
            Ok(named) => named,
            Err(refusal) => return self.done(id, Err::<Done, _>(refusal)),
        };
        let hides = matches!(&ask, Ask::CallCommand { command, .. } if command == "project.local");
        let mut ask = ask;
        // The page of an account is for each window that the person switched to it.
        let mut draws = self.is_window;
        if let Ask::CallCommand { command, args } = &mut ask {
            draws |= self.is_app && view::is_of_an_account(command, args);
            if !draws && !matches!(self.caller, Caller::Process { is_here: true, .. }) {
                view::without_memory(command, args);
            }
        }
        match ask {
            // They do not get here: see `hands_over`.
            Ask::Lend(_) | Ask::Join { .. } => Ok(()),
            Ask::Connections { reached } => {
                let connections = crate::far::connections(&core, reached.as_deref());
                self.done(id, Ok(connections))
            }
            Ask::Peek { name } => self.done(id, Ok(crate::far::peek(&core, &name))),
            Ask::Connect { name } => {
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    let machines = crate::far::try_now(&core, name).await;
                    let _ = tell.send(Finished::Connect(id, Tries { machines })).await;
                });
                Ok(())
            }
            Ask::Caller(there) => {
                let said = self.says_caller(there);
                self.done(id, said)
            }
            Ask::ListCommands {} => {
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    core.plugins.known_commands().await;
                    let commands = core.commands();
                    let _ = (tell.send(Finished::Commands(id, Commands { commands }))).await;
                });
                Ok(())
            }
            Ask::DescribeCommand { command } => self.done(id, core.describe(&command)),
            // A guard against mistakes, as for the permissions: the person reads the whole message first.
            Ask::CallCommand { command, .. } if command == review::COMPARE && !self.is_window => {
                let why = "only the window asks the person. 'kea editor review' takes '--branch', '--since HEAD', and '--commit'";
                self.refuse(Some(id), Reason::InvalidParams, why)
            }
            Ask::CallCommand { command, .. } if command == comments::SEND && !self.is_window => {
                let why = "only the person sends comments, in the window of Kea. 'kea comment list' prints them";
                self.refuse(Some(id), Reason::InvalidParams, why)
            }
            Ask::CallCommand { command, .. }
                if view::OF_THE_WINDOW.contains(&&command[..]) && !draws =>
            {
                let why = "only the window of Kea does this. An agent runs the command of the plugin itself, and \
                           'kea pane capture' says what a view shows";
                self.refuse(Some(id), Reason::InvalidParams, why)
            }
            Ask::CallCommand { command, args } if core.takes(&command) == Takes::AnyTime => {
                if self.waits.len() >= MOST_WAITING {
                    let why = "one client can wait at most 256 times at once";
                    return self.refuse(Some(id), Reason::NoRoom, why);
                }
                let called = async move { core.call(&command, args).await };
                let called = self.calls(named, hides, called);
                self.waits.spawn(async move { (id, called.await) });
                Ok(())
            }
            Ask::CallCommand { command, args } if core.takes(&command) == Takes::Long => {
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                let called = async move { core.call(&command, args).await };
                let called = self.calls(named, hides, called);
                tokio::spawn(async move {
                    // The client can be gone.
                    let _ = tell.send(Finished::Command(id, called.await)).await;
                });
                Ok(())
            }
            Ask::CallCommand { command, args } => {
                let called = async move { core.call(&command, args).await };
                let called = self.calls(named, hides, called).await;
                self.done(id, called)
            }
            Ask::GetState {} => {
                let mut state = core.state();
                hide(
                    self.level(),
                    &mut state.projects,
                    &mut state.statuses,
                    &mut state.tasks,
                    &mut state.notifications,
                    &mut state.views,
                );
                self.done(id, Ok(state))
            }
            Ask::Subscribe { after } => {
                self.done(id, Ok(Done {}))?;
                self.revisions.borrow_and_update();
                self.tell(after)
            }
            Ask::SubscribeAccount { after } => {
                // Only what this server knows by itself, and never what a caller says that it is.
                self.hears = Hears::Account(self.unnamed.clone());
                self.done(id, Ok(Done {}))?;
                self.revisions.borrow_and_update();
                self.tell(after)
            }
            Ask::Attach {
                stream,
                pane,
                size,
                from,
            } => {
                let fits = size.is_none_or(commands::is_possible);
                let pane = match (self.can_attach(stream, fits)).and_then(|()| core.numbered(pane))
                {
                    Ok(pane) => pane,
                    Err(refusal) => return self.done(id, Err::<Done, _>(refusal)),
                };
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    let found = commands::until_known(&core, &pane).await;
                    let attach = Attach {
                        stream,
                        pane,
                        size,
                        from,
                    };
                    let _ = tell.send(Finished::Attach(id, attach, found)).await;
                });
                Ok(())
            }
            Ask::Earlier {
                stream,
                picture,
                part,
                rows,
            } => {
                let stream = self.streams.find(stream).cloned();
                let pane = stream.as_ref().map(|stream| stream.pane.clone());
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    let earlier = commands::earlier(&core, stream, picture, part, rows).await;
                    let _ = tell.send(Finished::Earlier(id, pane, earlier)).await;
                });
                Ok(())
            }
            Ask::Image { stream, name, from } => {
                let stream = self.streams.find(stream).cloned();
                let pane = stream.as_ref().map(|stream| stream.pane.clone());
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    let piece = commands::image(&core, stream, &name, from).await;
                    let _ = tell.send(Finished::Image(id, pane, piece)).await;
                });
                Ok(())
            }
            Ask::LinkPiece { file, from } => {
                let heard_of = core.look(|model| self.hears.folders(model));
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    let piece = links::piece(heard_of, file, from).await;
                    let _ = tell.send(Finished::LinkPiece(id, piece)).await;
                });
                Ok(())
            }
            Ask::BeginDrop {
                pane,
                program,
                files,
            } => {
                if self.drops.len() >= MOST_DROPS {
                    let why = "too many files are on their way already";
                    return self.refuse(Some(id), Reason::NoRoom, why);
                }
                let pane = match core.numbered(pane).and_then(|pane| commands::named(&pane)) {
                    Ok(pane) => pane,
                    Err(refusal) => return self.done(id, Err::<Done, _>(refusal)),
                };
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    let begun = dropped::begin(core, pane, program, files).await;
                    let _ = tell.send(Finished::BeginDrop(id, begun)).await;
                });
                Ok(())
            }
            Ask::SendDrop { drop, bytes } => {
                let Some(copying) = self.drops.remove(&drop) else {
                    let why = "no drop with this number waits for a piece";
                    return self.refuse(Some(id), Reason::InvalidParams, why);
                };
                // A wrong piece ends the drop.
                let bytes = BASE64_STANDARD.decode(bytes).ok();
                let Some(bytes) = bytes.filter(|bytes| bytes.len() <= DROP_PIECE) else {
                    let why = "a piece is Base64 of at most 64 KiB";
                    return self.refuse(Some(id), Reason::InvalidParams, why);
                };
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    let dropped = dropped::piece(core, copying, bytes).await;
                    let _ = tell.send(Finished::Dropped(id, drop, dropped)).await;
                });
                Ok(())
            }
            Ask::AttachEditor {
                stream,
                pane,
                room,
                draws,
            } => {
                let fits = room.is_none_or(commands::is_possible_room);
                let pane = match (self.can_attach(stream, fits)).and_then(|()| core.numbered(pane))
                {
                    Ok(pane) => pane,
                    Err(refusal) => return self.done(id, Err::<Done, _>(refusal)),
                };
                let tell = self.slow.tell.clone();
                self.slow.open += 1;
                tokio::spawn(async move {
                    let found = commands::editor_to_show(&core, &pane).await;
                    let attach = Finished::AttachEditor {
                        id,
                        stream,
                        room,
                        draws,
                        found,
                    };
                    let _ = tell.send(attach).await;
                });
                Ok(())
            }
            Ask::OpenPick {
                source,
                project,
                all,
            } => {
                let hears = self.hears.clone();
                let opened = HEARS.sync_scope(hears, || self.open_pick(source, project, all));
                self.done(id, opened)
            }
            Ask::Unknown => {
                let why = "this server does not know this method";
                self.refuse(Some(id), Reason::UnknownMessage, why)
            }
        }
    }

    fn done(&mut self, id: RequestId, result: Result<impl Serialize, Refusal>) -> io::Result<()> {
        match result {
            Ok(result) => self.write(encode_answer(&id, &result)),
            Err(refusal) => self.write_refusal(Some(id), refusal),
        }
    }

    fn refuse(&mut self, id: Option<RequestId>, reason: Reason, why: &str) -> io::Result<()> {
        self.write_refusal(id, Refusal::new(reason, why))
    }

    fn write_refusal(&mut self, id: Option<RequestId>, refusal: Refusal) -> io::Result<()> {
        let Refusal { reason, cause, why } = refusal;
        let refused = Refused {
            id,
            reason,
            cause,
            why,
        };
        self.write(refused.encode())
    }

    /// Whether the level of now lets the client see more than it got.
    fn is_behind(&self) -> bool {
        let Subscription::From(after, had) = &self.subscription else {
            return false;
        };
        let level = self.level();
        level >= Level::Read && (level > *had || *self.revisions.borrow() > after.revision)
    }

    /// A window of the account that may not hear anything more.
    fn lost_its_level(&self) -> bool {
        self.hears != Hears::All
            && matches!(self.subscription, Subscription::From(..))
            && self.level() < Level::Read
    }

    fn hears_turn(&self, pane: PaneId) -> bool {
        let is_shown = |model: &Model| {
            let project = model.project_with(pane);
            project.is_ok_and(|at| self.hears.of(&model.projects[at]))
        };
        matches!(self.subscription, Subscription::From(..))
            && self.level() >= Level::Read
            && self.core.look(is_shown)
    }

    fn tell_changes(&mut self) -> io::Result<()> {
        self.revisions.borrow_and_update();
        let Subscription::From(after, had) = &self.subscription else {
            return Ok(());
        };
        let level = self.level();
        if self.lost_its_level() {
            // It would show its last rows as if they were of now. When it comes again, it hears why it has none.
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // It stays subscribed, and gets what it missed when the level goes up again.
        if level < Level::Read {
            return Ok(());
        }
        // Without a place it gets everything, also what was hidden before.
        let after = (level <= *had).then(|| after.clone());
        self.tell(after)
    }

    fn tell(&mut self, after: Option<Position>) -> io::Result<()> {
        let level = self.level();
        let mut changed = match &self.hears {
            Hears::All => self.core.since(after.as_ref()),
            Hears::Account(to) => self.core.since_for_account(after.as_ref(), to.as_ref()),
        };
        let tasks = changed.tasks.as_deref_mut().unwrap_or_default();
        let notifications = changed.notifications.as_deref_mut().unwrap_or_default();
        hide(
            level,
            &mut changed.changed,
            &mut changed.statuses,
            tasks,
            notifications,
            &mut changed.views,
        );
        self.subscription = Subscription::From(changed.position.clone(), level);
        self.write(Event::Changed(Box::new(changed)).encode())
    }

    fn write(&mut self, frame: Result<Vec<u8>, TooLong>) -> io::Result<()> {
        // The state has a limit that keeps every message below its own.
        let frame = frame.map_err(io::Error::other)?;
        self.out.push(frame);
        Ok(())
    }
}

/// Comments quote lines of files, what an agent asks can quote a command, and a task can have a text of its thread. The
/// page of an account can act, so whoever may not has no name to switch to.
fn hide(
    level: Level,
    projects: &mut [Project],
    statuses: &mut [PaneStatus],
    tasks: &mut [Task],
    notifications: &mut [Notification],
    views: &mut [PluginView],
) {
    if level < Level::Control {
        views.iter_mut().for_each(|view| view.accounts.clear());
        projects
            .iter_mut()
            .for_each(|project| project.comments.clear());
        statuses
            .iter_mut()
            .for_each(|status| status.reported.asks = None);
        crate::tasks::hide_texts(tasks);
        crate::notify::hide_texts(notifications);
    }
    crate::tasks::hide_watches(tasks);
}

/// What a pane of this other machine may do, and what is wrong with the settings that say it.
fn level_of(core: &Core, there: &There) -> (Level, Option<String>) {
    match (core.others.allows)(&there.machine) {
        Ok(level) => (level, None),
        Err(why) => (Level::Message, Some(why)),
    }
}

/// The next frame, or the refusal of one that makes no sense. An error ends the connection. `heard`
/// becomes true with any bytes, also those of a part of a frame: a slow line is not a dead one.
async fn next(
    reader: &mut OwnedReadHalf,
    buffer: &mut Vec<u8>,
    heard: &mut bool,
) -> io::Result<Result<FromClient, Refused<RequestId>>> {
    loop {
        if let Some((frame, len)) = frame::split(buffer).map_err(io::Error::other)? {
            let message = FromClient::decode(frame).map_err(Refused::from);
            buffer.drain(..len);
            return Ok(message);
        }
        buffer.reserve(READ);
        if reader.read_buf(buffer).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        *heard = true;
    }
}

fn connection_ends() -> Refusal {
    Refusal::new(Reason::Stopped, "the connection ends")
}

fn refused_hello(refused: Refused<RequestId>) -> io::Error {
    io::Error::other(refused.why)
}
