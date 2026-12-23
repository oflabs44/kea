//! The screens of all terminals, in a thread of their own, so that a busy one never stops a command.
//!
//! What programs write comes here in the order in which the workers said it. The bytes that wait
//! have a limit for each worker, so a quiet terminal waits only some ms for the noisy ones. Whoever
//! wants to read asks in the same row, so a screen has all output that came before the question.
//!
//! A crash of the library ends the whole server, and the next one reads the same output again. All
//! that can crash goes through [`Screens::with`].

use std::collections::BTreeMap;
use std::io;
use std::sync::mpsc;
use std::thread;

use kea_protocol::state::WorkerId;
use kea_protocol::worker::{Place, ProgramId, Size, Time};
use kea_term::{Error, Screen, Shown, Wrapped};
use tokio::sync::{OwnedSemaphorePermit, oneshot};

use crate::commands::first_size;
use crate::link::{Link, Said};
use crate::sys;

/// The server answers no question that is older, in ms.
const FRESH: u64 = 1000;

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
    Open(Terminal, Option<Known>, Link),
    Tell(Terminal, News, Option<Room>),
    Read(Terminal, Reader),
    Close(Terminal),
}

/// Whether a question from `asked` still gets an answer.
pub fn is_fresh(asked: Time, now: Time) -> bool {
    now.0 <= asked.0 + FRESH
}

/// Gives jobs to the thread. Nothing here waits.
pub struct Engine(mpsc::Sender<Job>);

impl Engine {
    pub fn start() -> io::Result<Engine> {
        let (give, jobs) = mpsc::channel();
        thread::Builder::new()
            .name("screens".to_owned())
            .spawn(move || Screens::default().run(&jobs))?;
        Ok(Engine(give))
    }

    fn give(&self, job: Job) {
        // The thread ends only when it panics. Then every read says so.
        let _ = self.0.send(job);
    }

    /// Makes a screen, or goes on with the one that is there, after a new connection.
    pub fn open(&self, terminal: Terminal, known: Option<Known>, link: Link) {
        self.give(Job::Open(terminal, known, link));
    }

    pub fn tell(&self, terminal: Terminal, news: News, room: Option<Room>) {
        self.give(Job::Tell(terminal, news, room));
    }

    pub fn close(&self, terminal: Terminal) {
        self.give(Job::Close(terminal));
    }

    /// Waits until the screen has all output that the worker had when the connection began. It can
    /// be dropped at any time. An error is for a person.
    pub async fn read(&self, terminal: Terminal, how: How) -> Result<Capture, String> {
        let (tell, read) = oneshot::channel();
        self.give(Job::Read(terminal, (how, tell)));
        let gone = || Err("the server has no screen of this terminal".to_owned());
        read.await.unwrap_or_else(|_| gone())
    }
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
struct Screens(BTreeMap<Terminal, State>);

impl Screens {
    fn run(mut self, jobs: &mpsc::Receiver<Job>) {
        while let Ok(job) = jobs.recv() {
            match job {
                Job::Open(terminal, known, link) => self.open(terminal, known, link),
                // The room is free again when this is done.
                Job::Tell(terminal, news, _room) => self.hear(&terminal, news),
                Job::Read(terminal, reader) => self.read(&terminal, reader),
                Job::Close(terminal) => {
                    let state = self.0.remove(&terminal);
                    Screens::with(&terminal, || drop(state));
                }
            }
        }
    }

    /// The one place where the library does something, so that it can be known for which terminal.
    fn with<R>(_terminal: &Terminal, act: impl FnOnce() -> R) -> R {
        act()
    }

    fn open(&mut self, terminal: Terminal, known: Option<Known>, link: Link) {
        let known = known.unwrap_or(Known {
            size: first_size(),
            end: Place(0),
        });
        if !self.0.contains_key(&terminal) {
            let Ok(screen) = Screens::with(&terminal, || blank(known.size)) else {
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
            self.0.insert(terminal.clone(), state);
        }
        let Some(state) = self.0.get_mut(&terminal) else {
            return;
        };
        state.link = link;
        state.begin = known.end;
        state.phase = match std::mem::replace(&mut state.phase, Phase::Live) {
            Phase::CatchesUp(_, readers) => Phase::CatchesUp(known.end, readers),
            Phase::Live => Phase::CatchesUp(known.end, Vec::new()),
        };
        state.go_on(&terminal);
    }

    fn hear(&mut self, terminal: &Terminal, news: News) {
        let Some(state) = self.0.get_mut(terminal) else {
            return;
        };
        let after = news.after(state.at);
        match news {
            News::Output { at, time, bytes } => state.write(terminal, at, time, &bytes),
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
            News::Cut { .. } => {
                Screens::with(terminal, || state.screen.cancel());
                state.lost = true;
            }
        }
        state.at = after;
        state.go_on(terminal);
    }

    fn read(&mut self, terminal: &Terminal, reader: Reader) {
        // Without a screen, the reader is dropped, and whoever asked hears that.
        if let Some(state) = self.0.get_mut(terminal) {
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

    /// Answers what the program asked at that time, or tells it something.
    fn say(&mut self, terminal: &Terminal, bytes: Vec<u8>, asked: Time) {
        if bytes.is_empty() || !is_fresh(asked, sys::now()) {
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
