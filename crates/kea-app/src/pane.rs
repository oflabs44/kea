//! What one pane shows, as two halves. Here is what every pane does, and that of a terminal. The one of an
//! editor is in `editor/stream.rs`.
//!
//! A terminal: the [`Reader`] is on the thread of the connection and reads
//! the output, so a program that writes a lot does not stop the window. The window has the [`Pane`], and
//! takes what there is when it draws.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kea_client::{
    Before, Connection, Error, Exit, Input, News, Output, PaneId, PaneName, Reason, Size, Stream,
};
use kea_term::{Colors, MouseAction, MouseEvent, Name, Screen, View};
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until};

use crate::earlier::{Earlier, More, Part};
use crate::image::{self, Wants};
use crate::link::{Line, Wake};
use crate::select::{Place, Selection, Text, Unit};

/// How long a program can hold back what it draws, as in Alacritty. One that crashed never ends that.
const LONGEST_HOLD: Duration = Duration::from_millis(150);

/// The least time between two new sizes, for a window that somebody resizes. The last one counts.
pub const SIZES: Duration = Duration::from_millis(50);

/// A server that just started can still look for the worker of the pane. Then it is asked again after this.
const EARLY: Duration = Duration::from_millis(500);

pub const INPUT_DROPPED: &str = "Some of the input did not reach the program.";
/// It was on its way when the connection ended.
pub const INPUT_UNSURE: &str = "Some of the input may not have reached the program.";

/// What a program sends when it begins to draw.
const BEGIN: &[u8] = b"\x1b[?2026h";

/// The connection to the pane. `Connecting` becomes `Showing` with the first screen. `Showing` becomes `Lost`
/// with the connection to its machine, and that becomes `Showing` with the first screen of the next one. All
/// can become `Over` or `Gone`, which are the end.
#[derive(Clone, PartialEq)]
pub enum Contact {
    Connecting,
    Showing,
    /// This is for the person. The last screen stays, and what somebody types is dropped: nobody would see
    /// what it does later.
    Lost(String),
    /// Nothing comes any more, for this reason. The last screen stays.
    Over(String),
    /// The same, because the program was lost, such as in a restart. With the command that ran there, or that the
    /// program named, for the person to see before they start it. `None`: nobody knows it.
    Gone(Option<String>),
}

pub struct Shown {
    pub contact: Contact,
    pub screen: Screen,
    /// Those of the theme.
    colors: Colors,
    /// The last finished picture that was taken of the screen.
    view: View,
    pub earlier: Earlier,
    selection: Selection,
    seen: Seen,
    /// The pane got larger, and the server filled it with rows from before the picture. Here, it is empty below the
    /// text, until the next picture.
    is_short: bool,
    /// How many pictures came on this stream.
    pictures: u64,
    /// What the screen said last about its images.
    images: u64,
    draws: Draws,
    /// The window has not drawn all of it.
    pub is_new: bool,
    /// What went wrong last, for a person. It goes when somebody types.
    pub trouble: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Seen {
    /// The row of the text that is the first one of the picture, as in [`Place`].
    pub top: i64,
    /// From the first to the last place of what is selected.
    pub selected: Option<(Place, Place)>,
}

/// What the window draws.
#[derive(Clone, Copy)]
enum Draws {
    /// The screen as it is.
    Now,
    /// The picture before, for so many bytes: that of the screen comes in pieces.
    AfterPicture(u64),
    /// The picture before, but not later than this: the program is in the middle of drawing.
    Held(Instant),
}

impl Shown {
    fn new(mut screen: Screen, colors: Colors) -> Result<Shown, kea_term::Error> {
        screen.set_colors(&colors)?;
        screen.hear_copies()?;
        let mut view = View::new()?;
        view.update(&mut screen)?;
        Ok(Shown {
            contact: Contact::Connecting,
            screen,
            colors,
            view,
            earlier: Earlier::new(More::Open),
            selection: Selection::None,
            seen: Seen::default(),
            is_short: false,
            pictures: 0,
            images: 0,
            draws: Draws::Now,
            is_new: true,
            trouble: None,
        })
    }

    /// The theme is another one.
    pub fn recolour(&mut self, colors: Colors) -> Result<(), kea_term::Error> {
        self.screen.set_colors(&colors)?;
        self.earlier.recolour(&colors)?;
        self.colors = colors;
        self.is_new = true;
        Ok(())
    }

    /// The newest finished picture, and where it is in the text.
    pub fn picture(&mut self) -> Result<(&mut View, Seen), kea_term::Error> {
        if let Draws::Now = self.draws {
            self.update()?;
        }
        Ok((&mut self.view, self.seen))
    }

    fn update(&mut self) -> Result<(), kea_term::Error> {
        self.join()?;
        self.view.update(&mut self.screen)?;
        let [above, ..] = self.screen.place()?;
        self.seen = Seen {
            top: above as i64 - self.earlier.up as i64,
            selected: self.look_at_selection()?,
        };
        Ok(())
    }

    pub fn text(&self) -> Text<'_> {
        Text {
            screen: &self.screen,
            earlier: &self.earlier,
        }
    }

    /// Where the selection is after what the program wrote. It ends when its text is another one now, or gone.
    fn look_at_selection(&mut self) -> Result<Option<(Place, Place)>, kea_term::Error> {
        let Some(range) = self.selection.range() else {
            return Ok(None);
        };
        let ends = self.text().ends(range)?;
        let is_same = match (&self.selection, ends) {
            (_, None) => false,
            (
                Selection::Held {
                    live: Some(live), ..
                },
                Some((_, to)),
            ) => self.text().is_same(live, to)?,
            _ => true,
        };
        if !is_same {
            self.lose();
            return Ok(None);
        }
        Ok(ends.filter(|(from, to)| from < to))
    }

    /// The button went down in this row and this many cells from the left. `extends`: what is selected already goes
    /// on to here. `mouse`: as in [`Selection::Dragging`].
    pub fn press(
        &mut self,
        (row, x): (i64, f32),
        unit: Unit,
        extends: bool,
        mouse: (f32, f32),
    ) -> Result<(), kea_term::Error> {
        let range = match std::mem::take(&mut self.selection) {
            Selection::Held { mut range, .. } if extends => {
                self.text().extend(&mut range, row, x)?;
                range
            }
            _ => self.text().range(unit, row, x)?,
        };
        self.selection = Selection::Dragging {
            range,
            mouse,
            text: None,
        };
        Ok(())
    }

    /// Where the mouse holds the selection, and what it takes there.
    pub fn held(&self) -> Option<((f32, f32), Unit)> {
        match &self.selection {
            Selection::Dragging { range, mouse, .. } => Some((*mouse, range.unit())),
            Selection::None | Selection::Gone(_) | Selection::Held { .. } => None,
        }
    }

    /// The mouse holds the selection here now. False: it takes nothing else there.
    pub fn drag(
        &mut self,
        (row, x): (i64, f32),
        mouse: (f32, f32),
    ) -> Result<bool, kea_term::Error> {
        let Shown {
            screen,
            earlier,
            selection,
            ..
        } = self;
        let Selection::Dragging {
            range,
            mouse: at,
            text,
        } = selection
        else {
            return Ok(false);
        };
        *at = mouse;
        let is_other = Text { screen, earlier }.extend(range, row, x)?;
        if is_other {
            *text = None;
        }
        Ok(is_other)
    }

    /// The button is up. Gives the text when there is some.
    pub fn release(&mut self) -> Result<Option<String>, kea_term::Error> {
        let (range, kept) = match std::mem::take(&mut self.selection) {
            Selection::Dragging { range, text, .. } => (range, text),
            Selection::Gone(text) => return Ok(Some(text).filter(|text| !text.is_empty())),
            other => {
                self.selection = other;
                return self.selected();
            }
        };
        let ends = self.text().ends(&range)?.filter(|(from, to)| from < to);
        let now = ends.map(|(from, to)| self.text().read(from, to));
        let now = now.transpose()?;
        if now.is_some() && (kept.is_none() || kept == now) {
            let live = self.text().live(&range)?;
            let text = now.unwrap_or_default();
            self.selection = Selection::Held { range, text, live };
            return self.selected();
        }
        Ok(kept.filter(|text| !text.is_empty()))
    }

    /// Before the screen changes: the person selected what was there, and a program can erase it before the button
    /// is up.
    fn keep(&mut self) -> Result<(), kea_term::Error> {
        if let Selection::Dragging { text: None, .. } = self.selection {
            let now = self.selected()?.unwrap_or_default();
            if let Selection::Dragging { text, .. } = &mut self.selection {
                *text = Some(now);
            }
        }
        Ok(())
    }

    /// The rows of the selection are gone.
    fn lose(&mut self) {
        self.is_new |= self.selection.range().is_some();
        self.selection = match std::mem::take(&mut self.selection) {
            Selection::Dragging {
                text: Some(text), ..
            }
            | Selection::Gone(text) => Selection::Gone(text),
            _ => Selection::None,
        };
    }

    /// The text that is selected. `None`: nothing is, or only blanks are.
    pub fn selected(&self) -> Result<Option<String>, kea_term::Error> {
        let text = match &self.selection {
            Selection::None => return Ok(None),
            Selection::Held { text, .. }
            | Selection::Gone(text)
            | Selection::Dragging {
                text: Some(text), ..
            } => text.clone(),
            Selection::Dragging { range, .. } => match self.text().ends(range)? {
                Some((from, to)) => self.text().read(from, to)?,
                None => return Ok(None),
            },
        };
        Ok(Some(text).filter(|text| !text.is_empty()))
    }

    pub fn unselect(&mut self) {
        self.is_new |= self.selection.range().is_some();
        self.selection = Selection::None;
    }

    /// The earlier rows go, and what is selected in them.
    fn forget_earlier(&mut self, more: More) {
        if self.selection.needs_earlier() {
            self.lose();
        }
        self.earlier = Earlier::new(more);
    }

    /// Right below the earlier rows comes the first one that the screen has, also when the program wrote more.
    fn join(&mut self) -> Result<(), kea_term::Error> {
        if self.earlier.up > 0 {
            let [above, ..] = self.screen.place()?;
            self.screen.scroll(-(above as isize))?;
        }
        Ok(())
    }

    /// The rows before those that show, how many show, and all of them, with the earlier ones and those that only
    /// the server has.
    pub fn place(&self) -> Result<[u64; 3], kea_term::Error> {
        let [above, shown, all] = self.screen.place()?;
        let (rows, up) = (self.earlier.rows() as u64, self.earlier.up as u64);
        let older = self.earlier.older.unwrap_or(0);
        Ok([older + above + rows - up, shown, older + all + rows])
    }

    /// Shows older rows when `rows` is negative, and newer ones when not. Gives how far it went.
    pub fn scroll(&mut self, rows: i64) -> Result<i64, kea_term::Error> {
        self.join()?;
        let [before, ..] = self.place()?;
        let down = rows.clamp(0, self.earlier.up as i64);
        self.earlier.up -= down as usize;
        let [from, ..] = self.screen.place()?;
        self.screen.scroll((rows - down) as isize)?;
        let [to, ..] = self.screen.place()?;
        let left = (to as i64 - from as i64 - rows).max(0) as usize;
        if rows < 0 {
            self.earlier.up = (self.earlier.up + left).min(self.earlier.rows());
        }
        let [after, ..] = self.place()?;
        Ok(after as i64 - before as i64)
    }

    pub fn scroll_to_end(&mut self) -> Result<(), kea_term::Error> {
        self.earlier.up = 0;
        self.screen.scroll_to_end()
    }

    /// The pane has a new size. The text that one reads stays where it is.
    pub fn resize(&mut self, size: Size) -> Result<(), kea_term::Error> {
        self.keep()?;
        let (cols, rows) = (size.cols.get(), size.rows.get());
        // The server answers here too.
        let cell = (size.cell_width, size.cell_height);
        // The lines wrap in other places then, so the columns are of other characters.
        if self.screen.size()?.0 != cols {
            self.lose();
        }
        let was_full = self.screen.is_at_last_row()? && !self.screen.is_alternate()?;
        let _answers = self.screen.resize(cols, rows, cell)?;
        self.is_short |= was_full && !self.screen.is_at_last_row()?;
        self.earlier.resize((cols, rows))?;
        self.drop_cut();
        Ok(())
    }

    /// Without the rows between them and the screen, the earlier ones go.
    fn drop_cut(&mut self) {
        if self.earlier.is_cut() {
            self.forget_earlier(More::Open);
        }
    }

    /// The answer for earlier rows. Not when a new picture made it one of before. `older`: so many the server still
    /// has, at a width of `cols`.
    pub fn came(
        &mut self,
        part: Option<Part>,
        older: u64,
        cols: u16,
    ) -> Result<(), kea_term::Error> {
        if let More::Asked(_) = self.earlier.more {
            // No server keeps so many. So the sums with it are safe.
            let is_right = older == 0 || self.screen.size()?.0 == cols;
            self.earlier.older = is_right.then(|| older.min(u32::MAX.into()));
            self.earlier.more = match older {
                0 => More::Over,
                _ => More::Open,
            };
            if let Some(part) = part {
                self.earlier.add(part, &self.screen)?;
            }
            self.is_new = true;
        }
        Ok(())
    }

    /// The program can clear the rows before the screen, and only the server knows it. So when nobody looks at the
    /// earlier ones, they go.
    pub fn drop_unseen(&mut self) {
        if self.earlier.rows() > 0 && !self.selection.needs_earlier() && self.is_at_end() {
            self.forget_earlier(More::Open);
        }
    }

    pub fn is_at_end(&self) -> bool {
        let is_at_end = |[above, shown, all]: [u64; 3]| above + shown >= all;
        self.place().is_ok_and(is_at_end)
    }

    /// What a full-screen program does with the earlier rows. True: it is gone, and a new picture is needed.
    fn look_at_cover(&mut self, is_picture: bool) -> Result<bool, kea_term::Error> {
        let is_covered = self.earlier.more == More::Covered;
        Ok(match self.screen.is_alternate()? {
            true if is_picture => {
                self.forget_earlier(More::Covered);
                false
            }
            true if !is_covered => {
                self.forget_earlier(More::Open);
                false
            }
            false if is_covered => {
                self.earlier.more = More::Over;
                true
            }
            _ => false,
        })
    }

    /// Reads output. When the program begins to draw, what it finished before is taken first, so that
    /// a program that draws without a pause does not hide all that it finishes.
    pub fn read(&mut self, mut bytes: &[u8]) -> Result<(), kea_term::Error> {
        self.keep()?;
        // The server answers what a program asks its terminal, so the answers go nowhere here.
        if let Draws::AfterPicture(left) = self.draws {
            let len = usize::try_from(left).map_or(bytes.len(), |left| left.min(bytes.len()));
            let (picture, after) = bytes.split_at(len);
            self.screen.write(picture);
            self.draws = match left - len as u64 {
                0 if self.screen.is_held()? => Draws::Held(Instant::now() + LONGEST_HOLD),
                0 => Draws::Now,
                left => Draws::AfterPicture(left),
            };
            bytes = after;
        }
        let mut was_held = self.screen.is_held()?;
        for part in parts(bytes) {
            self.screen.write(part);
            let is_held = self.screen.is_held()?;
            // With nothing new before it, the window has drawn that picture. One more frame would only
            // make the next answer wait.
            if is_held && !was_held && (self.is_new || part != BEGIN) {
                self.update()?;
                self.is_new = true;
            }
            self.is_new |= !is_held;
            self.draws = match self.draws {
                _ if !is_held => Draws::Now,
                Draws::Held(until) if was_held => Draws::Held(until),
                _ => Draws::Held(Instant::now() + LONGEST_HOLD),
            };
            was_held = is_held;
        }
        self.drop_cut();
        let images = self.screen.images_changed()?;
        if std::mem::replace(&mut self.images, images) != images {
            image::look(&self.screen)?;
        }
        Ok(())
    }
}

/// The output in parts, so that the program begins and ends to draw only at the end of one: after each
/// number with an `h` or `l`, which is how those sequences end. A sequence can be cut between them.
fn parts(mut bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let is_end = |at: &usize| {
            matches!(bytes[*at], b'h' | b'l') && (*at == 0 || bytes[at - 1].is_ascii_digit())
        };
        let len = (0..bytes.len())
            .find(is_end)
            .map_or(bytes.len(), |at| at + 1);
        let part;
        (part, bytes) = bytes.split_at(len);
        (!part.is_empty()).then_some(part)
    })
}

/// Gives the bytes for what somebody typed. They depend on what the program asked of its terminal: a paste
/// has marks around it only for a program that knows them, and without them a shell runs each line.
pub type Encode = Box<dyn FnOnce(&Screen) -> Result<Vec<u8>, kea_term::Error> + Send>;

/// Where the mouse was last. Until it is sent, a newer place takes its place, so that movement does not pile up
/// on a slow link.
type Moved = Arc<Mutex<Option<MouseEvent>>>;

/// So many bytes can be on their way before a movement waits.
const MOVES_AHEAD: u64 = 256;

/// What the window tells the pane.
pub enum Tell {
    Input(Encode),
    /// The mouse moved over the program.
    Moved(Moved),
    /// A button that the program believes is down went up. After a lost connection it is sent again, because nothing
    /// else tells the program, and a second one does nothing.
    Released(MouseEvent),
    /// The window cannot draw it, for this reason. This ends the stream.
    Failed(String),
}

impl Tell {
    /// What the program gets.
    fn bytes(self, screen: &Screen) -> Result<Vec<u8>, kea_term::Error> {
        match self {
            Tell::Input(encode) => encode(screen),
            Tell::Moved(moved) => screen.mouse(lock(&moved).take().as_slice()),
            Tell::Released(event) => screen.mouse(&[event]),
            Tell::Failed(_) => Ok(Vec::new()),
        }
    }
}

/// The half of the window. With it, the stream ends.
pub struct Pane {
    shown: Arc<Mutex<Shown>>,
    /// Somebody scrolls back, and needs earlier rows. Or the picture lacks some.
    asks: Arc<Notify>,
    wants: Arc<Wants>,
    tell: mpsc::UnboundedSender<Tell>,
    moved: Moved,
    size: watch::Sender<Option<Size>>,
}

/// The half that reads.
pub struct Reader {
    shown: Arc<Mutex<Shown>>,
    asks: Arc<Notify>,
    wants: Arc<Wants>,
    told: mpsc::UnboundedReceiver<Tell>,
    /// The last [`Tell::Released`], until the server took it.
    released: Option<MouseEvent>,
    size: watch::Receiver<Option<Size>>,
}

impl Pane {
    pub fn new(colors: Colors) -> Result<(Pane, Reader), kea_term::Error> {
        // Until the first one comes: empty, and without a cursor.
        let mut screen = Screen::new(80, 24)?;
        screen.write(b"\x1b[?25l");
        let shown = Arc::new(Mutex::new(Shown::new(screen, colors)?));
        let (tell, told) = mpsc::unbounded_channel();
        let (size, sizes) = watch::channel(None);
        let asks = Arc::new(Notify::new());
        let wants = Arc::<Wants>::default();
        let reader = Reader {
            shown: shown.clone(),
            asks: asks.clone(),
            wants: wants.clone(),
            told,
            released: None,
            size: sizes,
        };
        let pane = Pane {
            shown,
            asks,
            wants,
            tell,
            moved: Moved::default(),
            size,
        };
        Ok((pane, reader))
    }

    /// Asks for the next earlier rows when there are few left above those that show.
    pub fn ask_ahead(&self, shown: &mut Shown) {
        // The server cannot read them while a full-screen program covers them.
        if shown.contact != Contact::Showing || shown.screen.is_alternate() != Ok(false) {
            return;
        }
        let above = shown.screen.place().map_or(0, |[above, ..]| above);
        if shown.earlier.wants(above) {
            shown.earlier.more = More::Asked(Instant::now());
            self.asks.notify_one();
        }
    }

    /// Asks for a new picture when the server has rows that this one lacks. Not while somebody reads older rows: with
    /// the picture, one is at the end.
    pub fn fill(&self, shown: &Shown) {
        if shown.is_short && shown.is_at_end() {
            self.asks.notify_one();
        }
    }

    /// The window shows these images and does not have them.
    pub fn ask_images(&self, names: Vec<Name>) {
        self.wants.ask(names);
    }

    /// The same for the large view over the window.
    pub fn ask_large(&self, names: Vec<Name>) {
        self.wants.ask_large(names);
    }

    /// As [`Wants::find`].
    pub fn find_larger(&self, small: Name, among: Vec<Name>) {
        self.wants.find(small, among);
    }

    /// As [`Wants::stop_finding`].
    pub fn stop_finding(&self) {
        self.wants.stop_finding();
    }

    /// As [`Wants::found`].
    pub fn found_larger(&self) -> Option<Option<Name>> {
        self.wants.found()
    }

    pub fn shown(&self) -> MutexGuard<'_, Shown> {
        lock(&self.shown)
    }

    pub fn tell(&self, what: Tell) {
        // When the stream has ended, the window says why.
        let _ = self.tell.send(what);
    }

    /// What the mouse did over the program.
    pub fn mouse(&mut self, events: Vec<MouseEvent>) {
        if let [event] = events[..]
            && let MouseAction::Move(_) = event.action
        {
            let waits = lock(&self.moved).replace(event).is_some();
            // Nobody else has it when the connection was lost before it was sent.
            if !waits || Arc::strong_count(&self.moved) == 1 {
                self.tell(Tell::Moved(self.moved.clone()));
            }
            return;
        }
        // A movement after this must not come before it.
        self.moved = Moved::default();
        self.tell(match events[..] {
            [event] if matches!(event.action, MouseAction::Release(_)) => Tell::Released(event),
            _ => Tell::Input(Box::new(move |screen| screen.mouse(&events))),
        });
    }

    /// Shows in the pane what went wrong.
    pub fn trouble(&self) -> impl FnOnce(String) + Send + use<> {
        let shown = self.shown.clone();
        move |why| {
            let mut shown = lock(&shown);
            shown.trouble = Some(why);
            shown.is_new = true;
        }
    }

    /// The same one again takes the pane back from another client.
    pub fn resize(&self, size: Size) {
        self.size.send_replace(Some(size));
    }
}

fn lock<T>(shown: &Mutex<T>) -> MutexGuard<'_, T> {
    shown.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Reader {
    /// What the window told so far: the size, and what somebody typed.
    #[cfg(test)]
    pub fn heard(&mut self) -> (Option<(u16, u16)>, String) {
        let size = (*self.size.borrow()).map(|size| (size.cols.get(), size.rows.get()));
        let mut typed = Vec::new();
        while let Ok(tell) = self.told.try_recv() {
            let shown = lock(&self.shown);
            typed.extend(tell.bytes(&shown.screen).unwrap());
        }
        (size, String::from_utf8(typed).unwrap())
    }
}

impl Half for Reader {
    async fn has_size(&mut self) -> bool {
        self.size.wait_for(Option::is_some).await.is_ok()
    }

    async fn misses(&mut self) -> bool {
        loop {
            match self.told.recv().await {
                Some(Tell::Input(_)) => return true,
                Some(Tell::Released(event)) => self.released = Some(event),
                // The next screen can be drawn again.
                Some(Tell::Moved(_) | Tell::Failed(_)) => {}
                None => return false,
            }
        }
    }

    async fn show(
        &mut self,
        connection: &Connection,
        pane: PaneId,
        wake: &Wake,
    ) -> Result<Stop, Error> {
        let size = *self.size.borrow_and_update();
        let stream = connection.attach(PaneName::Id(pane), size, None).await?;
        let Stream { output, mut input } = stream;
        let before = output.before();
        let (whole, is_whole) = watch::channel(false);
        // Input that waits for the first screen.
        let holds = AtomicBool::new(false);
        let Reader {
            shown,
            asks,
            wants,
            told,
            released,
            size,
        } = self;
        lock(shown).pictures = 0;
        // Apart, because input can wait for the server, and output must not wait for that.
        let stop = tokio::select! {
            stop = read(shown, wake, output, &whole) => {
                stop.unwrap_or_else(|e| Stop::Over(e.to_string()))
            }
            why = send(shown, &mut input, told, released, size, is_whole, &holds) => Stop::Over(why),
            e = look_back(shown, asks, &before, wake) => Stop::Over(e.to_string()),
            // With the connection, whose end the first one tells.
            _ = async {
                let came = || {
                    lock(shown).is_new = true;
                    wake();
                };
                wants.get(&before, came).await;
                std::future::pending::<()>().await
            } => Stop::Lost,
        };
        match unsure(&holds, &input) {
            Some(says) if matches!(stop, Stop::Lost) => {
                self.trouble(says);
                wake();
            }
            Some(_) => {}
            None => self.released = None,
        }
        Ok(stop)
    }

    fn says(&self, contact: Contact) {
        let mut shown = lock(&self.shown);
        shown.contact = contact;
        shown.is_new = true;
    }

    fn trouble(&self, says: &str) {
        let mut shown = lock(&self.shown);
        shown.trouble = Some(says.to_owned());
        shown.is_new = true;
    }
}

/// After a lost connection: what became of the input. `holds`: some still waited to be sent.
pub fn unsure(holds: &AtomicBool, input: &Input) -> Option<&'static str> {
    if holds.load(Ordering::Relaxed) {
        return Some(INPUT_DROPPED);
    }
    (!input.is_taken()).then_some(INPUT_UNSURE)
}

/// The half of a pane that reads, on the thread of the connection.
pub trait Half: Send + 'static {
    /// Until the window knows the size of the pane. False: the window is gone.
    fn has_size(&mut self) -> impl Future<Output = bool> + Send;
    /// Until the window tells something that needs a connection. False: the window is gone.
    fn misses(&mut self) -> impl Future<Output = bool> + Send;
    /// Shows the pane until its stream ends.
    fn show(
        &mut self,
        connection: &Connection,
        pane: PaneId,
        wake: &Wake,
    ) -> impl Future<Output = Result<Stop, Error>> + Send;
    fn says(&self, contact: Contact);
    fn trouble(&self, says: &str);
}

/// Shows the pane, from when it has a size until the window drops its half. When the connection comes
/// back, so does the pane.
pub async fn keep(mut half: impl Half, mut line: watch::Receiver<Line>, pane: PaneId, wake: Wake) {
    if !half.has_size().await {
        return;
    }
    let mut was_there = false;
    let end = loop {
        let now = line.borrow_and_update().clone();
        match now {
            Line::Over(why) => break Contact::Over(why),
            Line::Down(why) => {
                half.says(Contact::Lost(why));
                wake();
                if !next(&mut half, &mut line, &wake).await {
                    return;
                }
            }
            Line::Up(connection) => {
                match half.show(&connection, pane, &wake).await {
                    Ok(Stop::Lost) => was_there = true,
                    Ok(Stop::Over(why)) => break Contact::Over(why),
                    Ok(Stop::Gone(why)) => match again(&connection, pane, why).await {
                        Some(end) => break end,
                        None => was_there = true,
                    },
                    Ok(Stop::Restarts) => {
                        was_there = false;
                        continue;
                    }
                    Ok(Stop::Again(why)) => {
                        half.says(Contact::Lost(why));
                        wake();
                        was_there = true;
                        if !rest(&mut half, &wake).await {
                            return;
                        }
                        continue;
                    }
                    Err(Error::Refused(refused)) if refused.reason == Reason::NoAnswer => {
                        // What somebody types before the first screen waits for it. After that, the pane says
                        // that it is not connected.
                        if !was_there {
                            sleep(EARLY).await;
                        } else if !rest(&mut half, &wake).await {
                            return;
                        }
                        continue;
                    }
                    Err(Error::Refused(refused)) if refused.reason == Reason::NoWorker => {
                        if let Some(end) = again(&connection, pane, refused.why).await {
                            break end;
                        }
                    }
                    Err(why @ Error::Refused(_)) if !why.is_lost() => {
                        break Contact::Over(format!("Not connected: {why}"));
                    }
                    Err(_) => {}
                }
                // With the connection. The next state of the line says how it goes on.
                drop(connection);
                if !next(&mut half, &mut line, &wake).await {
                    return;
                }
            }
        }
    };
    half.says(end);
    wake();
}

/// What Enter starts in a pane whose program is gone. `None`: the connection went too.
async fn again(connection: &Connection, pane: PaneId, why: String) -> Option<Contact> {
    let args = Map::from_iter([("pane".to_owned(), json!(pane))]);
    match connection.call("pane.again".to_owned(), args).await {
        Ok(called) => {
            let command = called.result.get("command").and_then(Value::as_str);
            Some(Contact::Gone(command.map(str::to_owned)))
        }
        // Such as an older server.
        Err(Error::Refused(_)) => Some(Contact::Over(format!("Not connected: {why}"))),
        Err(_) => None,
    }
}

/// Until the line changes. False: the window is gone.
async fn next(half: &mut impl Half, line: &mut watch::Receiver<Line>, wake: &Wake) -> bool {
    drop_until(async { line.changed().await.is_ok() }, half, wake).await
}

/// Before the pane is asked for again. False: the window is gone.
async fn rest(half: &mut impl Half, wake: &Wake) -> bool {
    let early = async {
        sleep(EARLY).await;
        true
    };
    drop_until(early, half, wake).await
}

/// Until `end`, what somebody types is dropped. False: the window is gone, or `end` says so.
async fn drop_until(end: impl Future<Output = bool>, half: &mut impl Half, wake: &Wake) -> bool {
    let mut end = std::pin::pin!(end);
    loop {
        tokio::select! {
            goes_on = &mut end => return goes_on,
            is_there = half.misses() => match is_there {
                true => {
                    half.trouble(INPUT_DROPPED);
                    wake();
                }
                false => return false,
            },
        }
    }
}

/// Why a stream ended.
pub enum Stop {
    /// With its connection.
    Lost,
    /// Only the stream, for this reason. The pane is still there, so ask for it again.
    Again(String),
    /// The same, but it comes back by itself in a moment. What the pane shows stays, and what somebody types waits.
    Restarts,
    /// With its program, whose worker is gone.
    Gone(String),
    Over(String),
}

/// `whole`: hears whether the screen has all that the server sent of it at first.
async fn read(
    shown: &Mutex<Shown>,
    wake: &Wake,
    mut output: Output,
    whole: &watch::Sender<bool>,
) -> Result<Stop, kea_term::Error> {
    let all = shown;
    loop {
        let until = match lock(all).draws {
            Draws::Held(until) => Some(until),
            Draws::Now | Draws::AfterPicture(_) => None,
        };
        let news = tokio::select! {
            news = output.next() => Some(news),
            () = sleep_until(until.unwrap_or_else(Instant::now)), if until.is_some() => None,
        };
        let mut shown = lock(all);
        let was_new = shown.is_new;
        match news {
            // It was held for too long.
            None => {
                shown.draws = Draws::Now;
                // Before more output holds it again.
                shown.picture()?;
            }
            Some(Err(_)) => return Ok(Stop::Lost),
            Some(Ok(News::Screen { size, bytes, .. })) => {
                let (cols, rows) = (size.cols.get(), size.rows.get());
                let mut screen = Screen::new(cols, rows)?;
                screen.resize(cols, rows, (size.cell_width, size.cell_height))?;
                screen.take_names();
                screen.set_colors(&shown.colors)?;
                screen.hear_copies()?;
                shown.keep()?;
                (shown.screen, shown.contact) = (screen, Contact::Showing);
                shown.earlier = Earlier::new(More::Open);
                shown.lose();
                shown.is_short = false;
                shown.pictures += 1;
                shown.draws = match bytes {
                    0 => Draws::Now,
                    bytes => Draws::AfterPicture(bytes),
                };
            }
            Some(Ok(News::Output(bytes))) => {
                #[cfg(feature = "timing")]
                crate::timing::came();
                let was_picture = matches!(shown.draws, Draws::AfterPicture(_));
                shown.read(&bytes)?;
                let is_picture = matches!(shown.draws, Draws::AfterPicture(_));
                if !is_picture && shown.look_at_cover(was_picture)? {
                    output.show();
                }
            }
            Some(Ok(News::Size(size))) => {
                shown.resize(size)?;
            }
            Some(Ok(News::Ended(exit))) => {
                return Ok(Stop::Over(match exit {
                    Exit::Code(code) => format!("The program ended with code {code}."),
                    Exit::Signal(signal) => {
                        format!("The program was ended by signal {signal}.")
                    }
                    Exit::Unknown => "The program ended, and nobody saw how.".to_owned(),
                }));
            }
            Some(Ok(News::Over { reason, why })) => {
                return Ok(match reason {
                    // The connection ends right after it.
                    Reason::Stopped => Stop::Lost,
                    Reason::NoWorker => Stop::Gone(why),
                    _ => Stop::Over(format!("Not connected: {why}")),
                });
            }
            Some(Ok(News::InputDropped { .. })) => {
                shown.trouble = Some(INPUT_DROPPED.to_owned());
                shown.is_new = true;
            }
        }
        if let Draws::Now = shown.draws {
            shown.is_new = true;
        }
        let is_whole =
            shown.contact == Contact::Showing && !matches!(shown.draws, Draws::AfterPicture(_));
        whole.send_if_modified(|was| std::mem::replace(was, is_whole) != is_whole);
        // Once for all that comes until the window draws.
        let wakes = shown.is_new && !was_new;
        drop(shown);
        if wakes {
            wake();
        }
    }
}

/// Gets what the window asks for: the earlier rows, part by part, or a new picture. It ends only when there is no memory.
async fn look_back(
    shown: &Mutex<Shown>,
    asks: &Notify,
    before: &Before,
    wake: &Wake,
) -> kea_term::Error {
    loop {
        asks.notified().await;
        let (picture, count) = {
            let mut shown = lock(shown);
            if shown.is_short && shown.is_at_end() {
                shown.is_short = false;
                before.show();
            }
            let More::Asked(_) = shown.earlier.more else {
                continue;
            };
            (shown.pictures, shown.earlier.count())
        };
        let came = before.next(picture, count as u64).await;
        let mut shown = lock(shown);
        let (part, older, cols) = match came {
            Ok(came) => match Part::new(&came, &shown.colors, shown.screen.cell()) {
                Ok(part) => (part, came.more, came.cols.get()),
                Err(e) => return e,
            },
            // An older server does not know the question. Else the next picture opens it again.
            Err(_) => (None, 0, 0),
        };
        if (shown.pictures, shown.earlier.count()) == (picture, count) {
            if let Err(e) = shown.came(part, older, cols) {
                return e;
            }
            drop(shown);
            wake();
        }
    }
}

/// Until the window is gone, or cannot draw. Gives why, for a person.
async fn send(
    shown: &Mutex<Shown>,
    input: &mut Input,
    told: &mut mpsc::UnboundedReceiver<Tell>,
    released: &mut Option<MouseEvent>,
    size: &mut watch::Receiver<Option<Size>>,
    mut is_whole: watch::Receiver<bool>,
    holds: &AtomicBool,
) -> String {
    if let Some(event) = *released {
        let _ = is_whole.wait_for(|is_whole| *is_whole).await;
        let bytes = Tell::Released(event).bytes(&lock(shown).screen);
        if let Ok(bytes) = bytes {
            input.send(&bytes).await;
        }
    }
    let mut next = Instant::now();
    loop {
        let resized = async {
            sleep_until(next).await;
            size.changed().await
        };
        tokio::select! {
            // A new size goes before what somebody types into it.
            biased;
            Ok(()) = resized => {
                if let Some(size) = *size.borrow_and_update() {
                    input.resize(size);
                }
                next = Instant::now() + SIZES;
            }
            tell = told.recv() => match tell {
                Some(Tell::Failed(why)) => return why,
                Some(tell) => {
                    if input.is_taken() {
                        *released = None;
                    }
                    match tell {
                        Tell::Released(event) => {
                            *released = Some(event);
                            holds.store(true, Ordering::Relaxed);
                        }
                        Tell::Moved(_) => input.all_but(MOVES_AHEAD).await,
                        _ => holds.store(true, Ordering::Relaxed),
                    }
                    // Before that, nobody knows what the program asked for.
                    let _ = is_whole.wait_for(|is_whole| *is_whole).await;
                    let bytes = tell.bytes(&lock(shown).screen);
                    // Else there was no memory for it.
                    if let Ok(bytes) = bytes {
                        input.send(&bytes).await;
                    }
                    holds.store(false, Ordering::Relaxed);
                }
                None => return String::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first row, if there is something new to draw.
    fn drawn(shown: &mut Shown) -> Option<String> {
        let mut row = None;
        if std::mem::take(&mut shown.is_new) || matches!(shown.draws, Draws::Now) {
            let (view, _) = shown.picture().unwrap();
            view.changed(|y, cells| {
                if y == 0 {
                    row = Some(cells.iter().map(|c| c.text.as_str()).collect());
                }
            })
            .unwrap();
        }
        row
    }

    #[test]
    fn a_finished_picture_shows_and_a_half_finished_one_does_not() {
        let update = |text| format!("\x1b[?2026h\x1b[H{}\x1b[1;2H{0}\x1b[?2026l", text);
        let output = update("a") + &update("b") + &update("c") + "\x1b[?2026h\x1b[Hd";
        // However the output is cut.
        for cut in 0..=output.len() {
            let mut shown = Shown::new(
                Screen::new(2, 1).unwrap(),
                crate::theme::Theme::default().terminal(),
            )
            .unwrap();
            let mut last = drawn(&mut shown);
            for piece in [&output[..cut], &output[cut..]] {
                shown.read(piece.as_bytes()).unwrap();
                if let Some(row) = drawn(&mut shown) {
                    assert!(["", "aa", "bb", "cc"].contains(&&*row), "{row:?} at {cut}");
                    last = Some(row);
                }
            }
            assert_eq!(last.as_deref(), Some("cc"), "{cut}");
        }
    }

    #[test]
    fn a_pane_that_got_larger_asks_for_the_rows_that_the_server_shows_there() {
        let text = |screen: &Screen| screen.shown(0, kea_term::Wrapped::Rows).unwrap().screen;
        for (cols, rows, is_short) in [(80, 50, true), (160, 24, true), (40, 24, false)] {
            let mut server = Screen::new(80, 24).unwrap();
            let line = |n| format!("{n} {}\r\n", "x".repeat(100));
            server.write((0..200).map(line).collect::<String>().as_bytes());
            let mut picture = Vec::new();
            let has = kea_term::Has::ScreenOnly;
            assert!(
                server
                    .picture(has, kea_term::Images::Names, usize::MAX, &mut picture)
                    .unwrap()
            );
            let (pane, _reader) = Pane::new(crate::theme::Theme::default().terminal()).unwrap();
            let mut shown = pane.shown();
            shown.read(&picture).unwrap();
            server.resize(cols, rows, (0, 0)).unwrap();
            let size = Size {
                cols: cols.try_into().unwrap(),
                rows: rows.try_into().unwrap(),
                cell_width: 0,
                cell_height: 0,
            };
            shown.resize(size).unwrap();
            assert_eq!(text(&shown.screen) != text(&server), is_short);
            assert_eq!(shown.is_short, is_short, "{cols} by {rows}");
        }
    }
}
