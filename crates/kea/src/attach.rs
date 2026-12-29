//! `kea attach`: shows the terminal of a pane in the terminal that this runs in. The stream is that
//! of `kea-client`. Here is only what a terminal of a person needs: raw mode, the key that
//! detaches, and a way back at every exit.

mod filter;
mod keys;
mod tty;

use std::ffi::OsString;
use std::time::Duration;

use kea_client::{
    Error, Exit, Link, Machine, News, PaneName, Reason, Refused, Size, Status, Stream,
};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until};

use crate::cli::{Done, Failure, Line, by_hand, clean, clean_lines, exit_code, how_it_ended};
use filter::Filter;
use keys::{Keys, Typed};
use tty::Tty;
pub use tty::is_typed;

pub const HELP: &str = "\
Shows the terminal of a pane here, and sends what you type to its program.

Usage: kea attach <pane>

Ctrl+Q twice, within half a second, detaches: the program goes on. One Ctrl+Q
goes to the program after that time.

The pane takes the size of this terminal. When another client uses the pane, it
gets the size of that one, and this shows nothing until you press a key here.

When the connection to another machine is lost, this says so and connects again.
What you type until then goes nowhere, and is not sent later.

Options:
  --on <machine>    A pane of another machine: see 'kea --help'
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help

Exit codes: 0 detached, or else how the program ended: its own code, or 128 and
the number of the signal. 125 when Kea could not do it, or lost the server.
";

/// How long a pane can have another size before this says so. Its new size needs some ms.
const SHORTLY: Duration = Duration::from_millis(300);

/// What this shows.
enum View {
    Shows,
    /// The pane has another size than this terminal. It is still shown until this moment.
    Resizes(Instant),
    /// Another client uses the pane, with its own size. Its output would be garbage here.
    Elsewhere,
}

enum End {
    Detached,
    Ended(Exit),
    Over(Reason, String),
    Lost(Error),
    /// Somebody wants this process to end.
    Signal(i32),
    /// The terminal of the person is gone.
    NoTerminal,
}

/// What the words after `attach` say. `is_far`: the pane is on another machine.
pub fn read(words: &[OsString], is_far: bool) -> Result<PaneName, String> {
    let usage = |why: String| format!("{why}\nUsage: kea attach <pane>");
    let own = std::env::var("KEA_PANE");
    match words {
        [] if is_far => Err(usage(
            "<pane> is missing: with '--on' it is one of the other machine".to_owned(),
        )),
        [] => own
            .map(PaneName::Text)
            .map_err(|_| usage("<pane> is missing, and this is not a pane of Kea".to_owned())),
        [word] => {
            let text = word.to_str().unwrap_or_default();
            match text {
                "" => Err(usage("<pane> is empty, or not UTF-8".to_owned())),
                text => Ok(kea_client::words::pane(
                    text,
                    crate::cli::caller(is_far).pane.as_ref(),
                )),
            }
        }
        [_, extra, ..] => Err(usage(format!("unknown argument '{}'", extra.display()))),
    }
}

/// Before anything is done, such as the start of a server.
pub fn check(words: &[OsString], is_far: bool) -> Result<(), Failure> {
    read(words, is_far).map_err(Failure::Usage)?;
    match tty::is_there() {
        true => Ok(()),
        false => Err(Failure::Usage(
            "'kea attach' needs a terminal for its input and its output. For the text of a pane: \
             kea capture <pane>"
                .to_owned(),
        )),
    }
}

/// Attaches, and gives how it ended when the terminal is back as it was. A lost connection to another
/// machine comes back.
pub async fn run(mut line: Line, pane: PaneName) -> Result<Done, Error> {
    let cannot = |e| Error::Lost(format!("cannot use this terminal: {e}"));
    let mut tty = Tty::open().map_err(cannot)?;
    let from = std::env::var("KEA_PANE").ok();
    let pane = crate::cli::numbered(&line, pane).await?;
    let stream = (line.connection())
        .attach(pane.clone(), Some(tty.size()), from.clone())
        .await?;
    // Before the terminal changes, so that no signal finds it changed.
    let mut signals = Signals::new().map_err(cannot)?;
    tty.enter().map_err(cannot)?;
    let mut attached = Attached {
        size: tty.size(),
        tty: &mut tty,
        stream,
        filter: Filter::default(),
        keys: Keys::default(),
        view: View::Shows,
        picture: 0,
        out: Vec::new(),
    };
    let end = loop {
        let end = attached.go(&mut signals).await;
        let (link, lost) = match (end, line) {
            (End::Lost(error), Line::There(link)) if error.is_lost() => (link, error),
            (End::Over(Reason::Stopped, why), Line::There(link)) => {
                (link, refused(Reason::Stopped, why))
            }
            (end, _) => break end,
        };
        line = match attached.away(&mut signals, *link, lost, &pane, &from).await {
            Ok(link) => Line::There(Box::new(link)),
            Err(end) => break end,
        };
    };
    // The filter counts what it passed, so the terminal must have all of that.
    let mut last = std::mem::take(&mut attached.out);
    last.extend(attached.filter.restart());
    tty.leave(&last);
    match end {
        End::Detached => Ok(Done::said("Detached. The program goes on.\n")),
        End::Ended(exit) => Ok(Done {
            text: format!("The program {}.\n", how_it_ended(exit)),
            code: exit_code(exit),
        }),
        End::Over(reason, why) => Err(refused(reason, why)),
        End::Lost(error) => Err(error),
        End::Signal(signal) => Ok(Done {
            text: String::new(),
            code: exit_code(Exit::Signal(signal)),
        }),
        End::NoTerminal => Ok(Done {
            text: String::new(),
            code: exit_code(Exit::Signal(libc::SIGHUP)),
        }),
    }
}

fn refused(reason: Reason, why: String) -> Error {
    Error::Refused(Refused {
        id: None,
        reason,
        cause: None,
        why,
    })
}

struct Signals {
    resized: Signal,
    stop: Signal,
    ends: [(i32, Signal); 4],
}

impl Signals {
    fn new() -> std::io::Result<Signals> {
        let end = |kind: SignalKind| Ok::<_, std::io::Error>((kind.as_raw_value(), signal(kind)?));
        Ok(Signals {
            resized: signal(SignalKind::window_change())?,
            stop: signal(SignalKind::from_raw(libc::SIGTSTP))?,
            ends: [
                end(SignalKind::hangup())?,
                end(SignalKind::interrupt())?,
                end(SignalKind::terminate())?,
                end(SignalKind::quit())?,
            ],
        })
    }
}

/// The first of them that comes.
async fn any(ends: &mut [(i32, Signal); 4]) -> i32 {
    let [(a, hup), (b, int), (c, term), (d, quit)] = ends;
    tokio::select! {
        _ = hup.recv() => *a,
        _ = int.recv() => *b,
        _ = term.recv() => *c,
        _ = quit.recv() => *d,
    }
}

struct Attached<'a> {
    tty: &'a mut Tty,
    stream: Stream,
    filter: Filter,
    keys: Keys,
    view: View,
    /// The size of this terminal, as the server knows it.
    size: Size,
    /// How many bytes of the picture are still to come.
    picture: u64,
    /// What the terminal did not take yet. Only then comes more from the server, so that a slow
    /// terminal gets a new picture, and not all that it missed.
    out: Vec<u8>,
}

impl Attached<'_> {
    async fn go(&mut self, signals: &mut Signals) -> End {
        let Signals {
            resized,
            ends,
            // Taken and not looked at, or the shell would come back to a terminal in raw mode. Ctrl+Z
            // is a key for the program.
            stop: _stop,
        } = signals;
        loop {
            let until = match self.view {
                View::Resizes(until) => Some(until),
                View::Shows | View::Elsewhere => None,
            };
            let moment = [until, self.keys.until()].into_iter().flatten().min();
            let Attached {
                tty, stream, out, ..
            } = self;
            let typed = async {
                let room = stream.input.room().await;
                tty.read(room).await
            };
            tokio::select! {
                signal = any(ends) => return End::Signal(signal),
                written = tty.write(out), if !out.is_empty() => match written {
                    Ok(some) => drop(out.drain(..some)),
                    Err(_) => return End::NoTerminal,
                },
                news = stream.output.next(), if out.is_empty() => match news {
                    Ok(news) => match self.show(news) {
                        Ok(bytes) => self.out = bytes,
                        Err(end) => return end,
                    },
                    Err(error) => return End::Lost(error),
                },
                typed = typed => match typed {
                    Ok(bytes) if !bytes.is_empty() => {
                        if let Err(end) = self.typed(&bytes).await {
                            return end;
                        }
                    }
                    _ => return End::NoTerminal,
                },
                _ = resized.recv() => {
                    let size = self.tty.size();
                    if size != self.size {
                        self.size = size;
                        self.stream.input.resize(size);
                        self.view = View::Resizes(Instant::now() + SHORTLY);
                    }
                }
                () = sleep_until(moment.unwrap_or_else(Instant::now)), if moment.is_some() => {
                    let held = self.keys.late();
                    if let (Some(held), View::Shows | View::Resizes(_)) = (held, &self.view) {
                        self.stream.input.send(&held).await;
                    }
                    if until.is_some_and(|until| until <= Instant::now()) {
                        self.view = View::Elsewhere;
                        self.out.extend(self.filter.restart());
                        self.out.extend(tty::begin().bytes());
                        self.out.extend(tty::DRAWN);
                        self.out.extend(ELSEWHERE.as_bytes());
                    }
                }
            }
        }
    }

    /// Until there is a connection again. The person sees that there is none, and can leave. No key
    /// is kept for later: nobody would see what it does.
    async fn away(
        &mut self,
        signals: &mut Signals,
        link: Link,
        lost: Error,
        pane: &PaneName,
        from: &Option<String>,
    ) -> Result<Link, End> {
        let Signals { resized, ends, .. } = signals;
        (self.keys, self.picture) = (Keys::default(), 0);
        let machine = &link.machine().clone();
        let (tell, mut told) = watch::channel(format!("{lost}\nTrying again."));
        let asked = self.size;
        let back = async {
            let (mut link, mut lost) = (link, lost);
            loop {
                let back = link.again(lost, |status| {
                    if let Status::Waiting { pause, why, .. } = status {
                        let next = match why {
                            Error::SignInRefused(_) => by_hand(machine.name()),
                            _ => format!("The next try is in {} s.", pause.as_secs_f32()),
                        };
                        tell.send_replace(format!("{why}\n{next}"));
                    }
                });
                link = back.await?;
                let stream = (link.connection())
                    .attach(pane.clone(), Some(asked), from.clone())
                    .await;
                match stream {
                    // It was lost again, or that server just looks for its workers.
                    Err(why) if why.is_lost() || is_early(&why) => {
                        tell.send_replace(format!("{why}\nTrying again."));
                        lost = why;
                    }
                    stream => return stream.map(|stream| (link, stream)),
                }
            }
        };
        tokio::pin!(back);
        self.says_away(machine, &told.borrow());
        loop {
            let held = self.keys.until();
            let Attached { tty, out, .. } = &mut *self;
            tokio::select! {
                signal = any(ends) => return Err(End::Signal(signal)),
                written = tty.write(out), if !out.is_empty() => match written {
                    Ok(some) => drop(out.drain(..some)),
                    Err(_) => return Err(End::NoTerminal),
                },
                back = &mut back => {
                    let (link, stream) = back.map_err(|error| match error {
                        Error::Refused(refused) => End::Over(refused.reason, refused.why),
                        error => End::Lost(error),
                    })?;
                    self.stream = stream;
                    self.view = View::Shows;
                    self.keys = Keys::default();
                    if self.size != asked {
                        self.stream.input.resize(self.size);
                        self.view = View::Resizes(Instant::now() + SHORTLY);
                    }
                    return Ok(link);
                }
                typed = tty.read(4096) => match typed {
                    Ok(bytes) if !bytes.is_empty() => match self.keys.read(&bytes) {
                        Typed::Detach => return Err(End::Detached),
                        // One Ctrl+Q can be the first of two.
                        Typed::Keys(keys) if keys.is_empty() => {}
                        Typed::Keys(_) => self.out.push(BELL),
                    },
                    _ => return Err(End::NoTerminal),
                },
                () = sleep_until(held.unwrap_or_else(Instant::now)), if held.is_some() => {
                    if self.keys.late().is_some() {
                        self.out.push(BELL);
                    }
                }
                _ = resized.recv() => {
                    self.size = self.tty.size();
                    self.says_away(machine, &told.borrow());
                }
                Ok(()) = told.changed() => self.says_away(machine, &told.borrow_and_update()),
            }
        }
    }

    fn says_away(&mut self, machine: &Machine, why: &str) {
        self.out.extend(self.filter.restart());
        self.out.extend(tty::begin().bytes());
        self.out.extend(tty::DRAWN);
        let text = format!(
            "Not connected to {}. The program goes on there.\n{}\n\
             What you type now is not sent. Ctrl+Q twice leaves.\n",
            machine.name(),
            clean_lines(why)
        );
        self.out.extend(text.replace('\n', "\r\n").bytes());
    }

    /// What the terminal gets for this.
    fn show(&mut self, news: News) -> Result<Vec<u8>, End> {
        let mut out = Vec::new();
        match news {
            News::Screen { size, bytes, .. } => {
                self.sized(size);
                if let View::Shows | View::Resizes(_) = self.view {
                    out.extend(self.filter.restart());
                    out.extend(tty::begin().bytes());
                }
                self.picture = bytes;
                if bytes == 0 {
                    out.extend(tty::DRAWN);
                }
            }
            News::Output(bytes) => {
                if let View::Shows | View::Resizes(_) = self.view {
                    let picture = (bytes.len() as u64).min(self.picture);
                    let (first, rest) = bytes.split_at(picture as usize);
                    self.filter.pass(first, &mut out);
                    self.picture -= picture;
                    if picture > 0 && self.picture == 0 {
                        out.extend(tty::DRAWN);
                    }
                    self.filter.pass(rest, &mut out);
                }
            }
            News::Size(size) => {
                self.sized(size);
                if size == self.size {
                    // What came for another size is wrong here.
                    self.stream.output.show();
                }
            }
            News::Ended(exit) => return Err(End::Ended(exit)),
            News::Over { reason, why } => return Err(End::Over(reason, why)),
            News::InputDropped { .. } => out.push(BELL),
        }
        Ok(out)
    }

    /// The pane has this size now.
    fn sized(&mut self, size: Size) {
        let is_ours = (size.cols, size.rows) == (self.size.cols, self.size.rows);
        self.view = match self.view {
            _ if is_ours => View::Shows,
            View::Shows => View::Resizes(Instant::now() + SHORTLY),
            View::Resizes(until) => View::Resizes(until),
            View::Elsewhere => View::Elsewhere,
        };
    }

    async fn typed(&mut self, bytes: &[u8]) -> Result<(), End> {
        match self.keys.read(bytes) {
            Typed::Detach => return Err(End::Detached),
            // One Ctrl+Q can be the first of two.
            Typed::Keys(keys) if keys.is_empty() => {}
            // It only brings the pane back here. The person did not see what it would do.
            Typed::Keys(_) if matches!(self.view, View::Elsewhere) => {
                self.view = View::Resizes(Instant::now() + SHORTLY);
                self.stream.input.resize(self.size);
            }
            // There is room for what was read. What was held before is some bytes, and waits.
            Typed::Keys(keys) => self.stream.input.send(&keys).await,
        }
        Ok(())
    }
}

/// As terminals do when they cannot take a key.
const BELL: u8 = 7;

/// A server that just started can still look for the worker of the pane.
fn is_early(why: &Error) -> bool {
    matches!(why, Error::Refused(refused) if refused.reason == Reason::NoAnswer)
}

const ELSEWHERE: &str = "Another client uses this pane, with another size.\r\n\
    Press a key to use it here. Ctrl+Q twice detaches.\r\n";

/// Why this could not begin or go on, for a person.
pub fn failed(error: Error) -> Failure {
    match error {
        Error::Refused(refused) => Failure::Refused(refused.reason, clean(&refused.why)),
        error => error.into(),
    }
}
