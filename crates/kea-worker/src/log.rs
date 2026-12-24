//! The output of one program, up to a limit, with the places where its size changed and the times
//! when it came. In front of it may stand a state: the server's picture of everything before.
//!
//! The idea of a bounded log with absolute places is from OpenCode (`packages/process-daemon`).

use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::time::Instant;

use kea_protocol::worker::{Place, Size, Time};

use crate::connection::PATIENCE;

/// The most output that is kept, in bytes. In trial 4, 8 MB were the last 9500 lines of a flood,
/// and the terminal engine reads them in about 10 ms. A program only gets there when no server
/// gives a state for it.
pub const LIMIT: usize = 8 << 20;

/// Output in one frame came within this many ms.
const STEP: u64 = 250;
/// A server gets on when it takes so many bytes, or all that it got. Less does not count, or one
/// with a bug could hold a program for ever, byte by byte.
const PROGRESS: u64 = 16 << 10;
/// The most output in one frame.
const FRAME: usize = 64 << 10;

pub struct Log {
    /// The place of the first byte in `bytes`.
    start: Place,
    bytes: VecDeque<u8>,
    /// Each size, from its place on. The first is the one at `start`. Empty without a terminal.
    sizes: VecDeque<(Place, Size)>,
    /// When the output from each place on came. The first is the one at `start`.
    times: VecDeque<(Place, Time)>,
    saved: Option<Saved>,
}

/// A state that the server gave. When its place is before `start`, the output between is lost.
pub struct Saved {
    pub at: Place,
    pub size: Size,
    pub bytes: Vec<u8>,
}

/// How far a server is in the output that it watches.
pub struct Watch {
    pub at: Place,
    /// The size that it knows for the output from `at` on.
    size: Option<Size>,
    window: Option<Window>,
}

/// It is closed while `at` is `bytes` or more after `taken`. Then nothing goes to the server.
struct Window {
    bytes: u64,
    /// The server is done with everything before this place.
    taken: Place,
    /// How far it was when it last got on, see [`PROGRESS`].
    progress: Place,
    /// When the window first closed after that. It can have opened a little since.
    closed: Option<Instant>,
}

impl Watch {
    /// `before`: the watch that this one replaces. A server cannot make a program wait longer by
    /// asking again.
    pub fn new(at: Place, window: Option<NonZeroU64>, before: Option<&Watch>) -> Watch {
        let before = before.and_then(|watch| watch.window.as_ref());
        let before = before.filter(|window| window.closed.is_some());
        let window = window.map(|bytes| Window {
            bytes: bytes.get(),
            taken: at,
            progress: before.map_or(at, |window| window.progress),
            closed: before.and_then(|window| window.closed),
        });
        let size = None;
        Watch { at, size, window }
    }

    /// The server took everything before this place. One that it did not get yet makes no sense.
    pub fn taken(&mut self, place: Place) {
        if let Some(window) = &mut self.window
            && place > window.taken
            && place <= self.at
        {
            window.taken = place;
            let all = place == self.at && place > window.progress;
            if all || place.0 >= window.progress.0 + PROGRESS {
                (window.progress, window.closed) = (place, None);
            }
        }
        self.moved();
    }

    /// Something went to the server, or it took something.
    pub fn moved(&mut self) {
        let is_closed = self.room() == 0;
        if let Some(window) = self.window.as_mut().filter(|_| is_closed) {
            window.closed.get_or_insert_with(Instant::now);
        }
    }

    /// How much may go to the server now.
    fn room(&self) -> u64 {
        let on_way = |window: &Window| self.at.0 - window.taken.0;
        (self.window.as_ref()).map_or(u64::MAX, |w| w.bytes.saturating_sub(on_way(w)))
    }

    /// When the program no longer waits for a server that takes nothing. `None`: the window is
    /// open, and the connection has its own limit.
    pub fn gives_up(&self) -> Option<Instant> {
        let window = self.window.as_ref().filter(|_| self.room() == 0)?;
        window.closed.map(|closed| closed + PATIENCE)
    }
}

/// What a watching server gets next.
pub enum Next<'a> {
    State(&'a Saved),
    Cut {
        from: Place,
        to: Place,
    },
    Size {
        at: Place,
        size: Size,
    },
    Output {
        at: Place,
        time: Time,
        bytes: &'a [u8],
    },
}

/// The last entry that begins at or before `place`.
fn entry<T: Copy>(entries: &VecDeque<(Place, T)>, place: Place) -> Option<T> {
    let after = entries.partition_point(|(at, _)| *at <= place);
    after.checked_sub(1).map(|index| entries[index].1)
}

/// Where the first entry after `place` begins.
fn next_entry<T>(entries: &VecDeque<(Place, T)>, place: Place) -> Option<Place> {
    let after = entries.partition_point(|(at, _)| *at <= place);
    entries.get(after).map(|(at, _)| *at)
}

/// Drops the entries that end at or before `place`.
fn drop_entries<T>(entries: &mut VecDeque<(Place, T)>, place: Place) {
    while entries.get(1).is_some_and(|(at, _)| *at <= place) {
        entries.pop_front();
    }
}

impl Log {
    /// Without a size for a program that has no terminal.
    pub fn new(size: Option<Size>) -> Log {
        Log {
            start: Place(0),
            bytes: VecDeque::new(),
            sizes: size.map(|size| (Place(0), size)).into_iter().collect(),
            times: VecDeque::new(),
            saved: None,
        }
    }

    /// One whose output before this place is gone. Its sizes and output are added again, in their
    /// order, as [`Log::next`] gave them from this place on.
    pub fn from(start: Place) -> Log {
        Log {
            start,
            ..Log::new(None)
        }
    }

    /// Puts back the state that the log had. Only for one that was made by [`Log::from`].
    pub fn restore(&mut self, state: Saved) {
        self.saved = Some(state);
    }

    pub fn start(&self) -> Place {
        self.start
    }

    pub fn saved(&self) -> Option<&Saved> {
        self.saved.as_ref()
    }

    pub fn end(&self) -> Place {
        Place(self.start.0 + self.bytes.len() as u64)
    }

    /// Adds output. Times never go back.
    pub fn push(&mut self, bytes: &[u8], time: Time) {
        // First the room, so that the memory never grows above the limit.
        let excess = (self.bytes.len() + bytes.len()).saturating_sub(LIMIT);
        self.drop_before(Place(self.start.0 + excess as u64));
        if (self.times.back()).is_none_or(|(_, last)| time.0 >= last.0 + STEP) {
            self.times.push_back((self.end(), time));
        }
        let need = self.bytes.len() + bytes.len();
        if need > self.bytes.capacity() {
            // Twice as much, as it would by itself, but not above the limit.
            let more = (need * 2).min(LIMIT) - self.bytes.len();
            self.bytes.reserve_exact(more);
        }
        self.bytes.extend(bytes);
    }

    /// The output from here on is for this size.
    pub fn resize(&mut self, size: Size) {
        let end = self.end();
        // Two sizes at one place: nothing was written for the first.
        self.sizes.pop_back_if(|(at, _)| *at == end);
        self.sizes.push_back((end, size));
    }

    /// The size now. `None`: no terminal.
    pub fn size(&self) -> Option<Size> {
        self.sizes.back().map(|(_, size)| *size)
    }

    /// Keeps a state and drops the output before it. One that is older than the last, or for a
    /// place that is not here, is ignored.
    pub fn save(&mut self, state: Saved) {
        let newer = self.saved.as_ref().is_none_or(|old| old.at <= state.at);
        if newer && (self.start..=self.end()).contains(&state.at) {
            self.drop_before(state.at);
            self.bytes.shrink_to(self.bytes.len() * 2);
            self.saved = Some(state);
        }
    }

    fn drop_before(&mut self, place: Place) {
        let gone = place.0.saturating_sub(self.start.0) as usize;
        self.bytes.drain(..gone.min(self.bytes.len()));
        self.start = self.start.max(place);
        drop_entries(&mut self.sizes, place);
        drop_entries(&mut self.times, place);
    }

    /// What comes next for a server, by the ordered rule of `docs/protocol.md` ("What `watch`
    /// sends"), and moves it on. `None`: it has everything, or its window is closed.
    pub fn next(&self, watch: &mut Watch) -> Option<Next<'_>> {
        let room = watch.room();
        if room == 0 {
            return None;
        }
        let at = watch.at;
        if at < self.start {
            watch.size = None;
            if let Some(saved) = self.saved.as_ref().filter(|saved| saved.at > at) {
                watch.at = saved.at;
                return Some(Next::State(saved));
            }
            watch.at = self.start;
            return Some(Next::Cut {
                from: at,
                to: self.start,
            });
        }
        let size = entry(&self.sizes, at);
        if watch.size != size {
            watch.size = size;
            return size.map(|size| Next::Size { at, size });
        }
        let time = entry(&self.times, at)?;
        // Up to where the size, the time, or the memory goes on somewhere else.
        let ends = [next_entry(&self.sizes, at), next_entry(&self.times, at)];
        let end = ends.into_iter().flatten().fold(self.end(), Place::min);
        let (skip, len) = ((at.0 - self.start.0) as usize, (end.0 - at.0) as usize);
        let (front, back) = self.bytes.as_slices();
        let rest = match skip.checked_sub(front.len()) {
            None => &front[skip..],
            Some(skip) => &back[skip..],
        };
        let most = usize::try_from(room).map_or(FRAME, |room| room.min(FRAME));
        let bytes = &rest[..len.min(rest.len()).min(most)];
        watch.at = Place(at.0 + bytes.len() as u64);
        (!bytes.is_empty()).then_some(Next::Output { at, time, bytes })
    }
}
