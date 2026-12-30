//! The task that has the socket. It reads and writes at the same time, writes each request whole,
//! also when nobody waits for its answer any more, and gives everybody what is theirs.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use kea_protocol::client::{
    ALIVE_EVERY, ALIVE_MISSED, Ask, Changed, Event, FromServer, ImageStep, LinkIs, Picked, Piece,
    Query, RequestId, StreamId, Tell, Turn,
};
use kea_protocol::client::{encode_input, read_result};
use kea_protocol::frame::{self, TooLong};
use kea_protocol::rpc::Refused;
use kea_protocol::worker::Size;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior, interval};

use crate::machine::AtHome;
use crate::ssh::Ssh;
use crate::stream::{News, Open, Wish};
use crate::{Error, Goes, copy};

pub type Answer<T> = oneshot::Sender<Result<T, Error>>;

/// What the handles want.
pub enum Job {
    Ask(Ask, Answer<Value>),
    Attach {
        /// With a number of its own.
        ask: Box<dyn FnOnce(StreamId) -> Ask + Send>,
        listener: Listener,
        answer: Answer<Open>,
    },
    Tell(Tell),
    /// A picker takes the place of the one before. `id`: a number of its own.
    Pick {
        id: u64,
        ask: Ask,
        rows: watch::Sender<Option<Picked>>,
        answer: Answer<Value>,
    },
    /// Of the picker with this number, if it is still the one.
    Query(u64, Query),
    ClosePick(u64),
    Input(StreamId, Vec<u8>),
    /// Nobody has this stream any more.
    Drop(StreamId),
}

/// Where the news of a stream go.
pub struct Listener {
    pub news: mpsc::UnboundedSender<News>,
    /// All input that the server took.
    pub taken: watch::Sender<u64>,
    /// What an editor wants of the clipboard.
    pub wishes: mpsc::UnboundedSender<Wish>,
}

/// The changes that nobody took yet. One and not a list: nobody may ever take it, and the server
/// cannot see that, because this client reads everything.
#[derive(Default)]
pub struct Changes {
    waiting: Mutex<Option<Changed>>,
    pub came: Notify,
}

impl Changes {
    pub fn take(&self) -> Option<Changed> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.take()
    }

    fn add(&self, changed: Changed) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        *waiting = Some(match waiting.take() {
            Some(before) => copy::join(before, changed),
            None => changed,
        });
        drop(waiting);
        self.came.notify_one();
    }
}

pub struct Turns(pub broadcast::Sender<Turn>);

impl Default for Turns {
    fn default() -> Turns {
        Turns(broadcast::Sender::new(256))
    }
}

pub struct ImageSteps(pub broadcast::Sender<ImageStep>);

impl Default for ImageSteps {
    fn default() -> ImageSteps {
        ImageSteps(broadcast::Sender::new(16))
    }
}

pub struct Links(pub broadcast::Sender<(String, Option<LinkIs>)>);

impl Default for Links {
    fn default() -> Links {
        Links(broadcast::Sender::new(16))
    }
}

/// What the task and the handles share.
#[derive(Default)]
pub struct Shared {
    pub changes: Changes,
    /// For whoever follows them now.
    pub turns: Turns,
    /// Nothing has come from the other machine for [`SILENT`] seconds, and it is not given up yet.
    pub silent: watch::Sender<bool>,
    /// Where the server wants the window to go.
    pub shows: watch::Sender<Option<Goes>>,
    /// What a command wants of the large image in the window.
    pub images: ImageSteps,
    /// What a command wants to open on the computer of the window.
    pub links: Links,
    /// Why the connection ended.
    end: OnceLock<End>,
}

impl Shared {
    /// For everybody who still wants something of a connection that ended.
    pub fn ended(&self) -> Error {
        match self.end.get() {
            Some(end) => end.error(),
            None => Error::Lost("the connection ended".to_owned()),
        }
    }
}

enum End {
    Io(io::ErrorKind, String),
    /// The server says what makes no sense.
    Lost(String),
}

impl End {
    fn error(&self) -> Error {
        match self {
            End::Io(kind, why) => Error::Ended(io::Error::new(*kind, why.clone())),
            End::Lost(why) => Error::Lost(why.clone()),
        }
    }
}

impl From<io::Error> for End {
    fn from(e: io::Error) -> End {
        End::Io(e.kind(), e.to_string())
    }
}

enum Waiting {
    Answer(Answer<Value>),
    Attach(StreamId, Answer<Open>),
}

impl Waiting {
    fn fail(self, error: Error) {
        // Nobody may wait any more.
        match self {
            Waiting::Answer(answer) => drop(answer.send(Err(error))),
            Waiting::Attach(_, answer) => drop(answer.send(Err(error))),
        }
    }
}

struct Asked {
    /// How many bytes went out before its end, of all that this task wrote or will write.
    end: u64,
    waiting: Waiting,
}

/// What is at the other end of the socket.
pub enum Carrier {
    /// The server.
    Socket,
    /// A program that passes everything on.
    Ssh(Ssh),
    /// The server here, which passes everything on to one of another machine.
    Back,
}

/// How long the last words may take when nobody has a handle any more. It reads nothing then, so the
/// other side can wait for that, for ever.
const LAST: Duration = Duration::from_secs(1);

/// The other side can have this computer connect only so often: each try can ask the person for their key. As long as
/// a person who asks for it there waits for the answer.
const ASKED_BACK: Duration = Duration::from_secs(15);

/// The other side says something each second. After so many without a word, the line is slow or cut.
const SILENT: u32 = 2;

pub struct Task {
    stream: UnixStream,
    carrier: Carrier,
    buffer: Vec<u8>,
    out: Vec<u8>,
    /// How much of `out` is written.
    written: usize,
    /// All bytes that were ever put in `out`.
    total: u64,
    jobs: mpsc::UnboundedReceiver<Job>,
    /// For the streams, which have a handle too. Weak, or this would never end.
    handle: mpsc::WeakUnboundedSender<Job>,
    shared: Arc<Shared>,
    /// The number of the last request, and of the last stream.
    last: u64,
    asked: HashMap<u64, Asked>,
    streams: HashMap<StreamId, Listener>,
    /// The picker that is open, and where its rows go.
    pick: Option<(u64, watch::Sender<Option<Picked>>)>,
    /// The server of this computer, when this goes to a machine that it stays connected to.
    home: Option<AtHome>,
    /// When the other side last had this computer connect.
    asked_back: Option<Instant>,
}

impl Task {
    pub fn new(
        stream: UnixStream,
        carrier: Carrier,
        buffer: Vec<u8>,
        jobs: mpsc::UnboundedReceiver<Job>,
        handle: mpsc::WeakUnboundedSender<Job>,
        shared: Arc<Shared>,
        home: Option<AtHome>,
    ) -> Task {
        Task {
            stream,
            carrier,
            buffer,
            out: Vec::new(),
            written: 0,
            total: 0,
            jobs,
            handle,
            shared,
            last: 0,
            asked: HashMap::new(),
            streams: HashMap::new(),
            pick: None,
            home,
            asked_back: None,
        }
    }

    pub async fn run(mut self) {
        let Err(end) = self.serve().await else {
            // Nobody has a handle.
            return;
        };
        let end = match &mut self.carrier {
            Carrier::Socket | Carrier::Back => end,
            Carrier::Ssh(ssh) => {
                // It can hang as the network does.
                if matches!(end, End::Io(io::ErrorKind::TimedOut, _)) {
                    ssh.give_up();
                }
                ssh.ended().await;
                match (end, ssh.said()) {
                    (End::Io(kind, why), said) if !said.is_empty() => {
                        End::Io(kind, format!("{why}. ssh says: {said}"))
                    }
                    (end, _) => end,
                }
            }
        };
        for asked in self.asked.into_values() {
            use io::ErrorKind::{BrokenPipe, ConnectionReset, NotConnected};
            // The other side was closed before it got all of the request, or with the request
            // still unread in it. macOS does not tell the second from an end after the reading.
            // When something was written after it, that can be what was not read.
            // `ssh` can have read it and passed it on, so there it says nothing.
            let not_read = matches!(self.carrier, Carrier::Socket)
                && matches!(end, End::Io(BrokenPipe | ConnectionReset | NotConnected, _));
            asked
                .waiting
                .fail(match not_read && asked.end == self.total {
                    true => Error::NoServer,
                    false => end.error(),
                });
        }
        let _ = self.shared.end.set(end);
        // The channels of the streams close with this, after the reason is there.
        self.jobs.close();
        self.shared.changes.came.notify_one();
        while let Some(job) = self.jobs.recv().await {
            let error = self.shared.ended();
            match job {
                Job::Ask(_, answer) => Waiting::Answer(answer).fail(error),
                Job::Attach { answer, .. } => Waiting::Attach(StreamId(0), answer).fail(error),
                Job::Pick { answer, .. } => Waiting::Answer(answer).fail(error),
                Job::Tell(_)
                | Job::Query(..)
                | Job::ClosePick(_)
                | Job::Input(..)
                | Job::Drop(_) => {}
            }
        }
    }

    async fn serve(&mut self) -> Result<(), End> {
        // The server closes its side after its last words, which are still to be read then.
        let mut cannot_write: Option<io::Error> = None;
        // Neither SSH nor TCP notices soon that the network is gone. On this machine, a server that
        // ends closes the socket.
        let is_far = matches!(self.carrier, Carrier::Ssh(_) | Carrier::Back);
        let mut alive = interval(ALIVE_EVERY);
        alive.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Any bytes count, and turns and not time: while this process sleeps, nobody can be heard.
        let (mut heard, mut missed) = (true, 0);
        loop {
            while let Some((frame, len)) =
                frame::split(&self.buffer).map_err(|e| End::Lost(e.to_string()))?
            {
                let message = FromServer::decode(frame);
                self.buffer.drain(..len);
                self.hear(message.map_err(|malformed| End::Lost(malformed.why))?)?;
            }
            let waits = self.written < self.out.len() && cannot_write.is_none();
            self.buffer.reserve(64 << 10);
            let (mut reader, mut writer) = self.stream.split();
            // Each can be dropped at any moment without losing anything.
            tokio::select! {
                read = reader.read_buf(&mut self.buffer) => {
                    let end = match read {
                        Ok(0) => {
                            let why = "it closed the connection";
                            io::Error::new(io::ErrorKind::UnexpectedEof, why)
                        }
                        Ok(_) => {
                            heard = true;
                            if missed >= SILENT {
                                missed = 0;
                                self.shared.silent.send_replace(false);
                            }
                            continue;
                        }
                        Err(e) => e,
                    };
                    return Err(cannot_write.unwrap_or(end).into());
                }
                written = writer.write(&self.out[self.written..]), if waits => match written {
                    Ok(some) => {
                        self.written += some;
                        if self.written == self.out.len() {
                            (self.out, self.written) = (Vec::new(), 0);
                        }
                    }
                    Err(e) => cannot_write = Some(e),
                },
                _ = alive.tick(), if is_far => {
                    missed = if std::mem::take(&mut heard) { 0 } else { missed + 1 };
                    if missed == SILENT {
                        self.shared.silent.send_replace(true);
                    }
                    if missed >= ALIVE_MISSED {
                        let seconds = (ALIVE_EVERY * ALIVE_MISSED).as_secs();
                        let why = format!("it said nothing for {seconds} seconds");
                        return Err(io::Error::new(io::ErrorKind::TimedOut, why).into());
                    }
                    if !waits {
                        let _ = self.push(Tell::Alive {}.encode());
                    }
                }
                job = self.jobs.recv() => match job {
                    Some(job) => self.act(job),
                    None if waits => {
                        // The last words of the handles, such as the end of a stream.
                        let last = writer.write_all(&self.out[self.written..]);
                        let _ = tokio::time::timeout(LAST, last).await;
                        return Ok(());
                    }
                    None => return Ok(()),
                },
            }
        }
    }

    // ---- From the handles ----

    fn act(&mut self, job: Job) {
        match job {
            Job::Ask(ask, answer) => self.ask(&ask, Waiting::Answer(answer)),
            Job::Attach {
                ask,
                listener,
                answer,
            } => {
                // Any number that is higher than the one before is good.
                let id = StreamId(self.last + 1);
                self.streams.insert(id, listener);
                self.ask(&ask(id), Waiting::Attach(id, answer));
            }
            Job::Tell(tell) => drop(self.push(tell.encode())),
            Job::Pick {
                id,
                ask,
                rows,
                answer,
            } => {
                self.pick = Some((id, rows));
                self.ask(&ask, Waiting::Answer(answer));
            }
            Job::Query(id, query) => {
                if self.has_pick(id) {
                    let _ = self.push(Tell::Query(query).encode());
                }
            }
            Job::ClosePick(id) => {
                if self.has_pick(id) {
                    self.pick = None;
                    let _ = self.push(Tell::ClosePick {}.encode());
                }
            }
            Job::Input(stream, bytes) => {
                if self.streams.contains_key(&stream) {
                    let _ = self.push(encode_input(stream, &bytes));
                }
            }
            Job::Drop(stream) => {
                if self.streams.remove(&stream).is_some() {
                    let _ = self.push(Tell::Detach { stream }.encode());
                }
            }
        }
    }

    fn has_pick(&self, id: u64) -> bool {
        self.pick.as_ref().is_some_and(|(open, _)| *open == id)
    }

    fn ask(&mut self, ask: &Ask, waiting: Waiting) {
        self.last += 1;
        match self.push(ask.encode(&RequestId::Number(self.last))) {
            Ok(()) => {
                let end = self.total;
                self.asked.insert(self.last, Asked { end, waiting });
            }
            Err(e) => {
                if let Waiting::Attach(id, _) = waiting {
                    self.streams.remove(&id);
                }
                waiting.fail(Error::Lost(e.to_string()));
            }
        }
    }

    fn push(&mut self, frame: Result<Vec<u8>, TooLong>) -> Result<(), TooLong> {
        let frame = frame?;
        self.total += frame.len() as u64;
        self.out.extend(frame);
        Ok(())
    }

    // ---- From the server ----

    fn hear(&mut self, message: FromServer) -> Result<(), End> {
        match message {
            FromServer::Answer { id, result } => match self.answered(&id) {
                Some(Waiting::Answer(answer)) => drop(answer.send(Ok(result))),
                Some(Waiting::Attach(id, answer)) => {
                    if let Some(jobs) = self.handle.upgrade() {
                        // When nobody waits any more, this comes back at once, and ends the stream.
                        let _ = answer.send(Ok(Open { id, jobs }));
                    }
                }
                None => {}
            },
            // The server could not read a message of ours, and does not know which one. It can be
            // one whose answer then never comes.
            FromServer::Refused(Refused { id: None, why, .. }) => return Err(End::Lost(why)),
            FromServer::Refused(refused) => {
                let waiting = refused.id.as_ref().and_then(|id| self.answered(id));
                if let Some(Waiting::Attach(id, _)) = &waiting {
                    self.streams.remove(id);
                }
                if let Some(waiting) = waiting {
                    waiting.fail(Error::Refused(refused));
                }
            }
            FromServer::Event(event) => self.happened(event),
            FromServer::Output(Piece { stream, bytes }) => {
                self.tell(stream, News::Output(bytes));
            }
            FromServer::Hello(_) | FromServer::Unknown { .. } => {}
        }
        Ok(())
    }

    fn answered(&mut self, id: &RequestId) -> Option<Waiting> {
        let RequestId::Number(id) = id else {
            return None;
        };
        self.asked.remove(id).map(|asked| asked.waiting)
    }

    fn happened(&mut self, event: Event) {
        match event {
            Event::Changed(changed) => self.shared.changes.add(*changed),
            Event::Screen {
                stream,
                size,
                bytes,
                lost,
            } => self.tell(stream, News::Screen { size, bytes, lost }),
            Event::Size { stream, size } => self.tell(stream, News::Size(size)),
            Event::Ended { stream, exit } => self.tell(stream, News::Ended(exit)),
            Event::Taken { stream, bytes } => {
                if let Some(listener) = self.streams.get(&stream) {
                    listener.taken.send_replace(bytes);
                }
            }
            Event::InputDropped {
                stream,
                bytes,
                reason,
            } => self.tell(stream, News::InputDropped { bytes, reason }),
            Event::Copied {
                stream,
                register,
                text,
            } => self.wish(stream, Wish::Copy { register, text }),
            Event::PasteWanted {
                stream,
                paste,
                register,
            } => self.wish(stream, Wish::Paste { paste, register }),
            Event::WantsList { stream } => self.wish(stream, Wish::List),
            Event::OpensLink { stream, url } => self.wish(stream, Wish::Link(url)),
            // An error: nobody follows them.
            Event::Turn(turn) => drop(self.shared.turns.0.send(turn)),
            // An error: no window follows them.
            Event::ShowsImage(step) => drop(self.shared.images.0.send(step)),
            Event::Opens { target, is } => drop(self.shared.links.0.send((target, is))),
            Event::Shows { tab } => drop(self.shared.shows.send_replace(Some(Goes::Tab(tab)))),
            Event::Page { page, account } => {
                let goes = Goes::Page { page, account };
                drop(self.shared.shows.send_replace(Some(goes)));
            }
            Event::Over {
                stream,
                reason,
                why,
            } => {
                self.tell(stream, News::Over { reason, why });
                self.streams.remove(&stream);
            }
            Event::Picked(picked) => {
                if let Some((_, rows)) = &self.pick {
                    rows.send_replace(Some(picked));
                }
            }
            Event::ConnectBack {} => {
                let is_soon = self.asked_back.is_some_and(|at| at.elapsed() < ASKED_BACK);
                if let Some(home) = self.home.clone().filter(|_| !is_soon) {
                    self.asked_back = Some(Instant::now());
                    tokio::spawn(async move { home.got_through().await });
                }
            }
            // That it came is all, or it is from a newer server.
            Event::Alive {} | Event::Begin { .. } | Event::Unknown => {}
        }
    }

    fn wish(&self, stream: StreamId, wish: Wish) {
        if let Some(listener) = self.streams.get(&stream) {
            let _ = listener.wishes.send(wish);
        }
    }

    /// One for a stream that nobody has any more is dropped: the two met on the way.
    fn tell(&self, stream: StreamId, news: News) {
        if let Some(listener) = self.streams.get(&stream) {
            let _ = listener.news.send(news);
        }
    }
}

/// What a request gives, as the type that it has.
pub fn read<T: serde::de::DeserializeOwned>(answer: Value) -> Result<T, Error> {
    Ok(read_result(answer)?)
}

pub fn attach(
    pane: kea_protocol::client::PaneName,
    size: Option<Size>,
    from: Option<String>,
) -> Box<dyn FnOnce(StreamId) -> Ask + Send> {
    Box::new(move |stream| Ask::Attach {
        stream,
        pane,
        size,
        from,
    })
}
