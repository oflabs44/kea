//! The search behind the picker: rows from a source, for a window or for a command.
//!
//! Each open picker has a thread of its own, which nobody waits for. It lists the files once, and then
//! answers the last query. A new text stops the search before it, and dropping the [`Pick`] stops all.
//! `docs/decisions/11-the-picker.md` says why it is so.

pub mod changed;
pub mod folders;
pub mod given;
mod names;
pub mod preview;
mod text;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use kea_protocol::client::{PICK_TEXT, PickRow, PickState, Picked, Query};
use kea_protocol::rpc::Reason;
use kea_protocol::text::Text;
use tokio::runtime::Handle;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use crate::hears::HEARS;
use crate::model::{Refusal, refuse};
use crate::questions::Asks;
use crate::sys;
use given::{Given, Loaded};
use names::{File, Folder};

/// So many pickers can be open at once in one server. Each has a list of files, and its threads.
pub const MOST_OPEN: usize = 32;

/// The list of files stops after this time, and so does each search for a text. What they found counts.
const TIME: Duration = Duration::from_secs(10);

/// A window sees the first rows of a long list after this time, then after twice as long, and so on.
const FIRST_LOOK: Duration = Duration::from_millis(10);

/// The threads of one search: all open pickers share half of the cores, so that the terminals have the
/// others, and many searches at once do not take the memory of many threads each.
fn threads(places: &Semaphore) -> usize {
    let cores = thread::available_parallelism().map_or(2, |cores| cores.get());
    let open = MOST_OPEN - places.available_permits();
    ((cores / 2).min(12) / open.max(1)).max(1)
}

/// Where rows come from. A new source is a new line here, and what makes its rows.
pub enum Source {
    /// All rows are there at the start, and each query picks some by their letters.
    Files,
    /// Each query is a new search in the files.
    Text,
    /// The rows that a program gave with its question. They stay in its order.
    Question(Arc<Asks>),
    /// Neovim or Git has them, and gives them after a moment.
    Given(Arc<Given>),
}

pub struct Wanted {
    pub source: Source,
    pub folders: Vec<Text>,
    /// Folders in them that the client does not hear of.
    pub hidden: Vec<PathBuf>,
    /// These come first.
    pub open_files: Vec<Text>,
    /// Also hidden and ignored files.
    pub all: bool,
    /// The most rows of one answer, and about the most bytes.
    pub rows: u64,
    pub bytes: usize,
}

/// A picker that is open. It closes when this is dropped.
pub struct Pick(Arc<Desk>);

/// Where the thread of a picker and its client meet.
struct Desk {
    now: Mutex<Now>,
    /// Something of `now` is new for the thread.
    changed: Condvar,
    /// Counts the texts that were asked for, and is [`CLOSED`] at the end. A search looks at it all the time.
    turn: AtomicU64,
    /// The rows that the client did not take yet. A newer answer takes their place.
    answer: Mutex<Option<Picked>>,
    /// The client has an answer to take.
    wake: Arc<Notify>,
    /// Of all pickers of the server.
    places: Arc<Semaphore>,
}

const CLOSED: u64 = u64::MAX;

struct Now {
    asked: Asked,
    listing: Listing,
    /// Counts what [`Given`] was asked for. The rows of an older one are of no use.
    load: u64,
    given: Option<Loaded>,
}

enum Asked {
    Nothing,
    Query(Query),
    Closed,
}

/// How far the list of files is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Listing {
    Runs,
    Done,
    /// It stopped at a limit.
    Cut,
}

/// Says to a search when to stop.
struct Stop<'a> {
    desk: &'a Desk,
    turn: u64,
    until: Instant,
}

impl Stop<'_> {
    fn threads(&self) -> usize {
        threads(&self.desk.places)
    }

    /// Nobody wants the result any more.
    fn is_old(&self) -> bool {
        self.desk.turn.load(SeqCst) != self.turn
    }

    fn is_now(&self) -> bool {
        self.is_old() || Instant::now() >= self.until
    }
}

impl Pick {
    pub fn open(
        wanted: Wanted,
        places: &Arc<Semaphore>,
        wake: Arc<Notify>,
    ) -> Result<Pick, Refusal> {
        if wanted.folders.is_empty() && matches!(wanted.source, Source::Files | Source::Text) {
            return refuse(Reason::Folder, "the project has no folder to search in");
        }
        let Ok(place) = places.clone().try_acquire_owned() else {
            let why = format!("{MOST_OPEN} searches are open already. Try again soon");
            return refuse(Reason::NoRoom, why);
        };
        let desk = Arc::new(Desk {
            now: Mutex::new(Now {
                asked: Asked::Nothing,
                listing: Listing::Runs,
                load: 0,
                given: None,
            }),
            changed: Condvar::new(),
            turn: AtomicU64::new(0),
            answer: Mutex::new(None),
            wake,
            places: places.clone(),
        });
        let (own, runtime) = (desk.clone(), Handle::current());
        let thread = thread::Builder::new().name("pick".to_owned());
        let started = thread.spawn(move || work(&own, &wanted, &runtime, place));
        match started {
            Ok(_) => Ok(Pick(desk)),
            Err(e) => refuse(Reason::System, format!("cannot start a search: {e}")),
        }
    }

    pub fn ask(&self, mut query: Query) {
        query
            .text
            .truncate(query.text.floor_char_boundary(PICK_TEXT));
        let mut now = lock(&self.0.now);
        let is_same = matches!(&now.asked, Asked::Query(before) if before.text == query.text);
        if !is_same {
            self.0.turn.fetch_add(1, SeqCst);
        }
        now.asked = Asked::Query(query);
        self.0.changed.notify_all();
    }

    /// The last answer, once.
    pub fn take(&self) -> Option<Picked> {
        lock(&self.0.answer).take()
    }
}

impl Drop for Pick {
    fn drop(&mut self) {
        lock(&self.0.now).asked = Asked::Closed;
        self.0.turn.store(CLOSED, SeqCst);
        self.0.changed.notify_all();
    }
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The thread of a picker. `_place` is given back when really nothing of it runs any more.
fn work(desk: &Arc<Desk>, wanted: &Wanted, runtime: &Handle, _place: OwnedSemaphorePermit) {
    sys::be_nice();
    if catch_unwind(AssertUnwindSafe(|| match &wanted.source {
        Source::Question(asks) => {
            lock(&desk.now).listing = Listing::Done;
            search_rows(desk, wanted, &asks.rows, None);
        }
        Source::Given(given) => search_rows(desk, wanted, &[], Some((given, runtime))),
        Source::Files | Source::Text => search(desk, wanted),
    }))
    .is_err()
    {
        let number = match &lock(&desk.now).asked {
            Asked::Query(query) => query.number,
            Asked::Nothing | Asked::Closed => return,
        };
        desk.answer(Picked {
            number,
            state: PickState::Failed,
            total: 0,
            rows: Vec::new(),
            missing: Vec::new(),
            says: None,
        });
    }
    sys::give_memory_back();
}

fn search(desk: &Desk, wanted: &Wanted) {
    let (folders, missing) = Folder::find(&wanted.folders);
    let show = Show {
        desk,
        wanted,
        missing,
        says: None,
    };
    let found = Mutex::new(Vec::new());
    thread::scope(|scope| {
        scope.spawn(|| {
            sys::be_nice();
            let until = Instant::now() + TIME;
            let stops = || desk.turn.load(SeqCst) == CLOSED || Instant::now() >= until;
            let threads = threads(&desk.places);
            let list = || names::list(&folders, &wanted.hidden, wanted.all, threads, stops, &found);
            let listing = catch_unwind(AssertUnwindSafe(list)).unwrap_or(Listing::Cut);
            lock(&desk.now).listing = listing;
            desk.changed.notify_all();
        });
        let mut list = names::List::new(&folders, &wanted.open_files);
        let mut answered = None;
        let mut look = FIRST_LOOK;
        // The last text, with what it found.
        let mut last: Option<(u64, Found)> = None;
        while let Some((query, turn, listing)) = desk.next(answered.as_ref(), look) {
            if listing == Listing::Runs && answered.is_some() {
                look *= 2;
            }
            let is_new = list.add(std::mem::take(&mut *lock(&found)));
            let same = last.take().filter(|(before, _)| *before == turn && !is_new);
            let stop = Stop {
                desk,
                turn,
                until: Instant::now() + TIME,
            };
            let made = match (same, &wanted.source) {
                (Some((_, found)), _) => Some(found),
                // It needs the order of the whole list.
                (None, Source::Text) if listing == Listing::Runs => {
                    Some(Found::Lines(text::Lines::default()))
                }
                (None, Source::Text) => text::search(&list.files, &query.text, &stop, |lines| {
                    show.lines(turn, PickState::Runs, &list.files, lines);
                })
                .map(Found::Lines),
                (None, _) => {
                    let own = names::Own::of(&query.text);
                    names::search(&list.files, &query.text, own, &stop).map(Found::Names)
                }
            };
            // Without it, a newer query waits already.
            if let Some(made) = made {
                match &made {
                    Found::Names(names) => {
                        show.names(turn, state(listing), &list.files, &query.text, names);
                    }
                    Found::Lines(lines) => {
                        let state = match state(listing) {
                            PickState::Done if lines.is_cut => PickState::Cut,
                            state => state,
                        };
                        show.lines(turn, state, &list.files, lines);
                    }
                }
                // An empty answer from before the list was there is no result.
                let is_early = matches!(wanted.source, Source::Text) && listing == Listing::Runs;
                last = (!is_early).then_some((turn, made));
            }
            answered = Some((query, listing));
        }
    });
}

/// The same for rows that come all at once. `given`: who has them, when they are not `here`.
fn search_rows(
    desk: &Arc<Desk>,
    wanted: &Wanted,
    here: &[PickRow],
    given: Option<(&Arc<Given>, &Handle)>,
) {
    let mut show = Show {
        desk,
        wanted,
        missing: Vec::new(),
        says: None,
    };
    let mut loaded = Loaded::default();
    // What is matched of each row.
    let mut names: Vec<_> = here.iter().map(|row| row.text.clone()).collect();
    // What was asked for. Without it, nobody waits for the answer any more.
    let mut asked: Option<(String, JoinSet<()>)> = None;
    let mut answered = None;
    let mut look = FIRST_LOOK;
    let mut last: Option<(u64, Vec<frizbee::Match>)> = None;
    while let Some((query, turn, mut listing)) = desk.next(answered.as_ref(), look) {
        if let Some((given, runtime)) = given {
            let is_old = |(text, _): &(String, _)| given.asks_each() && *text != query.text;
            if asked.as_ref().is_none_or(is_old) {
                let mut task = JoinSet::new();
                let rows = given.clone().rows(query.text.clone(), desk.loads());
                let rows = HEARS.scope(given.hears.clone(), rows);
                task.spawn_on(rows, runtime);
                asked = Some((query.text.clone(), task));
                (loaded, last, look) = (Loaded::default(), None, FIRST_LOOK);
                names.clear();
                listing = Listing::Runs;
            }
            if let Some(new) = lock(&desk.now).given.take() {
                names = new.rows.iter().map(|row| given.matched(row)).collect();
                (loaded, last) = (new, None);
            }
            show.says = loaded.says.clone();
        }
        if listing == Listing::Runs && answered.is_some() {
            look *= 2;
        }
        let rows = if given.is_some() { &loaded.rows } else { here };
        let stop = Stop {
            desk,
            turn,
            until: Instant::now() + TIME,
        };
        let same = last.take().filter(|(before, _)| *before == turn);
        let found = match same {
            Some((_, found)) => Some(found),
            None => names::search(&names, &query.text, None, &stop),
        };
        if let Some(found) = found {
            let mut marks = names::Marks::of(&query.text);
            show.rows(turn, state(listing), found.len(), &found, |found| {
                let at = found.index as usize;
                let row = &rows[at];
                let mut marks = marks.in_name(&names[at]);
                // Those in its file are not in its text.
                let end = row.text.chars().count() as u32;
                marks.retain(|(_, to)| *to <= end);
                PickRow {
                    marks,
                    value: None,
                    preview: None,
                    ..row.clone()
                }
            });
            last = Some((turn, found));
        }
        answered = Some((query, listing));
    }
}

enum Found {
    Names(Vec<frizbee::Match>),
    Lines(text::Lines),
}

fn state(listing: Listing) -> PickState {
    match listing {
        Listing::Runs => PickState::Runs,
        Listing::Done => PickState::Done,
        Listing::Cut => PickState::Cut,
    }
}

impl Desk {
    /// Waits for something to do: a query that has no answer yet, or files for the one that has. `None`: the
    /// picker is closed.
    fn next(
        &self,
        answered: Option<&(Query, Listing)>,
        look: Duration,
    ) -> Option<(Query, u64, Listing)> {
        let until = Instant::now() + look;
        let mut now = lock(&self.now);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let waits = match (&now.asked, now.listing) {
                (Asked::Closed, _) => return None,
                (Asked::Nothing, _) => None,
                (Asked::Query(query), listing) => {
                    let has_answer =
                        answered.is_some_and(|(before, was)| before == query && (*was == listing));
                    match listing {
                        Listing::Runs if has_answer && !left.is_zero() => Some(left),
                        Listing::Done | Listing::Cut if has_answer => None,
                        _ => return Some((query.clone(), self.turn.load(SeqCst), listing)),
                    }
                }
            };
            now = match waits {
                Some(left) => {
                    let woken = self.changed.wait_timeout(now, left);
                    woken.unwrap_or_else(PoisonError::into_inner).0
                }
                None => (self.changed.wait(now)).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    /// Where the rows go that somebody is asked for now. Those that were asked for before are too late.
    fn loads(self: &Arc<Self>) -> impl Fn(Loaded, Listing) + Send + Sync + 'static {
        let mut now = lock(&self.now);
        now.load += 1;
        now.listing = Listing::Runs;
        now.given = None;
        let (desk, number) = (self.clone(), now.load);
        move |loaded, listing| {
            let mut now = lock(&desk.now);
            if now.load == number {
                (now.given, now.listing) = (Some(loaded), listing);
                desk.changed.notify_all();
            }
        }
    }

    fn answer(&self, picked: Picked) {
        *lock(&self.answer) = Some(picked);
        self.wake.notify_one();
    }
}

/// Makes the rows that the client shows.
struct Show<'a> {
    desk: &'a Desk,
    wanted: &'a Wanted,
    missing: Vec<Text>,
    says: Option<String>,
}

impl Show<'_> {
    fn names(
        &self,
        turn: u64,
        state: PickState,
        files: &[File],
        text: &str,
        found: &[frizbee::Match],
    ) {
        let mut marks = names::Marks::of(text);
        self.rows(turn, state, found.len(), found, |found| {
            let file = &files[found.index as usize];
            PickRow {
                text: file.name.clone(),
                marks: marks.in_name(&file.name),
                file: Some(file.path()),
                ..PickRow::default()
            }
        });
    }

    fn lines(&self, turn: u64, state: PickState, files: &[File], found: &text::Lines) {
        self.rows(turn, state, found.total, found.iter(), |(file, line)| {
            let file = &files[file];
            PickRow {
                text: line.text.clone(),
                marks: line.marks.clone(),
                detail: Some(file.name.clone()),
                file: Some(file.path()),
                line: Some(line.line),
                column: Some(line.column),
                ..PickRow::default()
            }
        });
    }

    /// The window can have scrolled since the search began, so this asks again what it shows.
    fn rows<T>(
        &self,
        turn: u64,
        state: PickState,
        total: usize,
        found: impl IntoIterator<Item = T>,
        row: impl FnMut(T) -> PickRow,
    ) {
        let (number, first, rows) = match &lock(&self.desk.now).asked {
            Asked::Query(query) if self.desk.turn.load(SeqCst) == turn => {
                (query.number, query.first, query.rows)
            }
            _ => return,
        };
        let mut left = self.wanted.bytes;
        let first = usize::try_from(first).unwrap_or(usize::MAX);
        let rows = (found.into_iter().skip(first))
            .take(rows.min(self.wanted.rows) as usize)
            .map(row)
            .map_while(|row| {
                left = left.checked_sub(size(&row))?;
                Some(row)
            })
            .collect();
        self.desk.answer(Picked {
            number,
            state,
            total: total as u64,
            rows,
            missing: self.missing.clone(),
            says: self.says.clone(),
        });
    }
}

/// About the most bytes that a row takes in a message.
fn size(row: &PickRow) -> usize {
    let file = match &row.file {
        None => 0,
        Some(Text::Utf8(file)) => file.len() * 2,
        // Numbers.
        Some(Text::Bytes(file)) => file.len() * 4,
    };
    let detail = row.detail.as_ref().map_or(0, String::len);
    150 + file + (row.text.len() + detail) * 2 + row.marks.len() * 12
}

/// A text that is safe to show, with as many characters as before. One that a terminal would obey, or that
/// turns or hides others, becomes a sign for something unknown.
pub fn harmless(text: &str) -> String {
    let safe = |c: char| match c {
        '\t' => ' ',
        c if c.is_control() || turns_or_hides(c) => char::REPLACEMENT_CHARACTER,
        c => c,
    };
    text.chars().map(safe).collect()
}

/// The Unicode characters for the direction of text, those without a width, and the two that end a
/// line. They also join some emoji and some letters, which then come apart. That is better than
/// a name that looks like another one.
pub fn turns_or_hides(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}'
    )
}

/// Characters that come one after the other are one mark. `at` counts from 0, and never goes back.
fn join(marks: &mut Vec<(u32, u32)>, at: u32) {
    match marks.last_mut() {
        Some((_, end)) if *end == at => *end += 1,
        _ => marks.push((at, at + 1)),
    }
}

pub fn path(text: &Text) -> PathBuf {
    PathBuf::from(std::ffi::OsString::from(text.clone()))
}
