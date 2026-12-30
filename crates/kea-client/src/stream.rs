//! A terminal that this client shows: what comes from it, and what goes to it. The windows of
//! "Streams" in `docs/protocol.md` are kept here.

use std::sync::Arc;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use kea_protocol::client::{
    Ask, EARLIER_ROWS, Earlier, EditorRoom, ImagePiece, Register, StreamId, TELL_AFTER, Tell,
    WINDOW,
};
use kea_protocol::rpc::Reason;
use kea_protocol::worker::{Exit, Size};
use tokio::sync::{mpsc, oneshot, watch};

use crate::Error;
use crate::task::{self, Job, Shared};

/// More than the PNG of any image that a terminal takes.
const MOST_IMAGE: usize = 64 << 20;

/// Nothing goes between the two halves, so one can wait while the other works. The stream ends when
/// both are dropped.
pub struct Stream {
    pub output: Output,
    pub input: Input,
}

/// An editor that this client shows. Its output is the picture as `kea_nvim::view::Follower` reads it:
/// each [`News::Screen`] begins a new one. Each input is one `kea_nvim::input::Input`, sent with
/// [`Input::send_whole`].
pub struct EditorStream {
    pub output: Output,
    pub input: Input,
    pub clipboard: Clipboard,
}

/// What Neovim wants of the person: mostly of their clipboard.
#[derive(Debug, PartialEq, Eq)]
pub enum Wish {
    /// Put this there.
    Copy { register: Register, text: String },
    /// Say what is there, with [`Clipboard::give`]. Neovim waits for it, for 2 seconds at most.
    Paste { paste: u64, register: Register },
    /// Show its quickfix or location list, with [`crate::PickSource::List`].
    List,
    /// Open this in the browser. Check it: it comes from a file.
    Link(String),
}

pub struct Clipboard {
    open: Arc<Open>,
    wishes: mpsc::UnboundedReceiver<Wish>,
}

impl Clipboard {
    /// `None`: the stream is over.
    pub async fn next(&mut self) -> Option<Wish> {
        self.wishes.recv().await
    }

    /// The answer to [`Wish::Paste`]. Empty when there is no text, or the person does not give it.
    pub fn give(&self, paste: u64, text: String) {
        let stream = self.open.id;
        let pasted = Tell::Pasted {
            stream,
            paste,
            text,
        };
        let _ = self.open.jobs.send(Job::Tell(pasted));
    }
}

/// What comes from a terminal, in this order.
#[derive(Debug, PartialEq, Eq)]
pub enum News {
    /// An empty terminal of this size begins, in the place of all before. The next `bytes` of the
    /// output are the picture of its screen.
    Screen {
        size: Size,
        bytes: u64,
        lost: bool,
    },
    Output(Vec<u8>),
    /// The output that comes now is for this size.
    Size(Size),
    /// The program ended. What still has its terminal open can go on writing.
    Ended(Exit),
    /// Input did not reach the program.
    InputDropped {
        bytes: u64,
        reason: Reason,
    },
    /// Nothing comes any more.
    Over {
        reason: Reason,
        why: String,
    },
}

/// A stream that the server knows. It ends with this.
pub struct Open {
    pub id: StreamId,
    pub jobs: mpsc::UnboundedSender<Job>,
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = self.jobs.send(Job::Drop(self.id));
    }
}

pub struct Output {
    open: Arc<Open>,
    news: mpsc::UnboundedReceiver<News>,
    shared: Arc<Shared>,
    /// All bytes that were given out, and those that the server knows of.
    given: u64,
    told: u64,
}

/// Asks for the rows of a terminal from before a picture.
pub struct Before {
    open: Arc<Open>,
    shared: Arc<Shared>,
}

impl Before {
    /// Asks for the whole screen again.
    pub fn show(&self) {
        let stream = self.open.id;
        let _ = (self.open.jobs).send(Job::Tell(Tell::Show { stream }));
    }

    /// One part. `picture`: the number of a [`News::Screen`] of this stream, from 1. `part`: how many parts of it
    /// came before this one.
    pub async fn next(&self, picture: u64, part: u64) -> Result<Earlier, Error> {
        let ask = Ask::Earlier {
            stream: self.open.id,
            picture,
            part,
            rows: EARLIER_ROWS,
        };
        let (answer, answered) = oneshot::channel();
        let _ = self.open.jobs.send(Job::Ask(ask, answer));
        task::read(
            answered
                .await
                .unwrap_or_else(|_| Err(self.shared.ended()))?,
        )
    }

    /// The PNG of an image that a picture of this stream names, or the file of one that `image.list` names. In pieces,
    /// so that no key waits long behind it.
    /// `None`: what came is not one.
    pub async fn image(&self, name: String) -> Result<Option<Vec<u8>>, Error> {
        let mut png = Vec::new();
        loop {
            let ask = Ask::Image {
                stream: self.open.id,
                name: name.clone(),
                from: png.len() as u64,
            };
            let (answer, answered) = oneshot::channel();
            let _ = self.open.jobs.send(Job::Ask(ask, answer));
            let answered = answered.await;
            let piece = answered.unwrap_or_else(|_| Err(self.shared.ended()))?;
            let piece: ImagePiece = task::read(piece)?;
            let Ok(bytes) = BASE64_STANDARD.decode(piece.bytes) else {
                return Ok(None);
            };
            let is_whole = piece.more == 0;
            if (bytes.is_empty() && !is_whole) || png.len() + bytes.len() > MOST_IMAGE {
                return Ok(None);
            }
            png.extend(bytes);
            if is_whole {
                return Ok(Some(png));
            }
        }
    }
}

pub struct Input {
    open: Arc<Open>,
    sent: u64,
    /// All bytes that the server took.
    taken: watch::Receiver<u64>,
}

impl Stream {
    pub(crate) fn new(
        open: Open,
        news: mpsc::UnboundedReceiver<News>,
        taken: watch::Receiver<u64>,
        shared: Arc<Shared>,
    ) -> Stream {
        let open = Arc::new(open);
        Stream {
            output: Output {
                open: open.clone(),
                news,
                shared,
                given: 0,
                told: 0,
            },
            input: Input {
                open,
                sent: 0,
                taken,
            },
        }
    }
}

impl EditorStream {
    pub(crate) fn new(stream: Stream, wishes: mpsc::UnboundedReceiver<Wish>) -> EditorStream {
        let Stream { output, input } = stream;
        let clipboard = Clipboard {
            open: input.open.clone(),
            wishes,
        };
        EditorStream {
            output,
            input,
            clipboard,
        }
    }
}

impl Output {
    pub fn before(&self) -> Before {
        Before {
            open: self.open.clone(),
            shared: self.shared.clone(),
        }
    }

    /// Asks for the whole screen again.
    pub fn show(&self) {
        let stream = self.open.id;
        let _ = (self.open.jobs).send(Job::Tell(Tell::Show { stream }));
    }

    /// The next news. Whoever asks for it is done with the output before, so the server can send
    /// more. It can be dropped at any moment without losing anything.
    pub async fn next(&mut self) -> Result<News, Error> {
        if self.given - self.told >= TELL_AFTER {
            self.told = self.given;
            let (stream, bytes) = (self.open.id, self.given);
            let _ = self
                .open
                .jobs
                .send(Job::Tell(Tell::Taken { stream, bytes }));
        }
        let news = self.news.recv().await.ok_or_else(|| self.shared.ended())?;
        if let News::Output(bytes) = &news {
            self.given += bytes.len() as u64;
        }
        Ok(news)
    }
}

impl Input {
    /// How many bytes the server can take now. It waits until there are some.
    pub async fn room(&mut self) -> usize {
        let sent = self.sent;
        let taken = self
            .taken
            .wait_for(|taken| sent - taken.min(&sent) < WINDOW);
        // Copied at once: the borrow would keep this future on one thread.
        let taken = taken.await.map(|taken| *taken).ok();
        match taken {
            Some(taken) => (WINDOW - (sent - taken.min(sent))) as usize,
            // The stream is over, which the other half tells.
            None => std::future::pending().await,
        }
    }

    /// Waits until the server took all but fewer than so many bytes of what was sent.
    pub async fn all_but(&mut self, bytes: u64) {
        let sent = self.sent;
        // When the stream is over, the other half tells.
        let _ = (self.taken.wait_for(|taken| sent - taken.min(&sent) < bytes)).await;
    }

    /// Sends this to the program, as far as the server has room, and waits for more. When it is
    /// dropped before its end, only a part was sent.
    pub async fn send(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let (now, later) = bytes.split_at(bytes.len().min(self.room().await));
            let _ = (self.open.jobs).send(Job::Input(self.open.id, now.to_vec()));
            self.sent += now.len() as u64;
            bytes = later;
        }
    }

    /// Sends one input of an editor, in one frame. It waits until the server has room for all of it, so it
    /// must be shorter than the window: cut a long paste into pieces.
    pub async fn send_whole(&mut self, bytes: Vec<u8>) {
        let (sent, len) = (self.sent, bytes.len() as u64);
        let has_room = |taken: &u64| sent + len - taken.min(&sent) <= WINDOW;
        if self.taken.wait_for(has_room).await.is_err() {
            // The stream is over, which the other half tells.
            return;
        }
        let _ = self.open.jobs.send(Job::Input(self.open.id, bytes));
        self.sent += len;
    }

    /// The client has a new size for an editor.
    pub fn resize_editor(&self, room: EditorRoom) {
        let stream = self.open.id;
        let _ = (self.open.jobs).send(Job::Tell(Tell::ResizeEditor { stream, room }));
    }

    /// Whether the server took all that was sent. When the connection ends before that, nobody knows if
    /// the program got the rest.
    pub fn is_taken(&self) -> bool {
        *self.taken.borrow() >= self.sent
    }

    /// The client has a new size.
    pub fn resize(&self, size: Size) {
        let stream = self.open.id;
        let _ = (self.open.jobs).send(Job::Tell(Tell::Resize { stream, size }));
    }
}
