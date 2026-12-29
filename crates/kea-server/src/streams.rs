//! What clients show: terminals here, and editors in [`crate::nvim`], which gives its bytes to the same
//! kind of stream. A stream has what one client gets of one pane: a picture of its screen, and then
//! its output, as far as the client takes it.
//!
//! Nothing here waits. The task of a worker gives the output to each stream before the engine gets
//! it. The connection of a client takes from its streams what the window of each allows. A stream
//! whose client is too slow drops what waits, and begins again with a new picture. So its memory has
//! a limit, and it stops neither the program nor another client.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kea_protocol::client::{Event, PaneName, StreamId, TELL_AFTER, WINDOW, encode_output};
use kea_protocol::frame::TooLong;
use kea_protocol::rpc::Reason;
use kea_protocol::worker::{Exit, Place, Size};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::editor::Shows;
use crate::engine::Terminal;
use crate::model::Refusal;

/// The most output that waits for one client, in bytes. More of it would be old when it comes.
const MOST: usize = 256 << 10;
/// The most output in one frame, so that an answer or the output of another terminal never waits
/// long behind it.
const PIECE: usize = 16 << 10;
/// The shortest time between two pictures for one client. More often, no person sees it.
const SELDOM: Duration = Duration::from_millis(50);

/// What a client gets next, in this order.
enum Item {
    /// A new screen begins.
    Screen {
        size: Size,
        lost: bool,
        bytes: u64,
    },
    /// A piece of the picture of that screen.
    Picture(Vec<u8>),
    Output {
        at: Place,
        bytes: Vec<u8>,
    },
    Size(Size),
    Ended(Exit),
}

impl Item {
    /// Where output ends.
    fn end(&self) -> Option<Place> {
        match self {
            Item::Output { at, bytes } => Some(Place(at.0 + bytes.len() as u64)),
            Item::Screen { .. } | Item::Picture(_) | Item::Size(_) | Item::Ended(_) => None,
        }
    }

    /// About how much memory it takes. A picture does not count: there is only one.
    fn room(&self) -> usize {
        const ITSELF: usize = 64;
        ITSELF
            + match self {
                Item::Output { bytes, .. } => bytes.len(),
                Item::Screen { .. } | Item::Picture(_) | Item::Size(_) | Item::Ended(_) => 0,
            }
    }
}

/// What waits for the client.
#[derive(Default)]
struct Kept {
    items: VecDeque<Item>,
    room: usize,
}

impl Kept {
    fn pop(&mut self) -> Option<Item> {
        let item = self.items.pop_front()?;
        self.room -= item.room();
        Some(item)
    }

    fn push_front(&mut self, item: Item) {
        self.room += item.room();
        self.items.push_front(item);
    }

    /// The end of the last output in it.
    fn end(&self) -> Option<Place> {
        self.items.iter().rev().find_map(Item::end)
    }

    fn push(&mut self, item: Item) {
        if let Item::Output { at, bytes } = &item {
            // Many small ones would take far more memory than their bytes.
            if let Some(Item::Output {
                at: begin,
                bytes: before,
            }) = self.items.back_mut()
                && begin.0 + before.len() as u64 == at.0
                && before.len() + bytes.len() <= PIECE
            {
                self.room += bytes.len();
                return before.extend(bytes);
            }
        }
        self.room += item.room();
        self.items.push_back(item);
    }

    /// Leaves out what is in a picture of this place.
    fn after(self, place: Place) -> Kept {
        let mut kept = Kept::default();
        for item in self.items {
            match item {
                Item::Output { at, mut bytes } => {
                    let old = place.0.saturating_sub(at.0).min(bytes.len() as u64) as usize;
                    if old > 0 {
                        // The sizes before it are in the picture too.
                        kept.retain(|item| matches!(item, Item::Ended(_)));
                    }
                    if old < bytes.len() {
                        bytes.drain(..old);
                        let at = Place(at.0 + old as u64);
                        kept.push(Item::Output { at, bytes });
                    }
                }
                item => kept.push(item),
            }
        }
        kept
    }

    fn retain(&mut self, stays: impl Fn(&Item) -> bool) {
        self.items.retain(stays);
        self.room = self.items.iter().map(Item::room).sum();
    }

    /// Drops the output. A picture that began still goes out whole, or a slow client would never see
    /// one. Gives how the program ended, if that was still to tell.
    fn drop_output(&mut self) -> Option<Exit> {
        let ended = self.items.iter().find_map(|item| match item {
            Item::Ended(exit) => Some(*exit),
            Item::Screen { .. } | Item::Picture(_) | Item::Output { .. } | Item::Size(_) => None,
        });
        self.retain(|item| matches!(item, Item::Screen { .. } | Item::Picture(_)));
        ended
    }
}

/// Where a client is.
///
/// `Waits` → `Follows` (the picture came) → `Behind` (too much waits, or some output is missing) →
/// `Waits` (the client took nearly all). Each of them → `Ends` → `Over`.
enum View {
    /// The engine makes a picture, which must have the output until `seen`. What comes after that is
    /// kept.
    Waits {
        seen: Place,
        kept: Kept,
    },
    /// It gets the output as it comes.
    Follows(Kept),
    /// It gets only the rest of the picture before. The next one must have the output until `seen`.
    Behind {
        rest: Kept,
        seen: Place,
        ended: Option<Exit>,
    },
    /// It gets what is left, and then why nothing more comes.
    Ends(Kept, Refusal),
    Over,
}

struct Inner {
    view: View,
    /// The size of the client. `None`: it only looks.
    size: Option<Size>,
    /// The last size that it was told, or will be.
    told: Option<Size>,
    /// How many pictures it got, or will get.
    pictures: u64,
    /// All bytes of output that went to it, and those that it took.
    sent: u64,
    taken: u64,
    /// All bytes of input that came from it, those that the worker got, and those that the client
    /// knows of.
    typed: u64,
    passed: u64,
    passed_told: u64,
    /// The bytes that did not reach the program, by reason, and that the client does not know of.
    dropped: Vec<(Reason, u64)>,
    /// What has nothing to do with the order of the output, such as a copied text.
    beside: VecDeque<Event>,
    /// Not before this moment comes the next picture.
    rests: Instant,
    /// Why the stream is over, once the client is told.
    over: Option<Reason>,
}

impl Inner {
    fn tells_passed(&mut self, stream: StreamId) -> Next {
        self.passed_told = self.passed;
        let bytes = self.passed;
        Next::Frame(Event::Taken { stream, bytes }.encode())
    }
}

/// What a stream shows.
pub enum Source {
    Terminal(Terminal),
    Editor(Shows),
}

pub struct Stream {
    pub id: StreamId,
    pub source: Source,
    /// As the client asked for it.
    pub pane: PaneName,
    inner: Mutex<Inner>,
    /// Wakes the connection of the client.
    wake: Arc<Notify>,
}

/// What the connection does next with a stream.
pub enum Next {
    Frame(Result<Vec<u8>, TooLong>),
    /// It needs a picture that has the output until this place.
    Picture(Place),
    /// There is nothing until something wakes the connection, or until this moment.
    Nothing(Option<Instant>),
    /// Nothing comes any more, for this reason.
    Over(Option<Reason>),
}

impl Stream {
    pub fn new(
        id: StreamId,
        source: Source,
        pane: PaneName,
        size: Option<Size>,
        wake: Arc<Notify>,
    ) -> Stream {
        let inner = Inner {
            view: View::Over,
            size,
            told: None,
            pictures: 0,
            sent: 0,
            taken: 0,
            typed: 0,
            passed: 0,
            passed_told: 0,
            dropped: Vec::new(),
            beside: VecDeque::new(),
            rests: Instant::now(),
            over: None,
        };
        Stream {
            id,
            source,
            pane,
            inner: Mutex::new(inner),
            wake,
        }
    }

    /// Whether one client has both, such as a person with two panes.
    pub fn is_same_client(&self, other: &Stream) -> bool {
        Arc::ptr_eq(&self.wake, &other.wake)
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // ---- From the connection ----

    pub fn next(&self) -> Next {
        let stream = self.id;
        let inner = &mut *self.inner();
        // News about its input need not wait for output.
        if let Some((reason, bytes)) = inner.dropped.pop() {
            let dropped = Event::InputDropped {
                stream,
                bytes,
                reason,
            };
            return Next::Frame(dropped.encode());
        }
        if let Some(event) = inner.beside.pop_front() {
            return Next::Frame(event.encode());
        }
        if inner.passed - inner.passed_told >= TELL_AFTER {
            return inner.tells_passed(stream);
        }
        let on_way = inner.sent - inner.taken;
        let kept = match &mut inner.view {
            View::Over => return Next::Over(inner.over),
            View::Waits { .. } => return Next::Nothing(None),
            View::Behind { rest, seen, ended } if rest.items.is_empty() => {
                if on_way > TELL_AFTER {
                    return Next::Nothing(None);
                }
                if Instant::now() < inner.rests {
                    return Next::Nothing(Some(inner.rests));
                }
                let mut kept = Kept::default();
                if let Some(exit) = ended.take() {
                    kept.push(Item::Ended(exit));
                }
                let seen = *seen;
                inner.view = View::Waits { seen, kept };
                return Next::Picture(seen);
            }
            View::Ends(kept, _) if kept.items.is_empty() => {
                let View::Ends(_, refusal) = std::mem::replace(&mut inner.view, View::Over) else {
                    return Next::Over(None);
                };
                let Refusal { reason, why, .. } = refusal;
                inner.over = Some(reason);
                return Next::Frame(
                    Event::Over {
                        stream,
                        reason,
                        why,
                    }
                    .encode(),
                );
            }
            View::Follows(kept) | View::Behind { rest: kept, .. } | View::Ends(kept, _) => kept,
        };
        let Some(item) = kept.pop() else {
            // Also a few keys, when nothing else goes out. Else a client that loses the connection must
            // think that they are lost too.
            if inner.passed > inner.passed_told {
                return inner.tells_passed(stream);
            }
            return Next::Nothing(None);
        };
        let (bytes, at) = match item {
            Item::Screen { size, lost, bytes } => {
                let screen = Event::Screen {
                    stream,
                    size,
                    bytes,
                    lost,
                };
                return Next::Frame(screen.encode());
            }
            Item::Size(size) => return Next::Frame(Event::Size { stream, size }.encode()),
            Item::Ended(exit) => return Next::Frame(Event::Ended { stream, exit }.encode()),
            Item::Picture(bytes) => (bytes, None),
            Item::Output { at, bytes } => (bytes, Some(at)),
        };
        let len = bytes.len().min(PIECE).min((WINDOW - on_way) as usize);
        let frame = (len > 0).then(|| encode_output(stream, &bytes[..len]));
        if len < bytes.len() {
            let mut bytes = bytes;
            let rest = bytes.split_off(len);
            kept.push_front(match at {
                Some(at) => Item::Output {
                    at: Place(at.0 + len as u64),
                    bytes: rest,
                },
                None => Item::Picture(rest),
            });
        }
        inner.sent += len as u64;
        frame.map_or(Next::Nothing(None), Next::Frame)
    }

    /// The client took all output until here.
    pub fn taken(&self, bytes: u64) {
        let mut inner = self.inner();
        inner.taken = bytes.clamp(inner.taken, inner.sent);
    }

    /// `false`: the client sent more than its window allows, so the stream ends.
    pub fn types(&self, bytes: usize) -> bool {
        let mut inner = self.inner();
        inner.typed += bytes as u64;
        let fits = inner.typed - inner.passed <= WINDOW;
        if !fits {
            let why = "the client sent more input than the window allows";
            inner.end(Refusal::new(Reason::InvalidRequest, why));
        }
        fits
    }

    // ---- From the worker ----

    /// Input is with the worker, or it is lost and `dropped` says why.
    pub fn passed(&self, bytes: usize, dropped: Option<Reason>) {
        let bytes = bytes as u64;
        self.inner().passed += bytes;
        match dropped {
            Some(reason) => self.dropped(bytes, reason),
            None => self.wake.notify_one(),
        }
    }

    /// The program did not get some input.
    fn dropped(&self, bytes: u64, reason: Reason) {
        let mut inner = self.inner();
        match inner.dropped.iter_mut().find(|(known, _)| *known == reason) {
            Some((_, before)) => *before += bytes,
            None => inner.dropped.push((reason, bytes)),
        }
        drop(inner);
        self.wake.notify_one();
    }

    /// Output that begins at `at`.
    pub fn output(&self, at: Place, bytes: Vec<u8>) {
        self.hear(Item::Output { at, bytes });
    }

    /// Something for the client beside the output. Of two that it did not take yet and that are for the
    /// same, only the last one counts.
    pub fn say(&self, event: Event) {
        // JSON can make a text six times as long. One that has no place in a frame would end the whole
        // connection.
        if event.encode().is_err() {
            return;
        }
        let mut inner = self.inner();
        if let Event::Copied { register, .. } = &event {
            let is_older = |said: &Event| matches!(said, Event::Copied { register: other, .. } if other == register);
            inner.beside.retain(|said| !is_older(said));
        }
        inner.beside.push_back(event);
        drop(inner);
        self.wake.notify_one();
    }

    /// It begins, with a picture that has all until `seen`.
    pub fn begin(&self, seen: Place, ended: Option<Exit>) {
        let rest = Kept::default();
        self.inner().view = View::Behind { rest, seen, ended };
        self.wake.notify_one();
    }

    fn hear(&self, item: Item) {
        let mut inner = self.inner();
        if let Item::Size(size) = item {
            if inner.told == Some(size) {
                return;
            }
            inner.told = Some(size);
        }
        let end = item.end();
        match &mut inner.view {
            View::Waits { kept, .. } | View::Follows(kept) => {
                kept.push(item);
                if kept.room <= MOST {
                    drop(inner);
                    return self.wake.notify_one();
                }
                inner.fall_behind(end.unwrap_or(Place(0)));
            }
            View::Behind { seen, ended, .. } => {
                *seen = end.unwrap_or(*seen);
                if let Item::Ended(exit) = item {
                    *ended = Some(exit);
                }
            }
            View::Ends(..) | View::Over => return,
        }
        drop(inner);
        self.wake.notify_one();
    }

    pub fn end(&self, refusal: Refusal) {
        self.inner().end(refusal);
        self.wake.notify_one();
    }

    pub fn miss(&self, until: Place) {
        self.inner().fall_behind(until);
        self.wake.notify_one();
    }

    // ---- From the engine ----

    /// The picture that this waits for, with all output until `at`. Gives its number, when the client gets it.
    pub fn pictured(&self, at: Place, size: Size, lost: bool, picture: &[u8]) -> Option<u64> {
        let mut inner = self.inner();
        let mut number = None;
        // One that it asked for before it fell behind again can be too old.
        if let View::Waits { seen, kept } = &mut inner.view
            && at >= *seen
        {
            let mut kept = std::mem::take(kept).after(at);
            if matches!(kept.items.front(), Some(Item::Size(first)) if *first == size) {
                kept.pop();
            }
            let bytes = picture.len() as u64;
            // In pieces, so that nothing copies the rest of a large one again for each frame.
            for piece in picture.chunks(PIECE).rev() {
                kept.push_front(Item::Picture(piece.to_vec()));
            }
            kept.push_front(Item::Screen { size, lost, bytes });
            let last = kept.items.iter().rev().find_map(|item| match item {
                Item::Size(size) | Item::Screen { size, .. } => Some(*size),
                Item::Picture(_) | Item::Output { .. } | Item::Ended(_) => None,
            });
            inner.told = last;
            inner.view = View::Follows(kept);
            inner.rests = Instant::now() + SELDOM;
            inner.pictures += 1;
            number = Some(inner.pictures);
        }
        drop(inner);
        self.wake.notify_one();
        number
    }

    /// There is no picture now, in the middle of a very long sequence. It is asked for again.
    pub fn not_pictured(&self, at: Place) {
        let mut inner = self.inner();
        if let View::Waits { .. } = inner.view {
            inner.fall_behind(at);
            inner.rests = Instant::now() + SELDOM;
        }
        drop(inner);
        self.wake.notify_one();
    }

    /// The server stops, and does not hear any more what the client took. So nothing waits for
    /// that.
    pub fn stop(&self) {
        let mut inner = self.inner();
        inner.fall_behind(Place(0));
        if let View::Behind { rest, .. } | View::Ends(rest, _) = &mut inner.view {
            rest.retain(|item| matches!(item, Item::Ended(_)));
        }
        drop(inner);
        let why = "the server stops. The program goes on";
        self.end(Refusal::new(Reason::Stopped, why));
    }

    pub fn has_no_screen(&self) {
        self.end(no_screen());
    }
}

impl Inner {
    /// Some output will not come, so the next picture must have all until `seen`.
    fn fall_behind(&mut self, seen: Place) {
        self.view = match std::mem::replace(&mut self.view, View::Over) {
            View::Waits { mut kept, .. } | View::Follows(mut kept) => {
                let seen = seen.max(kept.end().unwrap_or(seen));
                let ended = kept.drop_output();
                View::Behind {
                    rest: kept,
                    seen,
                    ended,
                }
            }
            View::Behind {
                rest,
                seen: before,
                ended,
            } => View::Behind {
                rest,
                seen: seen.max(before),
                ended,
            },
            view @ (View::Ends(..) | View::Over) => view,
        };
    }

    fn end(&mut self, refusal: Refusal) {
        self.view = match std::mem::replace(&mut self.view, View::Over) {
            View::Follows(kept) => View::Ends(kept, refusal),
            // The output that waits makes no sense without the picture.
            View::Waits { mut kept, .. } => {
                let ended = kept.drop_output();
                ended
                    .into_iter()
                    .for_each(|exit| kept.push(Item::Ended(exit)));
                View::Ends(kept, refusal)
            }
            View::Behind {
                mut rest, ended, ..
            } => {
                ended
                    .into_iter()
                    .for_each(|exit| rest.push(Item::Ended(exit)));
                View::Ends(rest, refusal)
            }
            view @ (View::Ends(..) | View::Over) => view,
        };
    }
}

fn no_screen() -> Refusal {
    let why = "the server has no screen of this terminal";
    Refusal::new(Reason::NoScreen, why)
}

/// A terminal that the server follows.
struct Shown {
    /// How far the streams have its output.
    end: Place,
    /// Whoever used it last is at the end, and gives the size.
    streams: Vec<Arc<Stream>>,
    /// The size that somebody asked for last.
    asked: Option<Size>,
}

/// The streams of all clients. Each call gives, where it says so, the size that the terminal must
/// have now.
#[derive(Default)]
pub struct Streams(Mutex<BTreeMap<Terminal, Shown>>);

impl Streams {
    fn with<R>(&self, terminal: &Terminal, act: impl FnOnce(&mut Shown) -> R) -> Option<R> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.get_mut(terminal).map(act)
    }

    /// The server follows a terminal from now on.
    pub fn open(&self, terminal: Terminal) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.entry(terminal).or_insert(Shown {
            end: Place(0),
            streams: Vec::new(),
            asked: None,
        });
    }

    pub fn close(&self, terminal: &Terminal, why: &Refusal) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let streams = all.remove(terminal).map(|shown| shown.streams);
        drop(all);
        for stream in streams.unwrap_or_default() {
            stream.end(why.clone());
        }
    }

    // ---- From the worker ----

    pub fn output(&self, terminal: &Terminal, at: Place, bytes: &[u8]) {
        self.with(terminal, |shown| {
            // After a new connection, some comes again.
            let old = shown.end.0.saturating_sub(at.0).min(bytes.len() as u64);
            let (at, bytes) = (Place(at.0 + old), &bytes[old as usize..]);
            if bytes.is_empty() {
                return;
            }
            shown.end = Place(at.0 + bytes.len() as u64);
            for stream in &shown.streams {
                let bytes = bytes.to_vec();
                stream.hear(Item::Output { at, bytes });
            }
        });
    }

    pub fn size(&self, terminal: &Terminal, size: Size) {
        self.with(terminal, |shown| {
            (shown.streams.iter()).for_each(|stream| stream.hear(Item::Size(size)));
        });
    }

    pub fn ended(&self, terminal: &Terminal, exit: Exit) {
        self.with(terminal, |shown| {
            (shown.streams.iter()).for_each(|stream| stream.hear(Item::Ended(exit)));
        });
    }

    /// What was shown until now does not lead to what comes. `to`: where the output goes on.
    pub fn miss(&self, terminal: &Terminal, to: Option<Place>) {
        self.with(terminal, |shown| {
            shown.end = to.unwrap_or(shown.end).max(shown.end);
            (shown.streams.iter()).for_each(|stream| stream.miss(shown.end));
        });
    }

    pub fn dropped(&self, terminal: &Terminal, bytes: u64, reason: Reason) {
        self.with(terminal, |shown| {
            // The worker cannot tell whose input it was.
            if let Some(stream) = shown.streams.last() {
                stream.dropped(bytes, reason);
            }
        });
    }

    // ---- From the clients ----

    /// `ended`: the program ended before.
    pub fn attach(
        &self,
        terminal: &Terminal,
        stream: &Arc<Stream>,
        ended: Option<Exit>,
    ) -> Result<Option<Size>, Refusal> {
        let attached = self.with(terminal, |shown| {
            stream.begin(shown.end, ended);
            shown.streams.push(stream.clone());
            shown.wanted()
        });
        attached.ok_or_else(no_screen)
    }

    pub fn detach(&self, terminal: &Terminal, stream: &Arc<Stream>) -> Option<Size> {
        self.with(terminal, |shown| {
            shown.streams.retain(|one| !Arc::ptr_eq(one, stream));
            shown.wanted()
        })?
    }

    /// The client typed, or has a new size.
    pub fn used(
        &self,
        terminal: &Terminal,
        stream: &Arc<Stream>,
        size: Option<Size>,
    ) -> Option<Size> {
        self.with(terminal, |shown| {
            if size.is_some() {
                stream.inner().size = size;
            }
            if let Some(at) = shown
                .streams
                .iter()
                .position(|one| Arc::ptr_eq(one, stream))
            {
                let stream = shown.streams.remove(at);
                shown.streams.push(stream);
            }
            shown.wanted()
        })?
    }

    /// The client wants the whole screen again.
    pub fn show(&self, terminal: &Terminal, stream: &Arc<Stream>) {
        self.with(terminal, |shown| stream.miss(shown.end));
    }

    /// A command set this size. It counts until a client uses the terminal.
    pub fn asked(&self, terminal: &Terminal, size: Size) {
        self.with(terminal, |shown| shown.asked = Some(size));
    }
}

impl Shown {
    /// The size of the client that used it last, when it is a new one.
    fn wanted(&mut self) -> Option<Size> {
        let mut sizes = self.streams.iter().rev();
        let size = sizes.find_map(|stream| stream.inner().size)?;
        (self.asked.replace(size) != Some(size)).then_some(size)
    }
}

#[cfg(test)]
mod tests {
    use kea_protocol::state::PaneId;

    use super::*;

    /// The engine can have more output than there was when the picture was asked for. That is in the
    /// picture, and must not come again.
    #[test]
    fn output_that_is_in_a_picture_does_not_come_again() {
        let worker = "00000001".to_owned().try_into().unwrap();
        let terminal = (worker, kea_protocol::worker::ProgramId(1));
        let source = Source::Terminal(terminal);
        let stream = Stream::new(
            StreamId(1),
            source,
            PaneName::Id(PaneId(1)),
            None,
            Arc::default(),
        );
        let output = |at, bytes: &[u8]| Item::Output {
            at: Place(at),
            bytes: bytes.to_vec(),
        };
        stream.inner().view = View::Waits {
            seen: Place(2),
            kept: Kept::default(),
        };
        stream.hear(output(2, b"abc"));
        stream.hear(output(5, b"def"));
        let size = crate::commands::first_size();
        // One from before what the client must see does not count.
        stream.pictured(Place(1), size, false, b"old");
        stream.pictured(Place(6), size, false, b"picture");
        let mut inner = stream.inner();
        let View::Follows(kept) = &mut inner.view else {
            panic!("the picture is not taken");
        };
        let mut shown = Vec::new();
        while let Some(item) = kept.pop() {
            match item {
                Item::Picture(bytes) => shown.extend(bytes),
                Item::Output { at, bytes } => {
                    assert_eq!(at, Place(6));
                    shown.extend(bytes);
                }
                Item::Screen { .. } | Item::Size(_) | Item::Ended(_) => {}
            }
        }
        assert_eq!(shown, b"pictureef");
    }
}
