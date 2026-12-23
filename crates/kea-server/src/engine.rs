//! The screens of all terminals, in a thread of their own, so that a busy one never stops a command.
//!
//! Each terminal has a row of its own: what its program writes, in the order in which the worker
//! said it, and whoever wants to read. So a screen has all output that came before the question. The
//! terminals take turns by time, because some output costs a thousand times more than other. A
//! program that writes too much of that loses some of it on its screen, or its worker would stand
//! still, and all other programs of the project with it. See [`Pace`].
//!
//! A crash of the library ends the whole server, and the next one reads the same output again. So
//! does a panic here: a server without this thread would go on without screens. All that can crash
//! goes through [`Screens::with`].

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::process;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use kea_protocol::state::WorkerId;
use kea_protocol::worker::{Place, ProgramId, Size, Time};
use kea_term::{Error, Screen, Shown, Wrapped};
use tokio::sync::{OwnedSemaphorePermit, oneshot};

use crate::commands::first_size;
use crate::link::{Link, Said};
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

pub type Terminal = (WorkerId, ProgramId);
/// Held while output waits here.
pub type Room = OwnedSemaphorePermit;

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
            News::State { .. } | News::Size(_) | News::Cut { .. } => 0,
        }
    }

    /// How far a terminal is after it, that was at `place`.
    pub fn after(&self, place: Place) -> Place {
        match self {
            News::Output { at, bytes, .. } => Place(at.0 + bytes.len() as u64),
            News::State { at, .. } => *at,
            News::Cut { to } => *to,
            News::Size(_) => place,
        }
    }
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

type Reader = (How, oneshot::Sender<Result<Capture, String>>);

enum Job {
    Open(Option<Known>, Link),
    /// The room is free again when this is done.
    Tell(News, Option<Room>),
    Read(Reader),
    Close,
}

/// Gives jobs to the thread. Nothing here waits.
pub struct Engine(mpsc::Sender<(Terminal, Job)>);

impl Engine {
    pub fn start() -> io::Result<Engine> {
        let (give, jobs) = mpsc::channel();
        spawn(move || Screens::default().run(&jobs))?;
        Ok(Engine(give))
    }

    fn give(&self, terminal: Terminal, job: Job) {
        // The thread is there as long as this.
        let _ = self.0.send((terminal, job));
    }

    /// Makes a screen, or goes on with the one that is there, after a new connection.
    pub fn open(&self, terminal: Terminal, known: Option<Known>, link: Link) {
        self.give(terminal, Job::Open(known, link));
    }

    pub fn tell(&self, terminal: Terminal, news: News, room: Option<Room>) {
        self.give(terminal, Job::Tell(news, room));
    }

    pub fn close(&self, terminal: Terminal) {
        self.give(terminal, Job::Close);
    }

    /// Waits until the screen has all output that the worker had when the connection began. It can
    /// be dropped at any time. An error is for a person.
    pub async fn read(&self, terminal: Terminal, how: How) -> Result<Capture, String> {
        let (tell, read) = oneshot::channel();
        self.give(terminal, Job::Read((how, tell)));
        let gone = || Err("the server has no screen of this terminal".to_owned());
        read.await.unwrap_or_else(|_| gone())
    }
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

struct State {
    screen: Screen,
    size: Size,
    at: Place,
    /// Where the output of this connection began. What the program asked before gets no answer: it
    /// has one already, or asked while nobody was there.
    begin: Place,
    lost: bool,
    phase: Phase,
    link: Link,
}

#[derive(Default)]
struct Screens {
    states: BTreeMap<Terminal, State>,
    rows: BTreeMap<Terminal, Row>,
    /// Whose row has something, the next one first.
    turns: VecDeque<Terminal>,
}

impl Screens {
    fn run(mut self, jobs: &mpsc::Receiver<(Terminal, Job)>) {
        loop {
            if self.turns.is_empty() {
                match jobs.recv() {
                    Ok((terminal, job)) => self.put(terminal, job),
                    // The server ends.
                    Err(_) => return,
                }
            }
            while let Ok((terminal, job)) = jobs.try_recv() {
                self.put(terminal, job);
            }
            if let Some(terminal) = self.turns.pop_front() {
                self.turn(terminal);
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
                Job::Open(known, link) => self.open(&terminal, known, link),
                Job::Tell(News::Output { at, time, bytes }, room) => {
                    if let Some(state) = self.states.get_mut(&terminal) {
                        let done = state.follow(&terminal, row, (at, time, &bytes), until);
                        if done < bytes.len() {
                            let (at, bytes) = (Place(at.0 + done as u64), bytes[done..].to_vec());
                            let rest = News::Output { at, time, bytes };
                            row.jobs.push_front(Job::Tell(rest, room));
                        }
                    }
                }
                Job::Tell(news, _) => self.hear(&terminal, news),
                Job::Read(reader) => self.read(&terminal, reader),
                Job::Close => {
                    let state = self.states.remove(&terminal);
                    Screens::with(&terminal, || drop(state));
                }
            }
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

    /// The one place where the library does something, so that it can be known for which terminal.
    fn with<R>(_terminal: &Terminal, act: impl FnOnce() -> R) -> R {
        act()
    }

    fn open(&mut self, terminal: &Terminal, known: Option<Known>, link: Link) {
        let known = known.unwrap_or(Known {
            size: first_size(),
            end: Place(0),
        });
        if !self.states.contains_key(terminal) {
            let Ok(screen) = Screens::with(terminal, || blank(known.size)) else {
                // There is no memory. Readers hear that there is no screen.
                return;
            };
            let state = State {
                screen,
                size: known.size,
                at: Place(0),
                begin: Place(0),
                lost: false,
                phase: Phase::Live,
                link: link.clone(),
            };
            self.states.insert(terminal.clone(), state);
        }
        let Some(state) = self.states.get_mut(terminal) else {
            return;
        };
        state.link = link;
        state.begin = known.end;
        state.phase = match std::mem::replace(&mut state.phase, Phase::Live) {
            Phase::CatchesUp(_, readers) => Phase::CatchesUp(known.end, readers),
            Phase::Live => Phase::CatchesUp(known.end, Vec::new()),
        };
        state.go_on(terminal);
    }

    fn hear(&mut self, terminal: &Terminal, news: News) {
        let Some(state) = self.states.get_mut(terminal) else {
            return;
        };
        let after = news.after(state.at);
        match news {
            News::Output { .. } => unreachable!("it goes to `State::follow`"),
            News::State { size, bytes, .. } => {
                let made = Screens::with(terminal, || {
                    let mut screen = blank(size)?;
                    screen.write(&bytes);
                    state.screen = screen;
                    state.size = size;
                    Ok::<_, Error>(())
                });
                // Without one, the old screen goes on, and what was between is missing in it.
                state.lost = made.is_err();
            }
            // It comes again with each connection.
            News::Size(size) if size == state.size => {}
            News::Size(size) => {
                let resized = Screens::with(terminal, || {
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
            News::Cut { .. } => state.lose(terminal),
        }
        state.at = after;
        state.go_on(terminal);
    }

    fn read(&mut self, terminal: &Terminal, reader: Reader) {
        // Without a screen, the reader is dropped, and whoever asked hears that.
        if let Some(state) = self.states.get_mut(terminal) {
            match &mut state.phase {
                Phase::CatchesUp(_, readers) => readers.push(reader),
                Phase::Live => state.show(terminal, reader),
            }
        }
    }
}

fn blank(size: Size) -> Result<Screen, Error> {
    Screen::new(size.cols.get(), size.rows.get())
}

impl State {
    /// Reads output, slice by slice, until `until`. Gives how many bytes are done.
    fn follow(
        &mut self,
        terminal: &Terminal,
        row: &mut Row,
        (at, time, bytes): (Place, Time, &[u8]),
        until: Instant,
    ) -> usize {
        let to_skip = |row: &Row| (row.skip.0.saturating_sub(at.0) as usize).min(bytes.len());
        let first = to_skip(row);
        let mut done = first;
        let begin = sys::busy();
        while done < bytes.len() {
            let slice = &bytes[done..bytes.len().min(done + SLICE)];
            self.write(terminal, Place(at.0 + done as u64), time, slice);
            done += slice.len();
            if Instant::now() >= until {
                break;
            }
        }
        let took = sys::busy().saturating_sub(begin);
        let newest = Place(row.end.0.saturating_sub(NEWEST));
        if row.pace.is_too_much(took, done - first) && newest.0 > at.0 + done as u64 {
            row.skip = newest;
            row.pace.skipped();
            self.lose(terminal);
            done = done.max(to_skip(row));
        }
        self.at = Place(at.0 + done as u64);
        self.go_on(terminal);
        done
    }

    /// The output between two places is missing.
    fn lose(&mut self, terminal: &Terminal) {
        Screens::with(terminal, || self.screen.cancel());
        self.lost = true;
    }

    fn write(&mut self, terminal: &Terminal, at: Place, time: Time, bytes: &[u8]) {
        let old = self.begin.0.saturating_sub(at.0).min(bytes.len() as u64);
        let (old, new) = bytes.split_at(old as usize);
        let answers = Screens::with(terminal, || {
            self.screen.write(old);
            self.screen.write(new)
        });
        self.at = Place(at.0 + bytes.len() as u64);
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

    /// Lets the readers read when it has caught up.
    fn go_on(&mut self, terminal: &Terminal) {
        if let Phase::CatchesUp(until, _) = self.phase
            && self.at >= until
            && let Phase::CatchesUp(_, readers) = std::mem::replace(&mut self.phase, Phase::Live)
        {
            for reader in readers {
                self.show(terminal, reader);
            }
        }
    }

    fn show(&self, terminal: &Terminal, (how, tell): Reader) {
        let shown = Screens::with(terminal, || self.screen.shown(how.before, how.wrapped));
        let capture = shown.map(|shown| Capture {
            shown,
            lost: self.lost,
        });
        // Whoever asked can have stopped waiting.
        let _ = tell.send(capture.map_err(|e| e.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    use super::*;

    const PROGRAM: ProgramId = ProgramId(1);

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
        let engine = Engine::start().unwrap();
        let other = (terminal().0, ProgramId(2));
        for terminal in [terminal(), other.clone()] {
            engine.open(terminal, None, Link::to_nobody().0);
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

    /// No command can change a size yet, so nothing from outside can test this.
    #[test]
    fn a_new_size_is_shown_and_told_only_to_a_program_that_is_there_now() {
        let engine = Engine::start().unwrap();
        let (link, mut said) = Link::to_nobody();
        let asks = b"\x1b[?2048h";
        let known = Known {
            size: first_size(),
            end: Place(asks.len() as u64 + 1),
        };
        engine.open(terminal(), Some(known), link);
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
        let engine = Engine::start().unwrap();
        engine.open(terminal(), None, Link::to_nobody().0);
        engine.tell(terminal(), output(0, b"a\x1b]2;title"), None);
        engine.tell(terminal(), News::Cut { to: Place(100) }, None);
        engine.tell(terminal(), output(100, b"b"), None);
        let Capture { shown, lost } = read(&engine);
        assert_eq!((shown.screen[0].as_str(), lost), ("ab", true));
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
        let mut again = Command::new(std::env::current_exe().unwrap());
        let out = again
            .args(["--exact", name])
            .env("KEA_TEST_PANICS", "1")
            .output();
        assert_eq!(out.unwrap().status.signal(), Some(libc::SIGABRT));
    }
}
