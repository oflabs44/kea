//! A terminal that this client shows: what comes from it, and what goes to it. The windows of
//! "Streams" in `docs/protocol.md` are kept here.

use std::sync::Arc;

use kea_protocol::client::{StreamId, TELL_AFTER, Tell, WINDOW};
use kea_protocol::rpc::Reason;
use kea_protocol::worker::{Exit, Size};
use tokio::sync::{mpsc, watch};

use crate::Error;
use crate::task::{Job, Shared};

/// Nothing goes between the two halves, so one can wait while the other works. The stream ends when
/// both are dropped.
pub struct Stream {
    pub output: Output,
    pub input: Input,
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

impl Output {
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

    /// Asks for the whole screen again.
    pub fn show(&self) {
        let stream = self.open.id;
        let _ = (self.open.jobs).send(Job::Tell(Tell::Show { stream }));
    }
}
