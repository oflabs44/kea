//! The picture of an editor pane, as two halves like those of a terminal ([`crate::pane`]). The [`Reader`] is
//! on the thread of the connection, and the window has the [`Pane`].

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kea_client::{
    Clipboard, Connection, Draws, EditorRoom, EditorStream, Error, News, Output, PaneId, PaneName,
    Reason, Register, Wish,
};
use kea_nvim::input::Input;
use kea_nvim::screen::Screen;
use kea_nvim::view::Follower;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep_until, timeout};

use crate::link::Wake;
use crate::pane::{Contact, Half, INPUT_DROPPED, SIZES, Stop, unsure};

/// Neovim waits no longer for the clipboard.
const PASTE: Duration = Duration::from_secs(2);

/// Another pane of the same Neovim can have it: there is one for a project.
const BUSY: &str = "Some of the input did not reach Neovim: it is busy, or in the middle of a command in another pane.";

pub struct Shown {
    pub contact: Contact,
    follower: Follower,
    picture: Picture,
    /// The window has not drawn all of it.
    pub is_new: bool,
    /// What went wrong last, for a person. It goes when somebody types.
    pub trouble: Option<String>,
    /// What Neovim wants of the window, in this order.
    pub asks: Vec<Asks>,
}

/// `Coming` becomes `Whole` with the first `flush`, and after that each message ends with one. Another
/// stream begins with `Coming` again.
#[derive(Clone, Copy, PartialEq)]
enum Picture {
    Coming,
    Whole,
}

/// What Neovim wants of the person, or of the clipboard of the machine that one sits at.
pub enum Asks {
    Copy(Register, String),
    /// Without an answer, it pastes nothing.
    Paste(Register, oneshot::Sender<String>),
    /// These files have text that is not saved, and the panes shall close.
    Close {
        panes: Vec<PaneId>,
        files: Vec<String>,
        buffers: Vec<u64>,
    },
}

impl Shown {
    /// `None`: only a part of it is here, so what the window drew before stays.
    /// With it comes how far each grid scrolled since the last time.
    pub fn picture(&mut self) -> Option<(&Screen, BTreeMap<u64, i64>)> {
        if self.picture == Picture::Coming {
            return None;
        }
        let scrolled = self.follower.take_scrolled();
        Some((self.follower.screen(), scrolled))
    }
}

/// The half of the window. With it, the stream ends.
pub struct Pane {
    shown: Arc<Mutex<Shown>>,
    tell: mpsc::UnboundedSender<Input>,
    room: watch::Sender<Option<EditorRoom>>,
}

/// The half that reads.
pub struct Reader {
    shown: Arc<Mutex<Shown>>,
    told: mpsc::UnboundedReceiver<Input>,
    room: watch::Receiver<Option<EditorRoom>>,
}

pub fn halves() -> (Pane, Reader) {
    let shown = Arc::new(Mutex::new(Shown {
        contact: Contact::Connecting,
        follower: Follower::default(),
        picture: Picture::Coming,
        is_new: true,
        trouble: None,
        asks: Vec::new(),
    }));
    let (tell, told) = mpsc::unbounded_channel();
    let (room, rooms) = watch::channel(None);
    let reader = Reader {
        shown: shown.clone(),
        told,
        room: rooms,
    };
    (Pane { shown, tell, room }, reader)
}

impl Pane {
    pub fn shown(&self) -> MutexGuard<'_, Shown> {
        lock(&self.shown)
    }

    pub fn send(&self, input: Input) {
        // When the stream has ended, the window says why.
        let _ = self.tell.send(input);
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
    pub fn resize(&self, room: EditorRoom) {
        self.room.send_replace(Some(room));
    }
}

#[cfg(test)]
impl Reader {
    /// What somebody typed so far.
    pub fn heard(&mut self) -> Vec<Input> {
        std::iter::from_fn(|| self.told.try_recv().ok()).collect()
    }

    /// An empty picture. `is_current`: Neovim has its keys in this pane.
    pub fn draws(&self, is_current: bool) {
        let pane = kea_nvim::screen::Pane {
            grid: None,
            is_current,
            waits: false,
            records: None,
        };
        let picture = kea_nvim::view::View::new(1, true).picture(&Screen::default(), pane);
        let mut shown = lock(&self.shown);
        assert!(shown.follower.push(&picture).unwrap());
        shown.picture = Picture::Whole;
        shown.contact = Contact::Showing;
        shown.is_new = true;
    }

    /// Somebody closes these panes, and this file has text that is not saved.
    pub fn wants_to_close(&self, panes: &[u64], file: &str) {
        let mut shown = lock(&self.shown);
        shown.asks.push(Asks::Close {
            panes: panes.iter().map(|id| PaneId(*id)).collect(),
            files: vec![file.to_owned()],
            buffers: vec![7],
        });
        shown.is_new = true;
    }

    /// Neovim asks for the clipboard.
    pub fn asks(&self) -> oneshot::Receiver<String> {
        let (answer, text) = oneshot::channel();
        let mut shown = lock(&self.shown);
        shown.asks.push(Asks::Paste(Register::Clipboard, answer));
        shown.is_new = true;
        text
    }
}

fn lock(shown: &Mutex<Shown>) -> MutexGuard<'_, Shown> {
    shown.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Half for Reader {
    async fn has_size(&mut self) -> bool {
        self.room.wait_for(Option::is_some).await.is_ok()
    }

    async fn misses(&mut self) -> bool {
        self.told.recv().await.is_some()
    }

    async fn show(
        &mut self,
        connection: &Connection,
        pane: PaneId,
        wake: &Wake,
    ) -> Result<Stop, Error> {
        let room = *self.room.borrow_and_update();
        let stream = connection
            .attach_editor(PaneName::Id(pane), room, vec![Draws::CommandLine])
            .await?;
        let EditorStream {
            output,
            mut input,
            clipboard,
        } = stream;
        let holds = AtomicBool::new(false);
        let Reader { shown, told, room } = self;
        // Apart: input can wait until Neovim has read the clipboard, and neither must hold up the output.
        let stop = tokio::select! {
            stop = read(shown, wake, output) => stop,
            () = send(&mut input, told, room, &holds) => Stop::Over(String::new()),
            () = share(shown, wake, clipboard) => Stop::Over(String::new()),
        };
        if matches!(stop, Stop::Lost)
            && let Some(says) = unsure(&holds, &input)
        {
            self.trouble(says);
            wake();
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

async fn read(all: &Mutex<Shown>, wake: &Wake, mut output: Output) -> Stop {
    loop {
        let news = output.next().await;
        let mut shown = lock(all);
        let was_new = shown.is_new;
        match news {
            Err(_) => return Stop::Lost,
            Ok(News::Screen { .. }) => {
                shown.follower.begin();
                shown.picture = Picture::Coming;
            }
            Ok(News::Output(bytes)) => {
                #[cfg(feature = "timing")]
                crate::timing::came();
                match shown.follower.push(&bytes) {
                    Ok(true) => {
                        shown.picture = Picture::Whole;
                        shown.contact = Contact::Showing;
                        shown.is_new = true;
                    }
                    Ok(false) => {}
                    Err(why) => return Stop::Over(format!("Kea cannot read the picture: {why}")),
                }
            }
            Ok(News::Over { reason, why }) => {
                return match reason {
                    // The connection ends right after it.
                    Reason::Stopped => Stop::Lost,
                    // The server lost its connection to this Neovim, which can still run.
                    Reason::NoAnswer => Stop::Again(why),
                    Reason::Ended => Stop::Over(format!("{why}.")),
                    _ => Stop::Over(format!("Not connected: {why}")),
                };
            }
            Ok(News::InputDropped { reason, .. }) => {
                let says = match reason {
                    Reason::NoAnswer => BUSY,
                    _ => INPUT_DROPPED,
                };
                shown.trouble = Some(says.to_owned());
                shown.is_new = true;
            }
            // Of terminals.
            Ok(News::Size(_) | News::Ended(_)) => {}
        }
        // Once for all that comes until the window draws.
        let wakes = shown.is_new && !was_new;
        drop(shown);
        if wakes {
            wake();
        }
    }
}

/// Until the window is gone.
async fn send(
    input: &mut kea_client::Input,
    told: &mut mpsc::UnboundedReceiver<Input>,
    room: &mut watch::Receiver<Option<EditorRoom>>,
    holds: &AtomicBool,
) {
    let mut next = Instant::now();
    loop {
        let resized = async {
            sleep_until(next).await;
            room.changed().await
        };
        tokio::select! {
            // A new size goes before what somebody types into it.
            biased;
            Ok(()) = resized => {
                if let Some(room) = *room.borrow_and_update() {
                    input.resize_editor(room);
                }
                next = Instant::now() + SIZES;
            }
            typed = told.recv() => {
                let Some(typed) = typed else { return };
                holds.store(true, Ordering::Relaxed);
                input.send_whole(typed.encode()).await;
                holds.store(false, Ordering::Relaxed);
            }
        }
    }
}

/// Gives the window what Neovim wants of it, and Neovim the answers.
async fn share(all: &Mutex<Shown>, wake: &Wake, mut clipboard: Clipboard) {
    while let Some(wish) = clipboard.next().await {
        let ask = |asks| {
            let mut shown = lock(all);
            shown.asks.push(asks);
            shown.is_new = true;
            drop(shown);
            wake();
        };
        match wish {
            Wish::Copy { register, text } => ask(Asks::Copy(register, text)),
            Wish::Close {
                panes,
                files,
                buffers,
            } => ask(Asks::Close {
                panes,
                files,
                buffers,
            }),
            Wish::Paste { paste, register } => {
                let (answer, text) = oneshot::channel();
                ask(Asks::Paste(register, answer));
                let text = timeout(PASTE, text).await;
                clipboard.give(paste, text.ok().and_then(Result::ok).unwrap_or_default());
            }
        }
    }
    // The output says why the stream ended.
    std::future::pending().await
}
