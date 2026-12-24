//! The pane that the window shows. A thread of its own talks to the server and reads the output, so a
//! program that writes a lot does not stop the window. The window takes what there is when it draws.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kea_client::{Connection, Exit, Input, News, Output, PaneName, Profile, Role, Size, Stream};
use kea_term::{Colors, Screen, View};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

/// How long a program can hold back what it draws, as in Alacritty. One that crashed never ends that.
const LONGEST_HOLD: Duration = Duration::from_millis(150);

/// What a program sends when it begins to draw.
const BEGIN: &[u8] = b"\x1b[?2026h";

/// The connection to the pane. `Connecting` becomes `Showing` with the first screen, and both can become
/// `Over`, which is the end.
#[derive(Clone, PartialEq)]
pub enum Contact {
    Connecting,
    Showing,
    /// Nothing comes any more, for this reason. The last screen stays.
    Over(String),
}

pub struct Shown {
    pub contact: Contact,
    pub screen: Screen,
    /// The last finished picture that was taken of the screen.
    view: View,
    draws: Draws,
    /// The window has not drawn all of it.
    pub is_new: bool,
    /// Some of what somebody typed or pasted last did not reach the program.
    pub input_dropped: bool,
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
    fn new(mut screen: Screen) -> Result<Shown, kea_term::Error> {
        let mut view = View::new()?;
        view.update(&mut screen)?;
        Ok(Shown {
            contact: Contact::Connecting,
            screen,
            view,
            draws: Draws::Now,
            is_new: true,
            input_dropped: false,
        })
    }

    /// The newest finished picture.
    pub fn picture(&mut self) -> Result<&mut View, kea_term::Error> {
        if let Draws::Now = self.draws {
            self.view.update(&mut self.screen)?;
        }
        Ok(&mut self.view)
    }

    /// Reads output. When the program begins to draw, what it finished before is taken first, so that
    /// a program that draws without a pause does not hide all that it finishes.
    fn read(&mut self, mut bytes: &[u8]) -> Result<(), kea_term::Error> {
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
                self.view.update(&mut self.screen)?;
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

/// What the window tells the pane.
pub enum Tell {
    Input(Vec<u8>),
    Resize(Size),
    /// The window cannot draw it, for this reason. This ends the connection.
    Failed(String),
}

#[derive(Clone)]
pub struct Pane {
    shown: Arc<Mutex<Shown>>,
    tell: mpsc::UnboundedSender<Tell>,
}

impl Pane {
    /// Connects when it hears the size of the window. `wake` is called when there is something to draw.
    pub fn open(
        profile: Profile,
        pane: PaneName,
        colors: Colors,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Pane, String> {
        // Until the first one comes: empty, and without a cursor.
        let mut screen = Screen::new(80, 24).map_err(|e| e.to_string())?;
        screen.set_colors(&colors).map_err(|e| e.to_string())?;
        screen.write(b"\x1b[?25l");
        let (tell, told) = mpsc::unbounded_channel();
        let shown = Shown::new(screen).map_err(|e| e.to_string())?;
        let opened = Pane {
            shown: Arc::new(Mutex::new(shown)),
            tell,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let reader = Reader {
            shown: opened.shown.clone(),
            colors,
            wake,
        };
        std::thread::spawn(move || {
            let why = runtime.block_on(reader.run(profile, pane, told));
            let mut shown = lock(&reader.shown);
            shown.contact = Contact::Over(why);
            shown.is_new = true;
            drop(shown);
            (reader.wake)();
        });
        Ok(opened)
    }

    pub fn shown(&self) -> MutexGuard<'_, Shown> {
        lock(&self.shown)
    }

    pub fn tell(&self, what: Tell) {
        // When the thread has ended, the window says why.
        let _ = self.tell.send(what);
    }
}

fn lock(shown: &Mutex<Shown>) -> MutexGuard<'_, Shown> {
    shown.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Reader<W> {
    shown: Arc<Mutex<Shown>>,
    colors: Colors,
    wake: W,
}

impl<W: Fn()> Reader<W> {
    /// Gives why it ended, for a person.
    async fn run(
        &self,
        profile: Profile,
        pane: PaneName,
        mut told: mpsc::UnboundedReceiver<Tell>,
    ) -> String {
        let size = loop {
            match told.recv().await {
                Some(Tell::Resize(size)) => break size,
                Some(Tell::Input(_)) => {}
                Some(Tell::Failed(why)) => return why,
                None => return String::new(),
            }
        };
        let stream = async {
            let socket = profile.socket()?;
            let connection = Connection::open(&socket, Role::App).await;
            let stream = connection.map_err(|e| e.to_string())?;
            let stream = stream.attach(pane, Some(size), None).await;
            stream.map_err(|e| e.to_string())
        };
        let Stream { output, input } = match stream.await {
            Ok(stream) => stream,
            Err(why) => return format!("Not connected: {why}"),
        };
        // Apart, because input can wait for the server, and output must not wait for that.
        tokio::select! {
            why = self.read(output) => why.unwrap_or_else(|e| e.to_string()),
            why = send(input, told) => why,
        }
    }

    async fn read(&self, mut output: Output) -> Result<String, kea_term::Error> {
        loop {
            let until = match lock(&self.shown).draws {
                Draws::Held(until) => Some(until),
                Draws::Now | Draws::AfterPicture(_) => None,
            };
            let news = tokio::select! {
                news = output.next() => Some(news),
                () = sleep_until(until.unwrap_or_else(Instant::now)), if until.is_some() => None,
            };
            let mut shown = lock(&self.shown);
            let was_new = shown.is_new;
            match news {
                // It was held for too long.
                None => {
                    shown.draws = Draws::Now;
                    // Before more output holds it again.
                    shown.picture()?;
                }
                Some(Err(lost)) => return Ok(format!("Not connected: {lost}")),
                Some(Ok(News::Screen { size, bytes, .. })) => {
                    let mut screen = Screen::new(size.cols.get(), size.rows.get())?;
                    screen.set_colors(&self.colors)?;
                    (shown.screen, shown.contact) = (screen, Contact::Showing);
                    shown.draws = match bytes {
                        0 => Draws::Now,
                        bytes => Draws::AfterPicture(bytes),
                    };
                }
                Some(Ok(News::Output(bytes))) => shown.read(&bytes)?,
                Some(Ok(News::Size(size))) => {
                    let cell = (size.cell_width, size.cell_height);
                    // The server answers here too.
                    let _answers = (shown.screen).resize(size.cols.get(), size.rows.get(), cell)?;
                }
                Some(Ok(News::Ended(exit))) => {
                    return Ok(match exit {
                        Exit::Code(code) => format!("The program ended with code {code}."),
                        Exit::Signal(signal) => {
                            format!("The program was ended by signal {signal}.")
                        }
                        Exit::Unknown => "The program ended, and nobody saw how.".to_owned(),
                    });
                }
                Some(Ok(News::Over { why, .. })) => return Ok(format!("Not connected: {why}")),
                Some(Ok(News::InputDropped { .. })) => {
                    shown.input_dropped = true;
                    shown.is_new = true;
                }
            }
            if let Draws::Now = shown.draws {
                shown.is_new = true;
            }
            // Once for all that comes until the window draws.
            let wakes = shown.is_new && !was_new;
            drop(shown);
            if wakes {
                (self.wake)();
            }
        }
    }
}

/// Until the window is gone, or cannot draw. Gives why, for a person.
async fn send(mut input: Input, mut told: mpsc::UnboundedReceiver<Tell>) -> String {
    while let Some(tell) = told.recv().await {
        match tell {
            Tell::Input(bytes) => input.send(&bytes).await,
            Tell::Resize(size) => input.resize(size),
            Tell::Failed(why) => return why,
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first row, if there is something new to draw.
    fn drawn(shown: &mut Shown) -> Option<String> {
        let mut row = None;
        if std::mem::take(&mut shown.is_new) || matches!(shown.draws, Draws::Now) {
            let view = shown.picture().unwrap();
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
            let mut shown = Shown::new(Screen::new(2, 1).unwrap()).unwrap();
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
}
