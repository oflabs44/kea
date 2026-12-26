//! The script lives in a child. Only raw answers cross this boundary. The window still reads
//! and checks them exactly as the headless check does, on a thread of this pane's own.

use std::io::{self, BufRead, Read, Write};
use std::process::{ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::runtime::{Builder, Runtime};

use super::engine::{Engine, MOST_SAID};

// A JSON string can need six bytes for a single control character.
const LINE: usize = 6 * MOST_SAID + 128;
const REQUEST: usize = 32 << 20;
/// The window does not wait for it, so it has room for a busy machine.
const LIMIT: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize)]
enum Reply {
    Said(String),
    Wrong(String),
    Dead(String),
}

/// The reader must be able to end the whole child on EOF even while the engine is stuck.
/// Both Linux and macOS close the window's end of the pipe on a crash.
pub fn run() -> ExitCode {
    let (send, receive) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut line = Vec::new();
            if input
                .by_ref()
                .take(REQUEST as u64)
                .read_until(b'\n', &mut line)
                .is_err()
                || line.last() != Some(&b'\n')
                || send.try_send(line).is_err()
            {
                std::process::exit(0);
            }
        }
    });
    let mut engine = None;
    for line in receive {
        let Ok((what, text)) = serde_json::from_slice::<(String, Option<String>)>(&line) else {
            return ExitCode::FAILURE;
        };
        let answer = match (&mut engine, what.as_str(), text) {
            (None, "start", Some(code)) => Engine::start(&code).map(|new| {
                engine = Some(new);
                String::new()
            }),
            (Some(engine), "draw" | "event" | "save" | "restore" | "shown", arg) => {
                engine.query(&what, arg)
            }
            _ => return ExitCode::FAILURE,
        };
        let reply = match answer {
            Ok(text) => Reply::Said(text),
            Err(why) if engine.as_ref().is_some_and(Engine::is_dead) => Reply::Dead(why),
            Err(why) => Reply::Wrong(why),
        };
        let mut out = io::stdout().lock();
        if serde_json::to_writer(&mut out, &reply).is_err()
            || out.write_all(b"\n").is_err()
            || out.flush().is_err()
        {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

// In a unit test current_exe is the Rust test runner, not main.rs.
#[test]
#[ignore]
fn child() {
    std::process::exit(if run() == ExitCode::SUCCESS { 0 } else { 1 });
}

#[allow(unsafe_code)]
fn no_core(command: &mut Command) {
    // As in the server: on Linux 1 also stops the program that collects core dumps.
    let bytes = u64::from(cfg!(target_os = "linux"));
    let limit = libc::rlimit {
        rlim_cur: bytes,
        rlim_max: bytes,
    };
    // SAFETY: Between fork and exec only setrlimit reads the copied limit. It needs no locks on either system.
    unsafe {
        command.pre_exec(move || match libc::setrlimit(libc::RLIMIT_CORE, &limit) {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        });
    }
}

pub struct Pipe {
    runtime: Runtime,
    child: Child,
    write: ChildStdin,
    read: BufReader<ChildStdout>,
    state: Health,
}

enum Health {
    Alive,
    Dead,
    Failed(String),
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.runtime.block_on(self.child.wait());
    }
}

impl Pipe {
    /// The outer error: the program did not start, or did not answer. The inner one: the code is wrong.
    fn start(code: &str) -> Result<Result<Engine, String>, String> {
        let mut pipe = Self::open().map_err(|e| format!("cannot start the view: {e}"))?;
        let said = pipe.query("start", Some(code.to_owned()));
        match said {
            Err(why) if matches!(pipe.state, Health::Failed(_)) => Err(why),
            Err(why) => Ok(Err(why)),
            Ok(_) => Ok(Ok(Engine::Child(Box::new(pipe)))),
        }
    }

    fn open() -> io::Result<Self> {
        let runtime = Builder::new_current_thread().enable_all().build()?;
        // On Linux this is the program that runs now, also after an update replaced its file.
        let this = match cfg!(target_os = "linux") {
            true => "/proc/self/exe".into(),
            false => std::env::current_exe()?,
        };
        let mut command = Command::new(this);
        if cfg!(test) {
            command.args([
                "--exact",
                "view::process::child",
                "--ignored",
                "--nocapture",
            ]);
        } else {
            command.arg("--run-view");
        }
        no_core(&mut command);
        let mut child = {
            let _here = runtime.enter();
            command
                .env_clear()
                .kill_on_drop(true)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?
        };
        let write = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no input"))?;
        let read = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("no output"))?,
        );
        Ok(Self {
            runtime,
            child,
            write,
            read,
            state: Health::Alive,
        })
    }

    pub fn dead(&self) -> bool {
        !matches!(self.state, Health::Alive)
    }

    pub fn query(&mut self, what: &str, arg: Option<String>) -> Result<String, String> {
        let mut line = serde_json::to_vec(&(what, arg)).map_err(|e| e.to_string())?;
        line.push(b'\n');
        if line.len() > REQUEST {
            return Err("too much data for a view".to_owned());
        }
        let exchange = async {
            self.write.write_all(&line).await?;
            let mut bytes = Vec::new();
            (&mut self.read)
                .take(LINE as u64)
                .read_until(b'\n', &mut bytes)
                .await?;
            // The test runner writes a blank line and its count first.
            #[cfg(test)]
            if what == "start" && bytes == b"\n" {
                bytes.clear();
                (&mut self.read)
                    .take(128)
                    .read_until(b'\n', &mut bytes)
                    .await?;
                bytes.clear();
                (&mut self.read)
                    .take(LINE as u64)
                    .read_until(b'\n', &mut bytes)
                    .await?;
            }
            if bytes.last() != Some(&b'\n') {
                return Err(io::Error::other(if bytes.is_empty() {
                    "the program ended"
                } else {
                    "no complete line"
                }));
            }
            Ok(serde_json::from_slice::<Reply>(&bytes)?)
        };
        let why = match self
            .runtime
            .block_on(async { tokio::time::timeout(LIMIT, exchange).await })
        {
            Ok(Ok(Reply::Said(text))) if text.len() <= MOST_SAID => return Ok(text),
            Ok(Ok(Reply::Wrong(why))) if why.len() <= 8192 => return Err(why),
            Ok(Ok(Reply::Dead(why))) if why.len() <= 8192 => {
                self.state = Health::Dead;
                return Err(why);
            }
            Ok(Ok(_)) => "the answer of the view is too long".to_owned(),
            Ok(Err(e)) => format!("the view did not answer: {e}"),
            Err(_) => format!("the view did not answer in {} seconds", LIMIT.as_secs()),
        };
        self.state = Health::Failed(why.clone());
        let _ = self.child.start_kill();
        Err(why)
    }
}

use super::engine::Did;
use super::parts::{Part, Texts};
use crate::link::Wake;
use serde_json::Value;

pub(super) enum Ask {
    Draw {
        load: u64,
        code: String,
        state: String,
        texts: Texts,
    },
    Event {
        at: u64,
        arg: Value,
        may: bool,
        texts: Texts,
    },
    Shown,
}

pub(super) enum Answer {
    Drawn {
        parts: Vec<Part>,
        memory: Option<String>,
    },
    Wrong(String),
    Event {
        result: Result<Did, String>,
        texts: Texts,
    },
    Shown,
    Ended(String),
}

/// The first draw starts the program. While it works, input can still join the queue.
/// Nothing except a new state or load can start an ended one.
#[derive(Default)]
pub(super) enum Runner {
    #[default]
    Off,
    Starting(Link),
    Ready(Link),
    Asking(Link, usize),
    Ended(String),
}

pub(super) struct Link {
    send: tokio::sync::mpsc::Sender<Ask>,
    replies: mpsc::Receiver<Answer>,
}

impl Runner {
    pub fn busy(&self) -> bool {
        matches!(self, Self::Starting(_) | Self::Asking(..))
    }

    pub fn ask(&mut self, job: Ask, wake: &Wake) -> Result<(), String> {
        // Leave room for Shown. Bound the total, not only what the child has yet to read.
        if matches!(self, Self::Asking(_, 31..)) && matches!(job, Ask::Event { .. }) {
            return Err("the view has too many presses waiting".to_owned());
        }
        match self {
            Self::Off | Self::Ended(_) if matches!(job, Ask::Draw { .. }) => {
                let (send, receive) = tokio::sync::mpsc::channel(32);
                let (give, replies) = mpsc::channel();
                let wake = wake.clone();
                send.try_send(job).map_err(|e| e.to_string())?;
                thread::Builder::new()
                    .stack_size(8 << 20)
                    .spawn(move || {
                        let result = serve(receive, &give, &wake);
                        if let Err(why) = result {
                            let _ = give.send(Answer::Ended(why));
                            wake();
                        }
                    })
                    .map_err(|e| e.to_string())?;
                *self = Self::Starting(Link { send, replies });
            }
            Self::Ready(link) | Self::Asking(link, _) => {
                link.send.try_send(job).map_err(|e| e.to_string())?;
                match std::mem::take(self) {
                    Self::Ready(link) => *self = Self::Asking(link, 1),
                    Self::Asking(link, n) => *self = Self::Asking(link, n + 1),
                    _ => unreachable!(),
                }
            }
            Self::Ended(why) => return Err(why.clone()),
            // What the pane still shows is of a program that is gone.
            Self::Starting(_) => return Err("the view was still starting again".to_owned()),
            _ => {}
        }
        Ok(())
    }

    pub fn take(&mut self) -> Option<Answer> {
        let link = match self {
            Self::Off | Self::Ended(_) => return None,
            Self::Ready(link) | Self::Starting(link) | Self::Asking(link, _) => link,
        };
        let answer = match link.replies.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return None,
            result => result.ok(),
        };
        let answer = answer.unwrap_or_else(|| Answer::Ended("the view ended".to_owned()));
        *self = match (&answer, std::mem::take(self)) {
            (Answer::Ended(why), _) => Self::Ended(why.clone()),
            (_, Self::Starting(link) | Self::Asking(link, 1)) => Self::Ready(link),
            (_, Self::Asking(link, n)) => Self::Asking(link, n - 1),
            _ => unreachable!(),
        };
        Some(answer)
    }
}

struct Page {
    load: u64,
    engine: Engine,
}

impl Page {
    fn failed(&self) -> Result<(), String> {
        if let Engine::Child(pipe) = &self.engine
            && let Health::Failed(why) = &pipe.state
        {
            return Err(why.clone());
        }
        Ok(())
    }

    fn draw(
        &mut self,
        state: &str,
        texts: &Texts,
        kept: Option<&str>,
    ) -> Result<Vec<Part>, String> {
        if let Some(kept) = kept {
            self.engine.restore(kept)?;
        }
        self.engine.prepare(state, texts)
    }
}

fn serve(
    mut jobs: tokio::sync::mpsc::Receiver<Ask>,
    give: &mpsc::Sender<Answer>,
    wake: &Wake,
) -> Result<(), String> {
    let mut current: Option<Page> = None;
    let mut next = None;
    loop {
        let job = match &mut current {
            Some(Page {
                engine: Engine::Child(pipe),
                ..
            }) => pipe.runtime.block_on(async {
                tokio::select! {
                    job = jobs.recv() => Ok(job),
                    _ = pipe.child.wait() => Err("the program of the view ended".to_owned()),
                }
            })?,
            _ => jobs.blocking_recv(),
        };
        let Some(job) = job else { return Ok(()) };
        let answer = match job {
            Ask::Draw {
                load,
                code,
                state,
                texts,
            } => {
                if let Some(page) = current
                    .as_mut()
                    .filter(|p| p.load == load && !p.engine.is_dead())
                {
                    let result = page.draw(&state, &texts, None);
                    page.failed()?;
                    match result {
                        Ok(parts) => Answer::Drawn {
                            parts,
                            memory: None,
                        },
                        Err(why) => Answer::Wrong(why),
                    }
                } else {
                    let kept = current
                        .as_mut()
                        .filter(|p| !p.engine.is_dead())
                        .and_then(|p| p.engine.save().ok());
                    let mut memory = None;
                    loop {
                        let mut page = match Pipe::start(&code)? {
                            Ok(engine) => Page { load, engine },
                            Err(why) => break Answer::Wrong(why),
                        };
                        let old = kept.as_deref().filter(|_| memory.is_none());
                        let result = page.draw(&state, &texts, old);
                        page.failed()?;
                        match result {
                            Ok(parts) => {
                                next = Some(page);
                                break Answer::Drawn { parts, memory };
                            }
                            Err(why) if old.is_some() => memory = Some(why),
                            Err(why) => break Answer::Wrong(why),
                        }
                    }
                }
            }
            Ask::Shown => {
                // All presses queued before this acknowledgement still belong to the old picture.
                if let Some(page) = next.take() {
                    current = Some(page);
                }
                let page = current.as_mut().ok_or("no draw to show")?;
                page.engine.query("shown", None)?;
                Answer::Shown
            }
            Ask::Event {
                at,
                arg,
                may,
                texts,
            } => {
                let page = current.as_mut().ok_or("no view for this press")?;
                let result = page.engine.event(at, arg, may, &texts);
                page.failed()?;
                Answer::Event { result, texts }
            }
        };
        if give.send(answer).is_err() {
            return Ok(());
        }
        wake();
    }
}
