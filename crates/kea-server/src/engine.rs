//! The screens of all terminals, in a thread of their own, so that a busy one never stops a command.
//!
//! Each terminal has a row of its own: what its program writes, in the order in which the worker
//! said it, and whoever wants to read. So a screen has all output that came before the question. The
//! terminals take turns by time, because some output costs a thousand times more than other. A
//! program that writes too much of that loses some of it on its screen, or its worker would stand
//! still, and all other programs of the project with it. See [`Pace`].
//!
//! A crash of the library ends the whole server, and the next one reads the same output again. So
//! does a panic here: a server without this thread would go on without screens. So all that can
//! crash goes through [`Guard::with`], and [`deaths`](crate::deaths) says what the next server does.
//! Only two things do not: a server that ends frees all its screens, when nothing can be lost any
//! more, and a map that gets a new screen would free an old one, which is never there.
//!
//! Now and then, the worker gets a picture of a screen, and drops the output before it. So the next
//! server has little to read.

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io;
use std::process;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use kea_protocol::client::EARLIER_BYTES;
use kea_protocol::frame::MAX_FRAME;
use kea_protocol::state::{Need, Reported, Status, WorkerId};
use kea_protocol::worker::{Place, ProgramId, Size, Time};
use kea_term::{
    Earlier, Error, Has, Images, Key, Look, MOST_IMAGES, Mark, Name, Screen, Sending, Shown,
    Wrapped,
};
use tokio::sync::{OwnedSemaphorePermit, oneshot};

use crate::commands::first_size;
use crate::deaths::Takes;
use crate::link::{Kept, Link, Said};
use crate::mark::Guard;
use crate::pick::turns_or_hides;
use crate::streams::Stream;
use crate::sys;

/// The library reads so many bytes at once, and nothing can stop it in between. The slowest that are
/// known take 0.12 s: a program that changes to 132 columns and back all the time, while 10,000 rows
/// full of colours are wrapped again. Larger slices make normal output hardly faster.
const SLICE: usize = 64;
/// How long a terminal has its turn when others wait.
const TURN: Duration = Duration::from_millis(5);
/// The most time that a byte of normal output takes, with much to spare: text, colours, and random
/// bytes take 5 to 40 ns. [`Pace`] is for what takes 4 to 1800 µs.
const NORMAL: Duration = Duration::from_nanos(250);
/// How much more than normal the output of a terminal may take while more of it waits.
const PATIENCE: Duration = Duration::from_secs(1);
/// The same, right after some was skipped. So the worker soon goes on, also in a flood that lasts.
const LITTLE_PATIENCE: Duration = Duration::from_millis(50);
/// It is over when nothing was skipped for so long.
const CALM: Duration = Duration::from_secs(1);
/// The newest bytes are never skipped: after a flood, they have the prompt of the shell.
const NEWEST: u64 = 1 << 10;

/// After so much new output, the worker gets a picture: half of what it keeps without one.
const MUCH: u64 = 4 << 20;
/// The shortest time between two pictures of a terminal.
const SELDOM: Duration = Duration::from_secs(1);
/// And so many times as long as the last one took: a few terminals full of colours need 0.3 s.
const RESTS: u32 = 20;
/// The largest picture that fits in a frame, with room for what is around it.
const MOST_PICTURE: usize = MAX_FRAME - 256;
/// The most memory for the images of all terminals, in bytes. Those that have some share it.
const ALL_IMAGES: u64 = 256 << 20;
/// How long the buffer for pictures stays when no picture needs much of it.
const UNUSED: Duration = Duration::from_secs(30);
/// The library reads so much of a picture in one call.
const PIECE: usize = 64 << 10;

pub type Terminal = (WorkerId, ProgramId);
/// Held while news waits here. The end of it tells the worker that there is room again.
pub struct Room {
    pub _permit: OwnedSemaphorePermit,
    pub link: Link,
    pub program: ProgramId,
    /// The place after the news.
    pub at: Place,
}

impl Drop for Room {
    fn drop(&mut self) {
        self.link.took(self.program, self.at);
    }
}

/// What happened to a terminal.
pub enum News {
    Output {
        at: Place,
        time: Time,
        bytes: Vec<u8>,
    },
    /// The whole terminal at a place, which an earlier server saved.
    State {
        at: Place,
        size: Size,
        bytes: Vec<u8>,
    },
    /// What a program left in the pane before this one. This one begins below it.
    Before(Begins),
    /// What comes now is for this size.
    Size(Size),
    /// The output before this place is lost.
    Cut { to: Place },
}

impl News {
    /// The bytes that count for the limit.
    pub fn len(&self) -> usize {
        match self {
            News::Output { bytes, .. } => bytes.len(),
            // Seldom, and at most one for each terminal.
            News::State { .. } | News::Before(_) | News::Size(_) | News::Cut { .. } => 0,
        }
    }

    /// How far a terminal is after it, that was at `place`.
    pub fn after(&self, place: Place) -> Place {
        match self {
            News::Output { at, bytes, .. } => Place(at.0 + bytes.len() as u64),
            News::State { at, .. } => *at,
            News::Cut { to } => *to,
            News::Before(_) | News::Size(_) => place,
        }
    }
}

/// What the screen of a new terminal begins with.
#[derive(Clone)]
pub struct Begins {
    pub size: Size,
    /// The rows that the program before it in the pane left, as output. Empty: there was none.
    pub rows: Vec<u8>,
}

/// What a worker says about a terminal when a connection begins.
pub struct Known {
    pub size: Size,
    /// The end of the output so far.
    pub end: Place,
}

/// What somebody wants to read.
pub struct How {
    /// The most rows from before the screen.
    pub before: usize,
    pub wrapped: Wrapped,
}

pub struct Capture {
    pub shown: Shown,
    /// Some output never came.
    pub lost: bool,
}

/// Which rows from before a picture somebody wants.
pub struct Wanted {
    pub stream: Arc<Stream>,
    /// The number of the picture in the stream.
    pub picture: u64,
    pub part: usize,
    pub rows: usize,
}

/// All images of a terminal: [`Screen::named_images`].
pub type Named = Result<Vec<(Name, u32, u32)>, String>;

enum Reader {
    /// `None`: the terminal cannot say where that picture was.
    Earlier(Wanted, oneshot::Sender<Result<Option<Earlier>, String>>),
    /// The PNG of an image. `None`: it is gone.
    Image(Name, oneshot::Sender<Result<Option<Arc<Vec<u8>>>, String>>),
    Images(oneshot::Sender<Named>),
    Capture(How, oneshot::Sender<Result<Capture, String>>),
    Encode(Typed, oneshot::Sender<Result<Vec<u8>, String>>),
    Leaves(oneshot::Sender<Result<Begins, String>>),
}

/// What somebody types into a terminal. Its bytes depend on what the program set.
pub enum Typed {
    Keys(Vec<Key>),
    /// `enter`: Enter comes after it, in the same piece.
    Text {
        text: String,
        enter: bool,
    },
}

enum Job {
    Open(Option<Known>, Takes, Link),
    /// An empty screen from now on.
    Reset(Link),
    /// The room is free again when this is done.
    Tell(News, Option<Room>),
    Read(Reader),
    /// A client needs a picture that has all output until this place.
    Show(Place, Arc<Stream>),
    Close,
}

/// What the thread gets.
enum Message {
    Job(Terminal, Job),
    /// Of the window, for all terminals.
    Look(Box<Look>),
    /// The memory of a picture that is written.
    Buffer(Vec<u8>),
}

/// Gives jobs to the thread. Nothing here waits.
pub struct Engine(mpsc::Sender<Message>);

impl Engine {
    /// `mark` is for the terminal that it works on, see [`Guard`].
    pub fn start(mark: File) -> io::Result<Engine> {
        let (give, jobs) = mpsc::channel();
        let (tell, begun) = mpsc::channel();
        spawn(move || match Guard::new(mark) {
            Ok(guard) => {
                let _ = tell.send(Ok(()));
                Screens::new(guard).run(&jobs);
            }
            Err(e) => drop(tell.send(Err(e))),
        })?;
        let gone = |_| Err(io::Error::other("the thread of the screens ended"));
        begun.recv().unwrap_or_else(gone)?;
        Ok(Engine(give))
    }

    fn give(&self, terminal: Terminal, job: Job) {
        // The thread is there as long as this.
        let _ = self.0.send(Message::Job(terminal, job));
    }

    /// Gives back what [`Kept::bytes`] had, for the next picture.
    pub fn give_back(&self, picture: Vec<u8>) {
        let _ = self.0.send(Message::Buffer(picture));
    }

    /// What programs hear about the window from now on.
    pub fn look(&self, look: Look) {
        let _ = self.0.send(Message::Look(Box::new(look)));
    }

    /// Makes a screen, or goes on with the one that is there, after a new connection.
    pub fn open(&self, terminal: Terminal, known: Option<Known>, takes: Takes, link: Link) {
        self.give(terminal, Job::Open(known, takes, link));
    }

    /// Makes an empty screen, also in the place of one, whose modes it takes over. It gets no output
    /// from before now.
    pub fn reset(&self, terminal: Terminal, link: Link) {
        self.give(terminal, Job::Reset(link));
    }

    pub fn tell(&self, terminal: Terminal, news: News, room: Option<Room>) {
        self.give(terminal, Job::Tell(news, room));
    }

    /// Gives the stream a picture of the screen, when it has all output until this place.
    pub fn show(&self, terminal: Terminal, from: Place, stream: Arc<Stream>) {
        self.give(terminal, Job::Show(from, stream));
    }

    pub fn close(&self, terminal: Terminal) {
        self.give(terminal, Job::Close);
    }

    /// Waits until the screen has all output that the worker had when the connection began. It can
    /// be dropped at any time. An error is for a person.
    pub async fn read(&self, terminal: Terminal, how: How) -> Result<Capture, String> {
        let (tell, read) = oneshot::channel();
        self.give(terminal, Job::Read(Reader::Capture(how, tell)));
        read.await.unwrap_or_else(|_| gone())
    }

    /// The rows from before a picture of a stream. `None`: they cannot be read from that picture now.
    pub async fn earlier(
        &self,
        terminal: Terminal,
        wanted: Wanted,
    ) -> Result<Option<Earlier>, String> {
        let (tell, read) = oneshot::channel();
        self.give(terminal, Job::Read(Reader::Earlier(wanted, tell)));
        read.await.unwrap_or_else(|_| gone())
    }

    /// The PNG of an image that a picture named. `None`: it is gone.
    pub async fn image(
        &self,
        terminal: Terminal,
        name: Name,
    ) -> Result<Option<Arc<Vec<u8>>>, String> {
        let (tell, read) = oneshot::channel();
        self.give(terminal, Job::Read(Reader::Image(name, tell)));
        read.await.unwrap_or_else(|_| gone())
    }

    pub async fn images(&self, terminal: Terminal) -> Named {
        let (tell, read) = oneshot::channel();
        self.give(terminal, Job::Read(Reader::Images(tell)));
        read.await.unwrap_or_else(|_| gone())
    }

    /// The bytes that the program expects for this, after all output that the engine has.
    pub async fn encode(&self, terminal: Terminal, typed: Typed) -> Result<Vec<u8>, String> {
        let (tell, encoded) = oneshot::channel();
        self.give(terminal, Job::Read(Reader::Encode(typed, tell)));
        encoded.await.unwrap_or_else(|_| gone())
    }

    /// What a program that ended leaves for the next one in its pane.
    pub async fn leaves(&self, terminal: Terminal) -> Result<Begins, String> {
        let (tell, left) = oneshot::channel();
        self.give(terminal, Job::Read(Reader::Leaves(tell)));
        left.await.unwrap_or_else(|_| gone())
    }
}

fn gone<T>() -> Result<T, String> {
    Err("the server has no screen of this terminal".to_owned())
}

/// Starts the thread. A panic in it ends the process.
fn spawn(act: impl FnOnce() + Send + 'static) -> io::Result<()> {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            if thread::panicking() {
                process::abort();
            }
        }
    }
    let act = move || {
        let _guard = Guard;
        act();
    };
    let thread = thread::Builder::new().name("screens".to_owned());
    thread.spawn(act).map(drop)
}

/// Whether the screen of a terminal keeps up with its program. The time is what its output took
/// more than normal, so a flood of normal output has none, however long it is.
enum Pace {
    /// The time since nothing waited.
    KeepsUp(Duration),
    /// Some output was skipped, and the time after that.
    Skips { last: Instant, time: Duration },
}

impl Pace {
    /// Counts what some output took. `true`: too much, so what waits must be skipped.
    fn is_too_much(&mut self, took: Duration, bytes: usize) -> bool {
        let normal = NORMAL * u32::try_from(bytes).unwrap_or(u32::MAX);
        let (time, most) = match self {
            Pace::KeepsUp(time) => (time, PATIENCE),
            Pace::Skips { time, .. } => (time, LITTLE_PATIENCE),
        };
        *time = (*time + took).saturating_sub(normal);
        *time > most
    }

    fn skipped(&mut self) {
        let (last, time) = (Instant::now(), Duration::ZERO);
        *self = Pace::Skips { last, time };
    }

    fn nothing_waits(&mut self) {
        match self {
            Pace::Skips { last, .. } if last.elapsed() < CALM => {}
            Pace::KeepsUp(_) | Pace::Skips { .. } => *self = Pace::KeepsUp(Duration::ZERO),
        }
    }
}

/// What waits for one terminal.
struct Row {
    jobs: VecDeque<Job>,
    /// The end of the output in it.
    end: Place,
    /// The output before this place is skipped.
    skip: Place,
    pace: Pace,
}

/// How far a screen is.
enum Phase {
    /// It reads output from before the connection, until this place. The readers wait.
    CatchesUp(Place, Vec<Reader>),
    Live,
}

/// What a screen has of the output from before it was made.
#[derive(Clone, Copy)]
enum Past {
    /// All that the worker kept.
    Has,
    /// The same, below the rows of [`News::Before`]. The worker does not have those, so it needs a picture as soon
    /// as there is some output.
    HasMore,
    /// Nothing that was written until this moment, and no older picture either when it is to take
    /// nothing. The next server must not read that, so the worker needs a picture from after it.
    LeftOut { until: Time, takes: Takes },
}

struct State {
    screen: Screen,
    /// The status of the screen, and since when the program has it.
    reported: Option<Reported>,
    /// What the state of the server has of that. `None`: nobody knows, after a new connection.
    told: Option<Option<Reported>>,
    size: Size,
    past: Past,
    /// The place of the last picture. Before the first one, the start.
    kept: Place,
    /// Not before this moment comes the next one.
    rests: Instant,
    at: Place,
    /// Where the output of this connection began. What the program asked before gets no answer: it
    /// has one already, or asked while nobody was there.
    begin: Place,
    lost: bool,
    phase: Phase,
    /// The clients that wait for a picture.
    viewers: Vec<(Place, Arc<Stream>)>,
    /// For the last picture of each client: its number, where the rows before it end, and where those before each part
    /// that the client got end. The program can write and the size can change between two parts.
    marks: Vec<(Weak<Stream>, u64, Vec<Mark>)>,
    sending: Sending,
    /// The clients that got a picture while an image was on its way. It is not in that, so they need another one.
    halves: Vec<Weak<Stream>>,
    /// What [`Screen::images_changed`] said last, and whether there are some.
    images: (u64, bool),
    link: Link,
}

/// The memory for pictures. One can have 16 MiB, and a new block of that size for each would stay in
/// the process for a while on macOS. So one block goes to the link and comes back. While it is away,
/// or when a connection ended with it, the next picture gets a new one.
struct Buffer {
    here: Option<Vec<u8>>,
    /// When a picture last needed more than a quarter of it.
    needed: Instant,
}

impl Buffer {
    fn take(&mut self) -> Vec<u8> {
        self.here.take().unwrap_or_default()
    }

    /// The larger one stays when there are two.
    fn put(&mut self, picture: Vec<u8>) {
        if picture.len() >= picture.capacity() / 4 {
            self.needed = Instant::now();
        }
        let here = self.here.as_ref().map_or(0, Vec::capacity);
        if picture.capacity() > here {
            self.here = Some(picture);
        }
    }

    /// When it must go.
    fn ends(&self) -> Option<Instant> {
        self.here.as_ref().map(|_| self.needed + UNUSED)
    }

    fn drop_unused(&mut self) {
        if self.ends().is_some_and(|ends| ends <= Instant::now()) {
            self.here = None;
        }
    }
}

struct Screens {
    guard: Guard,
    buffer: Buffer,
    /// `None`: no window said it yet.
    look: Option<Box<Look>>,
    states: BTreeMap<Terminal, State>,
    rows: BTreeMap<Terminal, Row>,
    /// Whose row has something, the next one first.
    turns: VecDeque<Terminal>,
    /// Which worker needs a picture of a terminal, and when.
    pictures: BTreeMap<Terminal, Instant>,
}

impl Screens {
    fn new(guard: Guard) -> Screens {
        Screens {
            guard,
            buffer: Buffer {
                here: None,
                needed: Instant::now(),
            },
            look: None,
            states: BTreeMap::new(),
            rows: BTreeMap::new(),
            turns: VecDeque::new(),
            pictures: BTreeMap::new(),
        }
    }

    fn run(mut self, messages: &mpsc::Receiver<Message>) {
        loop {
            if self.turns.is_empty() {
                let next = self.pictures.values().copied().chain(self.buffer.ends());
                let message = match next.min() {
                    None => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    Some(next) => messages.recv_timeout(next.duration_since(Instant::now())),
                };
                match message {
                    Ok(message) => self.take(message),
                    Err(RecvTimeoutError::Timeout) => {}
                    // The server ends.
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            while let Ok(message) = messages.try_recv() {
                self.take(message);
            }
            self.give_pictures();
            self.buffer.drop_unused();
            if let Some(terminal) = self.turns.pop_front() {
                self.turn(terminal);
            }
        }
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Job(terminal, job) => self.put(terminal, job),
            Message::Look(look) => self.wear(look),
            Message::Buffer(picture) => self.buffer.put(picture),
        }
    }

    fn wear(&mut self, look: Box<Look>) {
        if self.look.as_ref() == Some(&look) {
            return;
        }
        for (terminal, state) in &mut self.states {
            // Without memory for it, the answers of before stay.
            let set = |_: &_| state.screen.set_look(&look).is_ok();
            if self.guard.with(terminal, set) {
                state.tell_look(&self.guard, terminal);
            }
        }
        self.look = Some(look);
    }

    fn give_pictures(&mut self) {
        let now = Instant::now();
        for (terminal, _) in self.pictures.extract_if(.., |_, when| *when <= now) {
            // Otherwise the next output asks for it again.
            if let Some(state) = self.states.get_mut(&terminal)
                && !state.is_in_an_image()
            {
                state.give_picture(&self.guard, &terminal, &mut self.buffer);
            }
        }
    }

    fn put(&mut self, terminal: Terminal, job: Job) {
        let row = self.rows.entry(terminal.clone()).or_insert_with(|| Row {
            jobs: VecDeque::new(),
            end: Place(0),
            skip: Place(0),
            pace: Pace::KeepsUp(Duration::ZERO),
        });
        if let Job::Tell(news, _) = &job {
            row.end = news.after(row.end);
        }
        if row.jobs.is_empty() {
            self.turns.push_back(terminal);
        }
        row.jobs.push_back(job);
    }

    /// Does what waits for this terminal, until its time is over.
    fn turn(&mut self, terminal: Terminal) {
        let until = Instant::now() + TURN;
        while let Some(row) = self.rows.get_mut(&terminal) {
            let Some(job) = row.jobs.pop_front() else {
                row.pace.nothing_waits();
                if !self.states.contains_key(&terminal) {
                    self.rows.remove(&terminal);
                }
                return;
            };
            match job {
                Job::Open(known, takes, link) => self.open(&terminal, known, takes, link),
                Job::Reset(link) => self.reset(&terminal, link),
                Job::Tell(News::Output { at, time, bytes }, room) => {
                    if let Some(state) = self.states.get_mut(&terminal) {
                        let output = (at, time, &bytes[..]);
                        let (guard, buffer) = (&self.guard, &mut self.buffer);
                        let done = state.follow(guard, &terminal, row, output, until, buffer);
                        if state.wants_picture() {
                            let when = self.pictures.entry(terminal.clone());
                            when.or_insert(state.rests);
                        }
                        if done < bytes.len() {
                            let (at, bytes) = (Place(at.0 + done as u64), bytes[done..].to_vec());
                            let rest = News::Output { at, time, bytes };
                            row.jobs.push_front(Job::Tell(rest, room));
                        }
                    }
                }
                Job::Tell(news, _) => self.hear(&terminal, news),
                Job::Read(reader) => self.read(&terminal, reader),
                Job::Show(from, stream) => match self.states.get_mut(&terminal) {
                    Some(state) => {
                        state.viewers.push((from, stream));
                        state.go_on(&self.guard, &terminal, &mut self.buffer);
                    }
                    None => stream.has_no_screen(),
                },
                Job::Close => {
                    let state = self.states.remove(&terminal);
                    self.pictures.remove(&terminal);
                    let had_images = state.as_ref().is_some_and(|state| state.images.1);
                    self.guard.with(&terminal, |_| drop(state));
                    if had_images {
                        sys::give_memory_back();
                    }
                }
            }
            self.share_images(&terminal);
            let waits = self
                .rows
                .get(&terminal)
                .is_some_and(|row| !row.jobs.is_empty());
            if waits && Instant::now() >= until {
                self.turns.push_back(terminal);
                return;
            }
        }
    }

    /// Gives each terminal that has images its part of the memory for them, when those of this one changed.
    fn share_images(&mut self, terminal: &Terminal) {
        let Some(state) = self.states.get_mut(terminal) else {
            return;
        };
        let changed = state.screen.images_changed().unwrap_or(0);
        if changed == state.images.0 {
            return;
        }
        let has = |_: &_| state.screen.images().is_ok_and(|images| !images.is_empty());
        state.images = (changed, self.guard.with(terminal, has));
        let count = self.states.values().filter(|state| state.images.1).count();
        let part = MOST_IMAGES.min(ALL_IMAGES / count.max(1) as u64);
        for (terminal, state) in self.states.iter_mut().filter(|(_, state)| state.images.1) {
            // Without memory for it, the one before stays.
            let _ = self
                .guard
                .with(terminal, |_| state.screen.limit_images(part));
        }
    }

    fn open(&mut self, terminal: &Terminal, known: Option<Known>, takes: Takes, link: Link) {
        let known = known.unwrap_or(Known {
            size: first_size(),
            end: Place(0),
        });
        if !self.states.contains_key(terminal) {
            self.make(terminal, known.size, takes, link.clone());
        }
        let Some(state) = self.states.get_mut(terminal) else {
            return;
        };
        state.link = link;
        // The connection before can have ended with it.
        state.told = None;
        state.begin = known.end;
        state.phase = match std::mem::replace(&mut state.phase, Phase::Live) {
            Phase::CatchesUp(_, readers) => Phase::CatchesUp(known.end, readers),
            Phase::Live => Phase::CatchesUp(known.end, Vec::new()),
        };
        state.go_on(&self.guard, terminal, &mut self.buffer);
    }

    fn make(&mut self, terminal: &Terminal, size: Size, takes: Takes, link: Link) {
        let Ok(screen) = self
            .guard
            .with(terminal, |_| blank(size, self.look.as_deref()))
        else {
            // There is no memory. Readers hear that there is no screen.
            return;
        };
        let until = sys::now();
        let state = State {
            screen,
            reported: None,
            told: None,
            size,
            past: match takes {
                Takes::Everything => Past::Has,
                Takes::Picture | Takes::Nothing => Past::LeftOut { until, takes },
            },
            kept: Place(0),
            rests: Instant::now(),
            at: Place(0),
            begin: Place(0),
            lost: takes == Takes::Nothing,
            phase: Phase::Live,
            viewers: Vec::new(),
            marks: Vec::new(),
            sending: Sending::default(),
            halves: Vec::new(),
            images: (0, false),
            link,
        };
        self.states.insert(terminal.clone(), state);
    }

    /// The rows that wait can have output from before. It is left out by its time.
    fn reset(&mut self, terminal: &Terminal, link: Link) {
        let mut old = self.states.remove(terminal);
        self.pictures.remove(terminal);
        let viewers = (old.as_mut()).map(|old| std::mem::take(&mut old.viewers));
        let known = (old.as_ref()).map(|old| (old.size, old.at, old.begin));
        let reported = old.as_ref().and_then(|old| old.reported.clone());
        let status = old.as_ref().and_then(|old| old.screen.status().cloned());
        // The program goes on and is told nothing, so what it set must stay. One that hears new
        // sizes by a mode would never draw again without it.
        let modes = self.guard.with(terminal, |calls| {
            let modes = old.as_ref().map(|old| old.screen.modes());
            calls.next();
            // Whoever still waits for the old one hears that it is gone.
            drop(old);
            modes
        });
        let (size, at, begin) = known.unwrap_or((first_size(), Place(0), Place(0)));
        self.make(terminal, size, Takes::Nothing, link);
        if let Some(state) = self.states.get_mut(terminal) {
            (state.at, state.kept, state.begin) = (at, at, begin);
            state.viewers = viewers.unwrap_or_default();
            state.reported = reported;
            state.screen.set_status(status);
            if let Some(Ok(modes)) = modes {
                // The answer is the size, which the program knows.
                self.guard.with(terminal, |_| state.screen.write(&modes));
            }
        }
    }

    fn hear(&mut self, terminal: &Terminal, news: News) {
        let Some(state) = self.states.get_mut(terminal) else {
            return;
        };
        let after = news.after(state.at);
        match news {
            News::Output { .. } => unreachable!("it goes to `State::follow`"),
            News::State { .. } if state.takes_nothing() => state.kept = after,
            News::State { size, bytes, .. } => {
                let made = self.guard.with(terminal, |calls| {
                    let mut screen = blank(size, self.look.as_deref())?;
                    for piece in bytes.chunks(PIECE) {
                        calls.next();
                        screen.write(piece);
                    }
                    calls.next();
                    state.screen = screen;
                    state.size = size;
                    Ok::<_, Error>(())
                });
                // Without one, the old screen goes on, and what was between is missing in it.
                state.lost = made.is_err();
                state.sending = Sending::default();
                state.kept = after;
                state.look_at_status(None);
            }
            // It comes again with each connection.
            News::Before(Begins { rows, .. }) => {
                self.guard.with(terminal, |calls| {
                    for piece in rows.chunks(PIECE) {
                        calls.next();
                        state.screen.write(piece);
                    }
                });
                state.past = Past::HasMore;
            }
            News::Size(size) if size == state.size => {}
            News::Size(size) => {
                let resized = self.guard.with(terminal, |_| {
                    let cell = (size.cell_width, size.cell_height);
                    state.screen.resize(size.cols.get(), size.rows.get(), cell)
                });
                state.size = size;
                match (resized, &state.phase) {
                    (Ok(told), Phase::Live) => state.say(terminal, told, sys::now()),
                    // The program heard of this one long ago.
                    (Ok(_), Phase::CatchesUp(..)) => {}
                    (Err(_), _) => state.lost = true,
                }
            }
            News::Cut { .. } => {
                state.lose(&self.guard, terminal);
                state.sending = Sending::default();
            }
        }
        state.at = after;
        state.go_on(&self.guard, terminal, &mut self.buffer);
    }

    fn read(&mut self, terminal: &Terminal, reader: Reader) {
        // Without a screen, the reader is dropped, and whoever asked hears that.
        if let Some(state) = self.states.get_mut(terminal) {
            match &mut state.phase {
                Phase::CatchesUp(_, readers) => readers.push(reader),
                Phase::Live => state.show(&self.guard, terminal, reader),
            }
        }
    }
}

fn blank(size: Size, look: Option<&Look>) -> Result<Screen, Error> {
    let mut screen = Screen::new(size.cols.get(), size.rows.get())?;
    let cell = (size.cell_width, size.cell_height);
    screen.resize(size.cols.get(), size.rows.get(), cell)?;
    if let Some(look) = look {
        screen.set_look(look)?;
    }
    Ok(screen)
}

impl State {
    /// Reads output, slice by slice, until `until`. Gives how many bytes are done.
    fn follow(
        &mut self,
        guard: &Guard,
        terminal: &Terminal,
        row: &mut Row,
        (at, time, bytes): (Place, Time, &[u8]),
        until: Instant,
        buffer: &mut Buffer,
    ) -> usize {
        let to_skip = |row: &Row| (row.skip.0.saturating_sub(at.0) as usize).min(bytes.len());
        if let Past::LeftOut { until, .. } = self.past {
            if time <= until {
                self.lose(guard, terminal);
                self.at = Place(at.0 + bytes.len() as u64);
                self.go_on(guard, terminal, buffer);
                return bytes.len();
            }
            self.leave_behind(guard, terminal, buffer);
        }
        let first = to_skip(row);
        self.pass(guard, terminal, at, &bytes[..first], row.skip);
        let mut done = first;
        let begin = sys::busy();
        let trap = done + guard.trap(&bytes[done..]);
        guard.with(terminal, |calls| {
            while done < bytes.len() {
                let slice = &bytes[done..bytes.len().min(done + SLICE)];
                calls.next();
                if trap < done + slice.len() {
                    guard.spring(&bytes[trap..]);
                }
                self.write(terminal, Place(at.0 + done as u64), time, slice);
                done += slice.len();
                if Instant::now() >= until {
                    break;
                }
            }
        });
        let took = sys::busy().saturating_sub(begin);
        let newest = Place(row.end.0.saturating_sub(NEWEST));
        if row.pace.is_too_much(took, done - first) && newest.0 > at.0 + done as u64 {
            row.skip = newest;
            row.pace.skipped();
            self.lose(guard, terminal);
            let from = done;
            done = done.max(to_skip(row));
            let place = Place(at.0 + from as u64);
            self.pass(guard, terminal, place, &bytes[from..done], row.skip);
        }
        self.at = Place(at.0 + done as u64);
        self.go_on(guard, terminal, buffer);
        done
    }

    /// These are skipped, as all is before `until`. What comes after it can be the rest of an image, which is no text:
    /// so it gets the start of a sequence that shows nothing.
    fn pass(
        &mut self,
        guard: &Guard,
        terminal: &Terminal,
        at: Place,
        skipped: &[u8],
        until: Place,
    ) {
        self.sending.read(skipped);
        let is_last = !skipped.is_empty() && at.0 + skipped.len() as u64 == until.0;
        if is_last && self.sending.is_inside() {
            guard.with(terminal, |_| self.screen.write(b"\x1b_"));
        }
    }

    /// The output between two places is missing.
    fn lose(&mut self, guard: &Guard, terminal: &Terminal) {
        guard.with(terminal, |_| self.screen.cancel());
        self.lost = true;
    }

    fn takes_nothing(&self) -> bool {
        let takes = Takes::Nothing;
        matches!(self.past, Past::LeftOut { takes: now, .. } if now == takes)
    }

    /// Not while it leaves output out: such a picture would stand for output that is not in it yet.
    fn wants_picture(&self) -> bool {
        let new = self.at.0.saturating_sub(self.kept.0);
        match self.past {
            Past::Has => new >= MUCH,
            Past::HasMore => new > 0,
            Past::LeftOut { .. } => false,
        }
    }

    /// A picture would have only half of what the program sends now. The worker drops output at 8 MiB, so an image that
    /// is longer than what is left until there does not count.
    fn is_in_an_image(&self) -> bool {
        self.sending.is_open() && self.at.0.saturating_sub(self.kept.0) < MUCH + MUCH / 2
    }

    /// All that was to be left out is behind this screen. With a picture, that is so for the next
    /// server too.
    fn leave_behind(&mut self, guard: &Guard, terminal: &Terminal, buffer: &mut Buffer) {
        if let Past::LeftOut { .. } = self.past
            && self.give_picture(guard, terminal, buffer)
        {
            self.past = Past::Has;
        }
    }

    /// Gives the worker the whole screen as it is now. When that is too large, it has no rows from
    /// before the screen. `false`: the worker keeps the picture before, if it has one.
    fn give_picture(&mut self, guard: &Guard, terminal: &Terminal, buffer: &mut Buffer) -> bool {
        let begin = sys::busy();
        let mut bytes = buffer.take();
        let fits = [Has::All, Has::ScreenOnly].into_iter().any(|has| {
            let picture = |_: &_| {
                self.screen
                    .picture(has, Images::Whole, MOST_PICTURE, &mut bytes)
            };
            let made = guard.with(terminal, picture);
            made == Ok(true) && bytes.len() <= MOST_PICTURE
        });
        let took = sys::busy().saturating_sub(begin);
        self.rests = Instant::now() + SELDOM.max(took * RESTS);
        if !fits {
            buffer.put(bytes);
            return false;
        }
        self.kept = self.at;
        self.link.keep(Kept {
            program: terminal.1,
            at: self.at,
            size: self.size,
            bytes,
            passes: matches!(self.past, Past::LeftOut { .. }),
        });
        if let Past::HasMore = self.past {
            self.past = Past::Has;
        }
        true
    }

    /// Only inside of [`Guard::with`].
    fn write(&mut self, terminal: &Terminal, at: Place, time: Time, bytes: &[u8]) {
        let old = self.begin.0.saturating_sub(at.0).min(bytes.len() as u64);
        let (old, new) = bytes.split_at(old as usize);
        self.screen.write(old);
        let answers = self.screen.write(new);
        self.look_at_status(Some(time));
        for report in self.screen.resumes() {
            (self.link).resumes(terminal.1, report, sys::seconds_since_1970(time));
        }
        self.at = Place(at.0 + bytes.len() as u64);
        self.sending.read(bytes);
        if !self.halves.is_empty() && !self.sending.is_open() {
            let halves = std::mem::take(&mut self.halves);
            let streams = halves.iter().filter_map(Weak::upgrade);
            streams.for_each(|stream| stream.miss(self.at));
        }
        self.say(terminal, answers, time);
    }

    /// Answers what the program asked at that time, or tells it something. The link looks if it is
    /// too late.
    fn say(&mut self, terminal: &Terminal, bytes: Vec<u8>, asked: Time) {
        if bytes.is_empty() {
            return;
        }
        self.link.say(Said {
            program: terminal.1,
            answers: self.at,
            asked,
            bytes,
        });
    }

    /// Not while it catches up: then it is not known yet if the program wants to hear it.
    fn tell_look(&mut self, guard: &Guard, terminal: &Terminal) {
        if let Phase::Live = self.phase {
            let news = guard.with(terminal, |_| self.screen.look_news());
            self.say(terminal, news.unwrap_or_default().to_vec(), sys::now());
        }
    }

    /// `time`: when the output came that the screen has now.
    fn look_at_status(&mut self, time: Option<Time>) {
        let said = (self.screen.status()).map(|said| {
            let asks = said.asks.as_deref().and_then(one_line);
            (status_of(said.status), &said.app, asks)
        });
        let known =
            (self.reported.as_ref()).map(|known| (known.status, &known.app, known.asks.clone()));
        if said != known {
            let since = time.map(sys::seconds_since_1970);
            self.reported = said.map(|(status, app, asks)| Reported {
                status,
                app: app.clone(),
                asks,
                model: None,
                context: None,
                since,
            });
        }
    }

    /// Lets the readers read when it has caught up, and gives the clients their pictures.
    fn go_on(&mut self, guard: &Guard, terminal: &Terminal, buffer: &mut Buffer) {
        if let Phase::CatchesUp(until, _) = self.phase
            && self.at >= until
            && let Phase::CatchesUp(_, readers) = std::mem::replace(&mut self.phase, Phase::Live)
        {
            self.leave_behind(guard, terminal, buffer);
            self.tell_status(terminal);
            // It can be another one than before the connection.
            self.tell_look(guard, terminal);
            for reader in readers {
                self.show(guard, terminal, reader);
            }
        }
        self.tell_status(terminal);
        if let Phase::Live = self.phase
            && self.viewers.iter().any(|(from, _)| self.at >= *from)
        {
            let mut bytes = buffer.take();
            let picture = |_: &_| {
                let (has, images) = (Has::ScreenOnly, Images::Names);
                self.screen.picture(has, images, usize::MAX, &mut bytes)
            };
            let made = guard.with(terminal, picture);
            let mut pictured = Vec::new();
            for (_, stream) in self.viewers.extract_if(.., |(from, _)| self.at >= *from) {
                match made {
                    Ok(true) => {
                        let number = stream.pictured(self.at, self.size, self.lost, &bytes);
                        pictured.extend(number.map(|number| (stream, number)));
                    }
                    Ok(false) => stream.not_pictured(self.at),
                    Err(_) => stream.has_no_screen(),
                }
            }
            if self.sending.is_open() {
                let halves = pictured.iter().map(|(stream, _)| Arc::downgrade(stream));
                self.halves.extend(halves);
            }
            guard.with(terminal, |_| self.mark(pictured));
            buffer.put(bytes);
        }
    }

    /// The screen is what these streams have in their pictures now. Only inside of [`Guard::with`].
    fn mark(&mut self, pictured: Vec<(Arc<Stream>, u64)>) {
        let is_new = |old: &Weak<Stream>| {
            (pictured.iter()).any(|(stream, _)| std::ptr::eq(old.as_ptr(), Arc::as_ptr(stream)))
        };
        (self.marks).retain(|(old, ..)| old.strong_count() > 0 && !is_new(old));
        for (stream, number) in pictured {
            // Without memory for it, the client gets no earlier rows.
            if let Ok(mark) = self.screen.mark() {
                self.marks
                    .push((Arc::downgrade(&stream), number, vec![mark]));
            }
        }
    }

    /// Only inside of [`Guard::with`].
    fn earlier(&mut self, wanted: &Wanted) -> Result<Option<Earlier>, Error> {
        let marks = self.marks.iter_mut().find(|(stream, number, _)| {
            std::ptr::eq(stream.as_ptr(), Arc::as_ptr(&wanted.stream)) && *number == wanted.picture
        });
        let Some((.., marks)) = marks else {
            return Ok(None);
        };
        let Some(mark) = marks.get(wanted.part) else {
            return Ok(None);
        };
        let mut earlier = (self.screen).earlier(mark, wanted.rows, EARLIER_BYTES)?;
        if let Some(earlier) = &mut earlier {
            marks.truncate(wanted.part + 1);
            marks.push(std::mem::replace(&mut earlier.before, Mark::Nothing));
        }
        Ok(earlier)
    }

    /// Not while it catches up: that is what the program did before.
    fn tell_status(&mut self, terminal: &Terminal) {
        if let Phase::Live = self.phase
            && self.told.as_ref() != Some(&self.reported)
        {
            self.told = Some(self.reported.clone());
            self.link.reports(terminal.1, self.reported.clone());
        }
    }

    /// Whoever asked can have stopped waiting.
    fn show(&mut self, guard: &Guard, terminal: &Terminal, reader: Reader) {
        match reader {
            Reader::Capture(how, tell) => {
                let shown = guard.with(terminal, |_| self.screen.shown(how.before, how.wrapped));
                let capture = shown.map(|shown| Capture {
                    shown,
                    lost: self.lost,
                });
                let _ = tell.send(capture.map_err(|e| e.to_string()));
            }
            Reader::Earlier(wanted, tell) => {
                let earlier = guard.with(terminal, |_| self.earlier(&wanted));
                let _ = tell.send(earlier.map_err(|e| e.to_string()));
            }
            Reader::Image(name, tell) => {
                let png = guard.with(terminal, |_| self.screen.png(name));
                let _ = tell.send(png.map_err(|e| e.to_string()));
            }
            Reader::Images(tell) => {
                let images = guard.with(terminal, |_| self.screen.named_images());
                let _ = tell.send(images.map_err(|e| e.to_string()));
            }
            Reader::Encode(typed, tell) => {
                let encoded = guard.with(terminal, |_| match typed {
                    Typed::Keys(keys) => self.screen.press(&keys),
                    Typed::Text { text, enter } => {
                        let enter = if enter { &[Key::ENTER][..] } else { &[] };
                        let text = match text.is_empty() {
                            true => Vec::new(),
                            false => self.screen.paste(&text)?,
                        };
                        Ok([text, self.screen.press(enter)?].concat())
                    }
                });
                let _ = tell.send(encoded.map_err(|e| e.to_string()));
            }
            Reader::Leaves(tell) => {
                let mut rows = Vec::new();
                let fits = [Has::All, Has::ScreenOnly].into_iter().any(|has| {
                    let leaves = |_: &_| self.screen.leaves(has, MOST_PICTURE, &mut rows);
                    guard.with(terminal, leaves).is_ok()
                });
                let size = self.size;
                let left = fits.then_some(Begins { size, rows });
                let _ = tell.send(left.ok_or_else(|| "its rows are too large".to_owned()));
            }
        }
    }
}

/// A program chose this text, and the window shows it: without what hides, turns, or breaks a line.
pub fn one_line(text: &str) -> Option<String> {
    let odd = |c: char| c.is_control() || turns_or_hides(c);
    let words = text.split(|c: char| c.is_whitespace() || odd(c));
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    (!words.is_empty()).then(|| words.join(" "))
}

fn status_of(status: kea_term::Status) -> Status {
    use kea_term::{Need as Needs, Status as Says};
    match status {
        Says::Idle => Status::Idle,
        Says::Working => Status::Working,
        Says::Blocked(kind) => Status::Blocked {
            kind: kind.map(|kind| match kind {
                Needs::Permission => Need::Permission,
                Needs::Question => Need::Question,
                Needs::Auth => Need::Auth,
            }),
        },
        Says::Done => Status::Done,
        Says::Error => Status::Error,
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    use super::*;

    const PROGRAM: ProgramId = ProgramId(1);

    #[test]
    fn what_a_program_asks_is_one_line_with_nothing_that_hides_or_turns() {
        let one = |text| one_line(text);
        assert_eq!(one("  rm\ta\n b \u{1b}[2J"), Some("rm a b [2J".to_owned()));
        assert_eq!(one("ls \u{202e}gnp.exe"), Some("ls gnp.exe".to_owned()));
        assert_eq!(one(" \u{200b}\n"), None);
    }

    fn engine() -> Engine {
        Engine::start(File::options().write(true).open("/dev/null").unwrap()).unwrap()
    }

    fn terminal() -> Terminal {
        (WorkerId::try_from("00000001".to_owned()).unwrap(), PROGRAM)
    }

    fn output(at: u64, bytes: &[u8]) -> News {
        let (at, time, bytes) = (Place(at), sys::now(), bytes.to_vec());
        News::Output { at, time, bytes }
    }

    fn size(cols: u16, rows: u16) -> Size {
        let [cols, rows] = [cols, rows].map(|n| NonZeroU16::new(n).unwrap());
        Size {
            cols,
            rows,
            ..first_size()
        }
    }

    const HOW: How = How {
        before: 0,
        wrapped: Wrapped::Rows,
    };

    fn wait<T>(what: impl Future<Output = T>) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        runtime.unwrap().block_on(what)
    }

    fn read(engine: &Engine) -> Capture {
        wait(engine.read(terminal(), HOW)).unwrap()
    }

    #[test]
    fn a_terminal_does_not_wait_until_another_one_is_done() {
        let engine = engine();
        let other = (terminal().0, ProgramId(2));
        for terminal in [terminal(), other.clone()] {
            engine.open(terminal, None, Takes::Everything, Link::to_nobody().0);
        }
        // Resets, which take about 0.4 s together.
        engine.tell(terminal(), output(0, &b"\x1bc".repeat(5000)), None);
        let first = wait(async {
            tokio::select! {
                biased;
                _ = engine.read(terminal(), HOW) => "the busy one",
                _ = engine.read(other, HOW) => "the other one",
            }
        });
        assert_eq!(first, "the other one");
    }

    #[test]
    fn only_output_that_is_far_from_normal_is_too_much() {
        let frame = 64 << 10;
        // Random bytes on a slow machine, for more than two minutes.
        let mut pace = Pace::KeepsUp(Duration::ZERO);
        let slow = Duration::from_nanos(200) * frame;
        assert!((0..10_000).all(|_| !pace.is_too_much(slow, frame as usize)));
        // Resets: first it has patience, then little.
        let took = Duration::from_millis(5);
        let mut until_skip = || {
            let slices = (1..).find(|_| pace.is_too_much(took, 128)).unwrap();
            pace.skipped();
            slices
        };
        assert_eq!((until_skip(), until_skip()), (202, 11));
    }

    #[test]
    fn a_new_size_is_shown_and_told_only_to_a_program_that_is_there_now() {
        let engine = engine();
        let (link, mut said) = Link::to_nobody();
        let asks = b"\x1b[?2048h";
        let known = Known {
            size: first_size(),
            end: Place(asks.len() as u64 + 1),
        };
        engine.open(terminal(), Some(known), Takes::Everything, link);
        engine.tell(terminal(), output(0, asks), None);
        engine.tell(terminal(), News::Size(size(100, 30)), None);
        engine.tell(terminal(), output(asks.len() as u64, b"x"), None);
        let shown = read(&engine).shown;
        assert_eq!((shown.cols, shown.rows, said()), (100, 30, None));
        engine.tell(terminal(), News::Size(size(90, 20)), None);
        assert_eq!(read(&engine).shown.cols, 90);
        assert_eq!(said().unwrap(), b"\x1b[48;20;90;0;0t");
    }

    #[test]
    fn a_sequence_whose_end_is_lost_takes_nothing_with_it() {
        let engine = engine();
        engine.open(terminal(), None, Takes::Everything, Link::to_nobody().0);
        engine.tell(terminal(), output(0, b"a\x1b]2;title"), None);
        engine.tell(terminal(), News::Cut { to: Place(100) }, None);
        engine.tell(terminal(), output(100, b"b"), None);
        let Capture { shown, lost } = read(&engine);
        assert_eq!((shown.screen[0].as_str(), lost), ("ab", true));
    }

    #[test]
    fn after_a_skip_the_rest_of_an_image_is_no_text() {
        let mark = File::options().write(true).open("/dev/null").unwrap();
        let mut screens = Screens::new(Guard::new(mark).unwrap());
        let terminal = terminal();
        screens.open(&terminal, None, Takes::Everything, Link::to_nobody().0);
        let image = format!("\x1b_Ga=t,f=32,s=40,v=40,i=5;{}\x1b\\", "A".repeat(4000));
        let bytes = [b"a", image.as_bytes(), b"b"].concat();
        // Its output took too long before, so the next one is skipped, in two pieces.
        let mut row = Row {
            jobs: VecDeque::new(),
            end: Place(bytes.len() as u64),
            skip: Place(0),
            pace: Pace::KeepsUp(PATIENCE * 10),
        };
        let state = screens.states.get_mut(&terminal).unwrap();
        let (guard, buffer) = (&screens.guard, &mut screens.buffer);
        let mut at = 0;
        for end in [2000, bytes.len()] {
            while at < end {
                let output = (Place(at as u64), sys::now(), &bytes[at..end]);
                let until = Instant::now() + TURN;
                at += state.follow(guard, &terminal, &mut row, output, until, buffer);
            }
        }
        assert!(row.skip > Place(2000), "it skipped");
        let shown = state.screen.shown(0, Wrapped::Rows).unwrap();
        assert_eq!(shown.screen[0], "ab");
    }

    #[test]
    fn a_picture_uses_the_memory_that_came_back() {
        let engine = engine();
        let (link, mut said) = Link::to_nobody();
        engine.open(terminal(), None, Takes::Everything, link);
        // More than the picture needs by itself.
        let room = 3 << 20;
        engine.give_back(Vec::with_capacity(room));
        let text = b"some text\r\n".repeat(MUCH as usize / 11 + 1);
        engine.tell(terminal(), output(0, &text), None);
        let until = Instant::now() + Duration::from_secs(60);
        let picture = loop {
            if let Some(picture) = said() {
                break picture;
            }
            assert!(Instant::now() < until, "no picture came");
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(picture.capacity(), room);
    }

    #[test]
    fn a_picture_waits_for_the_rest_of_an_image() {
        let engine = engine();
        let (link, mut said) = Link::to_nobody();
        engine.open(terminal(), None, Takes::Everything, link);
        let mut begin = b"some text\r\n".repeat(MUCH as usize / 11 + 1);
        // 400 bytes in Base64, in two parts.
        let pixels = "A".repeat(268);
        begin.extend(b"\x1b_Ga=T,U=1,q=2,f=32,s=10,v=10,c=2,r=1,i=5,m=1;");
        begin.extend(pixels.bytes().chain(*b"\x1b\\"));
        engine.tell(terminal(), output(0, &begin), None);
        read(&engine);
        assert_eq!(said(), None);
        let rest = format!("\x1b_Gm=0;{}==\x1b\\", &pixels[2..]);
        engine.tell(
            terminal(),
            output(begin.len() as u64, rest.as_bytes()),
            None,
        );
        let until = Instant::now() + Duration::from_secs(60);
        let picture = loop {
            if let Some(picture) = said() {
                break String::from_utf8(picture).unwrap();
            }
            assert!(Instant::now() < until, "no picture came");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(picture.contains("\x1b_Ga=p,"));
    }

    /// Also when small pictures go on using it.
    #[test]
    fn a_large_buffer_for_pictures_goes_when_only_small_ones_come() {
        let mut buffer = Buffer {
            here: None,
            needed: Instant::now() - UNUSED,
        };
        let mut picture = Vec::with_capacity(1 << 20);
        picture.push(b'x');
        buffer.put(picture);
        buffer.drop_unused();
        assert_eq!(buffer.here, None);
        buffer.put(vec![b'x'; 1 << 20]);
        buffer.drop_unused();
        assert!(buffer.here.is_some());
    }

    /// Runs itself again, because the process ends.
    #[test]
    fn a_panic_in_the_thread_ends_the_server() {
        if std::env::var_os("KEA_TEST_PANICS").is_some() {
            spawn(|| panic!("a bug")).unwrap();
            thread::sleep(Duration::from_secs(60));
            return;
        }
        let name = "engine::tests::a_panic_in_the_thread_ends_the_server";
        // The system need not keep an image of this crash.
        let mut again = Command::new("sh");
        let out = again
            .args(["-c", r#"ulimit -c 0; exec "$0" --exact "$1""#])
            .arg(std::env::current_exe().unwrap())
            .arg(name)
            .env("KEA_TEST_PANICS", "1")
            .output();
        assert_eq!(out.unwrap().status.signal(), Some(libc::SIGABRT));
    }
}
