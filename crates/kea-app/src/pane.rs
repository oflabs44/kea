//! The pane that the window shows. A thread of its own talks to the server and reads the output, so a
//! program that writes a lot does not stop the window. The window takes what there is when it draws.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kea_client::{Connection, Exit, Input, News, Output, PaneName, Profile, Role, Size, Stream};
use kea_term::{Colors, Screen};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

/// How long a program can hold back what it draws, as in Alacritty. One that crashed never ends that.
const LONGEST_HOLD: Duration = Duration::from_millis(150);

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
    pub news: IsNew,
}

/// What the window does with the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IsNew {
    /// Nothing: it has drawn all of it.
    No,
    /// It draws it.
    Yes,
    /// It waits: this is the middle of a picture, or of something that the program draws. `Yes` comes.
    NotYet,
}

impl Shown {
    /// The window changed something itself.
    pub fn changed(&mut self) {
        if self.news == IsNew::No {
            self.news = IsNew::Yes;
        }
    }
}

/// What the window tells the pane.
pub enum Tell {
    Input(Vec<u8>),
    Resize(Size),
}

#[derive(Clone)]
pub struct Pane {
    shown: Arc<Mutex<Shown>>,
    tell: mpsc::UnboundedSender<Tell>,
}

/// When the window can draw.
enum Draws {
    Now,
    /// After so many bytes: the picture of the screen comes in pieces.
    AfterPicture(u64),
    /// The program is in the middle of drawing. Not later than this.
    Held(Instant),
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
        let opened = Pane {
            shown: Arc::new(Mutex::new(Shown {
                contact: Contact::Connecting,
                screen,
                news: IsNew::Yes,
            })),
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
            shown.news = IsNew::Yes;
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
            () = send(input, told) => String::new(),
        }
    }

    async fn read(&self, mut output: Output) -> Result<String, kea_term::Error> {
        let mut draws = Draws::Now;
        loop {
            let until = match draws {
                Draws::Held(until) => Some(until),
                Draws::Now | Draws::AfterPicture(_) => None,
            };
            let news = tokio::select! {
                news = output.next() => news,
                () = sleep_until(until.unwrap_or_else(Instant::now)), if until.is_some() => {
                    draws = Draws::Now;
                    self.draw();
                    continue;
                }
            };
            match news {
                Err(lost) => return Ok(format!("Not connected: {lost}")),
                Ok(News::Screen { size, bytes, .. }) => {
                    let mut screen = Screen::new(size.cols.get(), size.rows.get())?;
                    screen.set_colors(&self.colors)?;
                    let mut shown = lock(&self.shown);
                    (shown.screen, shown.contact) = (screen, Contact::Showing);
                    draws = match bytes {
                        0 => Draws::Now,
                        bytes => Draws::AfterPicture(bytes),
                    };
                    shown.news = IsNew::NotYet;
                }
                Ok(News::Output(bytes)) => {
                    let mut shown = lock(&self.shown);
                    // The server answers what a program asks its terminal.
                    let _answers = shown.screen.write(&bytes);
                    draws = match draws {
                        Draws::AfterPicture(left) if left > bytes.len() as u64 => {
                            Draws::AfterPicture(left - bytes.len() as u64)
                        }
                        draws if shown.screen.is_held()? => match draws {
                            Draws::Held(until) => Draws::Held(until),
                            _ => Draws::Held(Instant::now() + LONGEST_HOLD),
                        },
                        _ => Draws::Now,
                    };
                    if !matches!(draws, Draws::Now) {
                        shown.news = IsNew::NotYet;
                    }
                }
                Ok(News::Size(size)) => {
                    let mut shown = lock(&self.shown);
                    let cell = (size.cell_width, size.cell_height);
                    // As above.
                    let _answers = (shown.screen).resize(size.cols.get(), size.rows.get(), cell)?;
                }
                Ok(News::Ended(exit)) => {
                    return Ok(match exit {
                        Exit::Code(code) => format!("The program ended with code {code}."),
                        Exit::Signal(signal) => {
                            format!("The program was ended by signal {signal}.")
                        }
                        Exit::Unknown => "The program ended, and nobody saw how.".to_owned(),
                    });
                }
                Ok(News::Over { why, .. }) => return Ok(format!("Not connected: {why}")),
                Ok(News::InputDropped { .. }) => {}
            }
            match draws {
                Draws::Now => self.draw(),
                Draws::AfterPicture(_) | Draws::Held(_) => {}
            }
        }
    }

    /// Wakes the window once for all that comes until it draws.
    fn draw(&self) {
        if std::mem::replace(&mut lock(&self.shown).news, IsNew::Yes) != IsNew::Yes {
            (self.wake)();
        }
    }
}

/// Until the window is gone.
async fn send(mut input: Input, mut told: mpsc::UnboundedReceiver<Tell>) {
    while let Some(tell) = told.recv().await {
        match tell {
            Tell::Input(bytes) => input.send(&bytes).await,
            Tell::Resize(size) => input.resize(size),
        }
    }
}
