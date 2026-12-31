//! The connection to one worker, in a task of its own. Nothing else waits for a worker: a command
//! gives the task a job, and gets one answer in bounded time.
//!
//! The task tells the state what the worker says, also when nobody waits for it any more. Nothing
//! is ever sent twice. When it is not clear what the worker did, a new connection tells: it begins
//! with the list of all programs.
//!
//! It also watches each program that has a pane, and gives what it writes to the [`engine`].

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::io;
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use kea_protocol::frame;
use kea_protocol::hello::{Agreement, Hello, MachineId, Role};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::state::{ProjectId, Reported, WorkerId, WorkerState};
use kea_protocol::worker::{
    Answer, Ask, FromWorker, Input, Kind, Listed, Place, ProgramId, ProgramState, Request, Size,
    Start, Started, State, Tell, Time, Told, Unread, VERSIONS,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::commands;
use crate::core::Core;
use crate::deaths::{Event, Takes};
use crate::ending;
use crate::engine::{self, Begins, News, Room, Terminal};
use crate::launch;
use crate::model::{Refusal, readable};
use crate::resume;
use crate::streams::Stream;
use crate::sys;

/// A worker that says nothing for so long, when it should, is silent.
const SILENT: Duration = Duration::from_secs(5);
/// How long a new worker has until it listens. Below [`SILENT`], so that one that never came is
/// gone and not silent.
const LISTENS: Duration = Duration::from_millis(4500);
/// The longest pause before the next connection, when the last one was shorter than this. A worker
/// that greets and closes must not keep the server busy.
const PAUSE: Duration = Duration::from_secs(1);
/// The first pause. Each next one is twice as long.
const FIRST_PAUSE: Duration = Duration::from_millis(10);
/// How often the task looks at a worker that belongs to another server.
const LOOK_AGAIN: Duration = Duration::from_secs(60);
/// The most output of one program that waits for the engine, in bytes. The worker sends no more
/// until there is room. One that is too old to know that makes the whole connection wait.
const WAITS: usize = 64 << 10;
/// The worker hears of the room at the latest after so many bytes.
const TELL_AFTER: u64 = 16 << 10;
/// So long after a new size, the same one is sent once more.
const HOLDS: Duration = Duration::from_millis(200);
/// The server answers no question that is older, in ms.
const FRESH: u64 = 1000;

/// Why a job is not done.
#[derive(Debug)]
pub enum Trouble {
    /// The worker said no.
    Refused(Refusal),
    /// The worker does not answer. Nobody knows if it did it, or will do it.
    NoAnswer,
    /// The connection ended. A start was never done, and a new worker can do it. Of something else
    /// it is not clear.
    Gone,
    /// It was never done, and a new worker would not help.
    NoWorker(String),
}

impl From<Trouble> for Refusal {
    fn from(trouble: Trouble) -> Refusal {
        let (reason, why) = match trouble {
            Trouble::Refused(refusal) => return refusal,
            Trouble::NoAnswer => (
                Reason::NoAnswer,
                "the worker that holds the programs of this project does not answer".to_owned(),
            ),
            Trouble::Gone => (Reason::NoWorker, "the worker went away".to_owned()),
            Trouble::NoWorker(why) => (Reason::NoWorker, why),
        };
        Refusal::new(reason, why)
    }
}

type Reply<T> = oneshot::Sender<Result<T, Trouble>>;

enum Job {
    /// Without a screen, it gets no terminal.
    Start(Box<Start>, Option<Begins>, Reply<()>),
    Ask(Ask, Reply<Answer<Unread>>),
    /// Waits until the program ended. One that the worker does not have has ended.
    End(ProgramId, oneshot::Sender<()>),
    /// The IDs of all programs that the worker has.
    List(Reply<Vec<ProgramId>>),
    /// What the terminal of a program says to it.
    Say(Said),
    Resize(ProgramId, Size, Reply<Answer<Unread>>),
    /// A client has another size. The last one that it had is in here.
    TakeSize(ProgramId, Sizes),
    /// An empty screen from now on.
    Reset(ProgramId, Reply<()>),
    /// A picture of a terminal, for the next server.
    Keep(Kept),
    /// What a program says that it does.
    Reports(ProgramId, Option<Reported>),
    Resumes(ProgramId, Vec<u8>, u64),
    /// Somebody ends the program, so its screen gets nothing more.
    LeaveScreen(ProgramId),
    /// The engine is done with everything of a program before this place.
    Took(ProgramId, Place),
    /// What a client typed.
    Type(ProgramId, Vec<u8>, Arc<Stream>),
    /// Input whose sender waits until the worker took it, or did not.
    Send(ProgramId, Vec<u8>, Reply<()>),
}

/// A whole terminal at a place, see [`kea_protocol::worker::State`].
pub struct Kept {
    pub program: ProgramId,
    pub at: Place,
    pub size: Size,
    pub bytes: Vec<u8>,
    /// It is from after all that the screen left out, so the next server need not leave it out.
    pub passes: bool,
}

/// Bytes for a program, from its terminal.
pub struct Said {
    pub program: ProgramId,
    /// They answer the questions before this place.
    pub answers: Place,
    /// When the program asked.
    pub asked: Time,
    pub bytes: Vec<u8>,
}

/// The last size that a client wants for each program, until the task takes it. So a client that
/// changes its size faster than the worker answers fills no queue.
#[derive(Clone, Default)]
struct Sizes(Arc<Mutex<BTreeMap<ProgramId, Size>>>);

impl Sizes {
    fn with<T>(&self, act: impl FnOnce(&mut BTreeMap<ProgramId, Size>) -> T) -> T {
        act(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Gives the size that was there and not taken yet.
    fn put(&self, program: ProgramId, size: Size) -> Option<Size> {
        self.with(|sizes| sizes.insert(program, size))
    }

    fn take(&self, program: ProgramId) -> Option<Size> {
        self.with(|sizes| sizes.remove(&program))
    }
}

impl Job {
    fn fail(self, trouble: Trouble) {
        // Whoever asked can be gone.
        match self {
            Job::Start(_, _, reply) => drop(reply.send(Err(trouble))),
            Job::Ask(_, reply) | Job::Resize(_, _, reply) => drop(reply.send(Err(trouble))),
            Job::Reset(_, reply) | Job::Send(_, _, reply) => drop(reply.send(Err(trouble))),
            Job::List(reply) => drop(reply.send(Err(trouble))),
            Job::Type(_, bytes, stream) => {
                let Refusal { reason, .. } = trouble.into();
                stream.passed(bytes.len(), Some(reason));
            }
            // The next one sends a job again.
            Job::TakeSize(program, sizes) => drop(sizes.take(program)),
            // The engine says a status again with each connection.
            Job::End(..)
            | Job::Say(_)
            | Job::Keep(_)
            | Job::Took(..)
            | Job::Reports(..)
            | Job::Resumes(..)
            | Job::LeaveScreen(_) => {}
        }
    }
}

/// Gives jobs to the task.
#[derive(Clone)]
pub struct Link {
    jobs: mpsc::UnboundedSender<Job>,
    sizes: Sizes,
}

impl Link {
    fn new(jobs: mpsc::UnboundedSender<Job>) -> Link {
        let sizes = Sizes::default();
        Link { jobs, sizes }
    }

    /// One without a worker, and what the engine says over it.
    #[cfg(test)]
    pub fn to_nobody() -> (Link, impl FnMut() -> Option<Vec<u8>>) {
        let (give, mut jobs) = mpsc::unbounded_channel();
        let said = move || {
            std::iter::from_fn(|| jobs.try_recv().ok()).find_map(|job| match job {
                Job::Say(Said { bytes, .. }) | Job::Keep(Kept { bytes, .. }) => Some(bytes),
                _ => None,
            })
        };
        (Link::new(give), said)
    }

    pub async fn start(&self, start: Start, screen: Option<Begins>) -> Result<(), Trouble> {
        self.give(|reply| Job::Start(Box::new(start), screen, reply))
            .await
    }

    pub async fn ask(&self, ask: Ask) -> Result<Answer<Unread>, Trouble> {
        self.give(|reply| Job::Ask(ask, reply)).await
    }

    /// Without those whose ID cannot be read.
    pub async fn programs(&self) -> Result<Vec<ProgramId>, Trouble> {
        self.give(Job::List).await
    }

    /// Somebody ends the program. Its end comes only after its output, and among costly floods the
    /// engine needs seconds for that. Clients still get all of it.
    pub fn leave_screen(&self, program: ProgramId) {
        let _ = self.jobs.send(Job::LeaveScreen(program));
    }

    pub fn took(&self, program: ProgramId, at: Place) {
        // Without the task, there is no worker to tell.
        let _ = self.jobs.send(Job::Took(program, at));
    }

    async fn give<T>(&self, job: impl FnOnce(Reply<T>) -> Job) -> Result<T, Trouble> {
        let (reply, answer) = oneshot::channel();
        // One that is not taken is dropped, and its reply too.
        let _ = self.jobs.send(job(reply));
        answer.await.unwrap_or(Err(Trouble::Gone))
    }

    pub async fn resize(&self, program: ProgramId, size: Size) -> Result<Answer<Unread>, Trouble> {
        // One that a client wanted before is old now. One that it wants after this comes after it.
        self.sizes.take(program);
        self.give(|reply| Job::Resize(program, size, reply)).await
    }

    /// The same, with nobody who waits for it. Only the last size counts.
    pub fn wants_size(&self, program: ProgramId, size: Size) {
        if self.sizes.put(program, size).is_none() {
            let _ = self.jobs.send(Job::TakeSize(program, self.sizes.clone()));
        }
    }

    pub fn types(&self, program: ProgramId, bytes: Vec<u8>, stream: Arc<Stream>) {
        let job = Job::Type(program, bytes, stream);
        if let Err(mpsc::error::SendError(job)) = self.jobs.send(job) {
            job.fail(Trouble::Gone);
        }
    }

    /// Gives a program this input whole, or says why not.
    pub async fn send(&self, program: ProgramId, bytes: Vec<u8>) -> Result<(), Trouble> {
        self.give(|reply| Job::Send(program, bytes, reply)).await
    }

    pub async fn reset(&self, program: ProgramId) -> Result<(), Trouble> {
        self.give(|reply| Job::Reset(program, reply)).await
    }

    pub fn keep(&self, kept: Kept) {
        let _ = self.jobs.send(Job::Keep(kept));
    }

    pub fn reports(&self, program: ProgramId, reported: Option<Reported>) {
        let _ = self.jobs.send(Job::Reports(program, reported));
    }

    /// A program reported how it goes on, at this time in seconds since 1970.
    pub fn resumes(&self, program: ProgramId, report: Vec<u8>, came: u64) {
        let _ = self.jobs.send(Job::Resumes(program, report, came));
    }

    pub fn say(&self, said: Said) {
        // Without a worker, nobody asks any more.
        let _ = self.jobs.send(Job::Say(said));
    }

    /// `false`: the connection ended first.
    pub async fn ended(&self, program: ProgramId) -> bool {
        let (reply, ended) = oneshot::channel();
        let _ = self.jobs.send(Job::End(program, reply));
        ended.await.is_ok()
    }
}

/// Where a worker comes from.
pub enum Origin {
    /// This server starts it, when the state with this revision is on disk.
    New(ProjectId, u64),
    /// It has a folder, or a project has it.
    Found,
}

pub fn connect(core: Arc<Core>, id: WorkerId, origin: Origin) -> Link {
    let (give, jobs) = mpsc::unbounded_channel();
    let link = Link::new(give);
    let task = Task {
        core,
        id,
        jobs,
        link: link.clone(),
        unclear: BTreeMap::new(),
        given: BTreeMap::new(),
    };
    tokio::spawn(task.run(origin));
    link
}

struct Task {
    core: Arc<Core>,
    id: WorkerId,
    jobs: mpsc::UnboundedReceiver<Job>,
    /// Starts whose connection ended before the answer. The next list says if they happened.
    unclear: BTreeMap<ProgramId, Reply<()>>,
    /// For the engine, which answers over it.
    link: Link,
    /// The programs that have a screen, and how far the engine got their output, also from the
    /// connections before.
    given: BTreeMap<ProgramId, Place>,
}

/// How a try to talk to a worker went.
enum Greeting {
    Talks(Conversation, u32, Vec<Listed>),
    Unfit(Conversation, WorkerState),
    Foreign,
    /// It never listened.
    NotStarted,
    Gone,
}

/// How a conversation ended.
enum End {
    /// The worker has no program.
    Released,
    Over,
    Silent,
}

impl Task {
    async fn run(mut self, origin: Origin) {
        let core = self.core.clone();
        let mut starting = None;
        if let Origin::New(project, revision) = origin {
            core.tried(revision).await;
            match core.starter.start(&self.id, project).await {
                Ok(process) => starting = Some(process),
                Err(why) => return self.gone(|| Trouble::NoWorker(why.clone())),
            }
        }
        // Its first program is still to come.
        let mut is_new = starting.is_some();
        // Of one that this server talked to, the programs went while it was there.
        let mut is_found = !is_new;
        let mut patience = SILENT;
        let mut pause = Duration::ZERO;
        loop {
            let greeting = self.greet(starting.take(), patience).await;
            let begin = Instant::now();
            match greeting {
                Greeting::Talks(conversation, pid, programs) => {
                    is_found = false;
                    let end = self.talk(conversation, pid, programs, is_new).await;
                    patience = match end {
                        End::Released => return self.released().await,
                        End::Over => SILENT,
                        End::Silent => Duration::ZERO,
                    };
                }
                Greeting::Unfit(conversation, state) => {
                    self.unusable(state, conversation.over()).await;
                    patience = SILENT;
                }
                Greeting::Foreign => {
                    self.unusable(WorkerState::Foreign, sleep(LOOK_AGAIN)).await;
                    patience = SILENT;
                }
                Greeting::NotStarted => {
                    let why = core.starter.why_not(&self.id);
                    return self.gone(|| Trouble::NoWorker(why.clone()));
                }
                Greeting::Gone => {
                    let project = core.look(|model| model.has_worker(&self.id));
                    self.gone(|| Trouble::Gone);
                    if is_found && project.is_some() {
                        resume::come_back(&core, project);
                    }
                    return;
                }
            }
            is_new = false;
            pause = match begin.elapsed() < PAUSE {
                true => (pause * 2).clamp(FIRST_PAUSE, PAUSE),
                false => Duration::ZERO,
            };
            // Jobs wait for the next connection meanwhile.
            sleep(pause).await;
        }
    }

    /// Says that the worker is silent when it takes longer than `patience`, and goes on waiting.
    /// `starting`: the process of a worker that this server just started.
    async fn greet(&mut self, starting: Option<launch::Started>, patience: Duration) -> Greeting {
        let core = self.core.clone();
        let id = self.id.clone();
        let mut greeting = std::pin::pin!(async {
            let greeting = greet(&core, &id, starting.is_some());
            match starting {
                Some(process) => tokio::select! {
                    greeting = greeting => greeting,
                    () = process.over() => Greeting::NotStarted,
                },
                None => greeting.await,
            }
        });
        if let Ok(greeting) = timeout(patience, &mut greeting).await {
            return greeting;
        }
        self.is(WorkerState::Silent);
        for (_, reply) in std::mem::take(&mut self.unclear) {
            let _ = reply.send(Err(Trouble::NoAnswer));
        }
        loop {
            tokio::select! {
                greeting = &mut greeting => return greeting,
                Some(job) = self.jobs.recv() => job.fail(Trouble::NoAnswer),
            }
        }
    }

    fn is(&self, state: WorkerState) {
        self.core.learn(|model| model.worker_is(&self.id, state));
    }

    /// Refuses everything until `until`.
    async fn unusable(&mut self, state: WorkerState, until: impl Future<Output = ()>) {
        self.is(state);
        let why = || Trouble::NoWorker("the worker of this project cannot be used".to_owned());
        for (_, reply) in std::mem::take(&mut self.unclear) {
            let _ = reply.send(Err(why()));
        }
        let mut until = std::pin::pin!(until);
        loop {
            tokio::select! {
                () = &mut until => return,
                Some(job) = self.jobs.recv() => job.fail(why()),
            }
        }
    }

    fn gone(mut self, trouble: impl Fn() -> Trouble) {
        self.core.learn(|model| model.worker_gone(&self.id));
        self.close_screens(&trouble);
        self.core.starter.clean(&self.id);
        self.fail_all(trouble);
    }

    fn close_screens(&mut self, trouble: impl Fn() -> Trouble) {
        for program in std::mem::take(&mut self.given).into_keys() {
            let streams = &self.core.streams;
            streams.close(&self.terminal(program), &trouble().into());
            self.core.engine.close(self.terminal(program));
        }
    }

    fn terminal(&self, program: ProgramId) -> Terminal {
        (self.id.clone(), program)
    }

    /// The state must already say that the worker is no longer there.
    fn fail_all(&mut self, trouble: impl Fn() -> Trouble) {
        for (_, reply) in std::mem::take(&mut self.unclear) {
            let _ = reply.send(Err(trouble()));
        }
        self.jobs.close();
        while let Ok(job) = self.jobs.try_recv() {
            job.fail(trouble());
        }
    }

    /// The worker ends by itself, because it has no program and no server.
    async fn released(mut self) {
        self.core.learn(|model| model.worker_released(&self.id));
        self.close_screens(|| Trouble::Gone);
        self.fail_all(|| Trouble::Gone);
        let until = Instant::now() + SILENT;
        while self.core.starter.lives(&self.id) {
            if Instant::now() >= until {
                // The next server cleans up.
                return;
            }
            sleep(Duration::from_millis(20)).await;
        }
        self.core.starter.clean(&self.id);
    }

    async fn talk(
        &mut self,
        conversation: Conversation,
        pid: u32,
        listed: Vec<Listed>,
        is_new: bool,
    ) -> End {
        let mut programs = BTreeMap::new();
        let mut terminals = Vec::new();
        for entry in &listed {
            match entry {
                Listed::Program(program) => {
                    if let Kind::Terminal { size, .. } = program.kind {
                        let known = engine::Known {
                            size,
                            end: program.end,
                        };
                        terminals.push((program.program, known));
                    }
                    let ended = matches!(program.state, ProgramState::Ended(_));
                    programs.insert(program.program, ended);
                }
                Listed::Unreadable { program } => {
                    // Without an ID it still keeps the worker alive.
                    programs.insert(program.unwrap_or(ProgramId(u64::MAX)), false);
                }
            }
        }
        for (program, reply) in std::mem::take(&mut self.unclear) {
            let _ = reply.send(match programs.contains_key(&program) {
                true => Ok(()),
                false => Err(Trouble::NoWorker(
                    "the connection to the worker ended, and the program did not start".to_owned(),
                )),
            });
        }
        // In one step, so that whoever sees that the worker runs can read every screen.
        let (core, id) = (self.core.clone(), self.id.clone());
        let mut watch = Vec::new();
        let ending = core.learn(|model| {
            let ending = model.worker_has(&id, pid, listed, is_new);
            // What no pane has cannot be read either. Nobody watches one whose screen is off, so
            // its worker drops the old output by itself.
            for (program, known) in terminals {
                if let Some(takes) = model.takes(&id, program) {
                    watch.push((program, self.open_screen(program, Some(known), takes)));
                }
            }
            ending
        });
        for program in ending.unwrap_or_default() {
            tokio::spawn(ending::finish(self.core.clone(), self.id.clone(), program));
        }
        // They ended while no server was there.
        shells_after(&self.core, &self.id);
        let mut talk = Talk {
            watch,
            watched: BTreeMap::new(),
            held: None,
            task: self,
            conversation,
            last: 0,
            open: BTreeMap::new(),
            programs,
            waiting: Vec::new(),
            again: Vec::new(),
        };
        let end = talk.go(is_new).await;
        let open = std::mem::take(&mut talk.open);
        for (_, Open { reply, .. }) in open {
            match (reply, &end) {
                (Pending::Start(program, _, reply), End::Over | End::Released) => {
                    self.unclear.insert(program, reply);
                }
                (Pending::Start(_, _, reply), End::Silent) => {
                    let _ = reply.send(Err(Trouble::NoAnswer));
                }
                (Pending::Watch(_) | Pending::ResizeAgain, _) => {}
                (Pending::Sent(_, reply), End::Silent) => {
                    let _ = reply.send(Err(Trouble::NoAnswer));
                }
                (Pending::Sent(_, reply), End::Over | End::Released) => {
                    let _ = reply.send(Err(Trouble::Gone));
                }
                (
                    Pending::Ask(reply) | Pending::Forget(_, reply) | Pending::Resize(_, _, reply),
                    end,
                ) => {
                    let _ = reply.send(Err(match end {
                        End::Silent => Trouble::NoAnswer,
                        End::Over | End::Released => Trouble::Gone,
                    }));
                }
            }
        }
        end
    }

    /// Makes the screen of a program, or tells the engine about a new connection. Gives the place
    /// from where on it needs the output.
    fn open_screen(
        &mut self,
        program: ProgramId,
        known: Option<engine::Known>,
        takes: Takes,
    ) -> Place {
        let (terminal, link) = (self.terminal(program), self.link.clone());
        self.core.streams.open(terminal.clone());
        self.core.engine.open(terminal, known, takes, link);
        *self.given.entry(program).or_insert(Place(0))
    }

    fn close_screen(&mut self, program: ProgramId) {
        if self.given.remove(&program).is_some() {
            let refusal = Refusal::new(Reason::NoSuchPane, "the terminal is gone");
            (self.core.streams).close(&self.terminal(program), &refusal);
            self.core.engine.close(self.terminal(program));
        }
    }
}

/// Starts the shells that come in the place of programs that ended. A pane that is asked for twice gets one.
fn shells_after(core: &Arc<Core>, worker: &WorkerId) {
    for pane in core.look(|model| model.wait_for_shell(worker)) {
        tokio::spawn(commands::shell_after(core.clone(), pane));
    }
}

/// A request without an answer.
struct Open {
    since: Instant,
    reply: Pending,
}

enum Pending {
    /// With its screen, when it has a terminal.
    Start(ProgramId, Option<Begins>, Reply<()>),
    Forget(ProgramId, Reply<Answer<Unread>>),
    Ask(Reply<Answer<Unread>>),
    Resize(ProgramId, Size, Reply<Answer<Unread>>),
    ResizeAgain,
    Watch(ProgramId),
    /// Nothing answers input. But the worker handles what it hears in order, and says at once when
    /// it drops some. So any answer to a question behind it proves that it was taken.
    Sent(Sent, Reply<()>),
}

struct Sent {
    program: ProgramId,
    bytes: u64,
    dropped: Option<Reason>,
}

impl Sent {
    fn is(&self, program: ProgramId, bytes: u64) -> bool {
        self.dropped.is_none() && self.program == program && self.bytes == bytes
    }
}

/// A program whose output the worker sends.
struct Watched {
    /// What the worker knows of how far the engine is.
    told: Place,
    /// For its screen. `None`: that gets nothing more, because somebody ends the program.
    room: Option<Arc<Semaphore>>,
}

struct Talk<'a> {
    task: &'a mut Task,
    conversation: Conversation,
    last: u64,
    /// By number, so the oldest is first.
    open: BTreeMap<u64, Open>,
    /// What the worker has, and if it ended.
    programs: BTreeMap<ProgramId, bool>,
    /// Who waits for the end of a program.
    waiting: Vec<(ProgramId, oneshot::Sender<()>)>,
    /// The programs to watch, and from where on.
    watch: Vec<(ProgramId, Place)>,
    watched: BTreeMap<ProgramId, Watched>,
    /// News that waits until the engine has room. Nothing more is read until then.
    held: Option<(ProgramId, News)>,
    /// The sizes to send once more, and when.
    again: Vec<(Instant, ProgramId, Size)>,
}

impl Talk<'_> {
    async fn go(&mut self, is_new: bool) -> End {
        // The first job of a new worker is still to come.
        let mut can_go = !is_new;
        loop {
            while let Some((program, from)) = self.watch.pop() {
                let watched = Watched {
                    told: from,
                    room: Some(Arc::new(Semaphore::new(WAITS))),
                };
                self.watched.insert(program, watched);
                let window = NonZeroU64::new(WAITS as u64);
                let watch = Ask::Watch {
                    program,
                    from,
                    window,
                };
                if let Err(end) = self.ask(watch, Pending::Watch(program)).await {
                    return end;
                }
            }
            if can_go && self.programs.is_empty() && self.open.is_empty() {
                return End::Released;
            }
            let oldest = self.open.values().next().map(|open| open.since + SILENT);
            // The worker ends after it forgot its last program, so nothing more may go to it.
            let forgets = (self.open.values())
                .filter(|open| matches!(open.reply, Pending::Forget(..)))
                .count();
            let hears = forgets == 0 || forgets < self.programs.len();
            let again = self.again.first().map(|(when, _, _)| *when);
            let held = self.held.as_ref();
            let bytes = held.map_or(0, |(_, news)| news.len()) as u32;
            let room = held.and_then(|(program, _)| self.watched.get(program)?.room.clone());
            let room = room.unwrap_or_else(|| Arc::new(Semaphore::new(WAITS)));
            tokio::select! {
                Ok(permit) = room.acquire_many_owned(bytes), if self.held.is_some() => {
                    if let Some((program, news)) = self.held.take() {
                        let link = self.task.link.clone();
                        let at = news.after(Place(0));
                        let room = Room {
                            _permit: permit, link, program, at };
                        self.tell_engine(program, news, Some(room));
                    }
                }
                frame = self.conversation.next(), if self.held.is_none() => match frame {
                    Ok(Heard::Screen(program, news)) => {
                        self.tell_streams(program, &news);
                        let leaves = (self.watched.get(&program)).is_some_and(|w| w.room.is_none());
                        match news {
                            News::Size(_) => self.tell_engine(program, news, None),
                            _ if leaves => {
                                let to = news.after(Place(0));
                                self.tell_engine(program, News::Cut { to }, None);
                                if let Err(end) = self.took(program, to).await {
                                    return end;
                                }
                            }
                            _ => self.held = Some((program, news)),
                        }
                    }
                    Ok(said) => {
                        if self.hear(said) {
                            can_go = true;
                        }
                    }
                    Err(_) => return End::Over,
                },
                Some(job) = self.task.jobs.recv(), if hears => {
                    if let Err(end) = self.job(job).await {
                        return end;
                    }
                }
                () = sleep_until(oldest.unwrap_or_else(Instant::now)), if oldest.is_some() => {
                    return End::Silent;
                }
                () = sleep_until(again.unwrap_or_else(Instant::now)), if again.is_some() && hears => {
                    let (_, program, size) = self.again.remove(0);
                    let resize = Ask::Resize { program, size };
                    if let Err(end) = self.ask(resize, Pending::ResizeAgain).await {
                        return end;
                    }
                }
            }
        }
    }

    async fn job(&mut self, job: Job) -> Result<(), End> {
        let (ask, reply) = match job {
            Job::End(program, reply) => {
                match self.programs.get(&program) {
                    Some(false) => self.waiting.push((program, reply)),
                    Some(true) | None => drop(reply.send(())),
                }
                return Ok(());
            }
            Job::List(reply) => {
                let known = self.programs.keys().filter(|id| id.0 != u64::MAX);
                let _ = reply.send(Ok(known.copied().collect()));
                return Ok(());
            }
            Job::Say(said) => return self.say(said).await,
            Job::Keep(kept) => return self.keep(kept).await,
            Job::LeaveScreen(program) => {
                if let Some(watched) = self.watched.get_mut(&program) {
                    watched.room = None;
                }
                // Also what the engine still has does not hold it up.
                let given = self.task.given.get(&program).copied();
                return self.took(program, given.unwrap_or(Place(0))).await;
            }
            Job::Took(program, at) => return self.took(program, at).await,
            Job::Reports(program, reported) => {
                let (core, id) = (&self.task.core, &self.task.id);
                core.learn(|model| model.program_reports(id, program, reported));
                return Ok(());
            }
            Job::Resumes(program, report, came) => {
                resume::hear(&self.task.core, &self.task.id, program, &report, came);
                return Ok(());
            }
            Job::Type(program, bytes, stream) => return self.types(program, &bytes, &stream).await,
            Job::Send(program, bytes, reply) => {
                let input = Input {
                    program,
                    answers: Place(0),
                    bytes: &bytes,
                };
                let frame = match input.encode() {
                    Ok(frame) => frame,
                    Err(e) => {
                        let _ = reply.send(Err(Trouble::NoWorker(e.to_string())));
                        return Ok(());
                    }
                };
                self.write(&frame).await?;
                let sent = Sent {
                    program,
                    bytes: bytes.len() as u64,
                    dropped: None,
                };
                (Ask::Inspect { program }, Pending::Sent(sent, reply))
            }
            Job::Reset(program, reply) => {
                let _ = reply.send(self.reset(program));
                return Ok(());
            }
            Job::Resize(program, size, reply) => self.resize(program, size, reply),
            Job::TakeSize(program, sizes) => {
                let Some(size) = sizes.take(program) else {
                    return Ok(());
                };
                let (reply, _) = oneshot::channel();
                self.resize(program, size, reply)
            }
            Job::Start(start, screen, reply) => {
                let program = start.program;
                let start = *start;
                let ask = match &screen {
                    Some(Begins { size, .. }) => Ask::Start { start, size: *size },
                    None => Ask::StartPlain { start },
                };
                (ask, Pending::Start(program, screen, reply))
            }
            Job::Ask(ask @ Ask::Forget { program }, reply) => {
                (ask, Pending::Forget(program, reply))
            }
            Job::Ask(ask, reply) => (ask, Pending::Ask(reply)),
        };
        self.ask(ask, reply).await
    }

    fn resize(
        &mut self,
        program: ProgramId,
        size: Size,
        reply: Reply<Answer<Unread>>,
    ) -> (Ask, Pending) {
        self.again.retain(|(_, id, _)| *id != program);
        let resize = Ask::Resize { program, size };
        (resize, Pending::Resize(program, size, reply))
    }

    async fn took(&mut self, program: ProgramId, at: Place) -> Result<(), End> {
        let Some(watched) = self.watched.get_mut(&program) else {
            return Ok(());
        };
        // Not each time, because most output comes in small pieces.
        if at.0.saturating_sub(watched.told.0) < TELL_AFTER {
            return Ok(());
        }
        watched.told = at;
        match (Told::Taken { program, at }).encode() {
            Ok(frame) => self.write(&frame).await,
            Err(_) => Ok(()),
        }
    }

    /// The worker drops the output before it, and says nothing. A report of how the program goes on can be in there, so
    /// that is on disk first: the next server could not read it again.
    async fn keep(&mut self, kept: Kept) -> Result<(), End> {
        if !self.task.core.resumes.is_settled() {
            // Not here: what somebody types must not wait for a disk.
            let (core, link) = (self.task.core.clone(), self.task.link.clone());
            tokio::spawn(async move {
                core.resumes.settled().await;
                link.keep(kept);
            });
            return Ok(());
        }
        let state = State {
            program: kept.program,
            at: kept.at,
            size: kept.size,
            bytes: &kept.bytes,
        };
        // The engine makes none that is too long.
        let Ok(start) = state.encode_start() else {
            return Ok(());
        };
        self.write(&start).await?;
        self.write(&kept.bytes).await?;
        self.task.core.engine.give_back(kept.bytes);
        if kept.passes {
            let (core, id) = (&self.task.core, &self.task.id);
            core.learn(|model| model.screen(id, kept.program, Event::Passed));
        }
        Ok(())
    }

    fn reset(&mut self, program: ProgramId) -> Result<(), Trouble> {
        if !self.programs.contains_key(&program) {
            return Err(Trouble::NoWorker("the worker does not have it".to_owned()));
        }
        let (terminal, link) = (self.task.terminal(program), self.task.link.clone());
        self.task.core.streams.open(terminal.clone());
        self.task.core.engine.reset(terminal.clone(), link);
        self.task.core.streams.miss(&terminal, None);
        // One that was off begins at the start, and leaves the old output out.
        if let Entry::Vacant(new) = self.task.given.entry(program) {
            new.insert(Place(0));
            self.watch.push((program, Place(0)));
        }
        Ok(())
    }

    async fn types(
        &mut self,
        program: ProgramId,
        bytes: &[u8],
        stream: &Stream,
    ) -> Result<(), End> {
        let input = Input {
            program,
            // It answers nothing.
            answers: Place(0),
            bytes,
        };
        let written = match input.encode() {
            Ok(frame) => self.write(&frame).await,
            // The window is far smaller.
            Err(_) => Ok(()),
        };
        stream.passed(bytes.len(), written.is_err().then_some(Reason::NoWorker));
        written
    }

    /// A late answer can land in a shell as typed text, so this looks at the time last.
    async fn say(&mut self, said: Said) -> Result<(), End> {
        let input = Input {
            program: said.program,
            answers: said.answers,
            bytes: &said.bytes,
        };
        match input.encode() {
            Ok(frame) if sys::now().0 <= said.asked.0 + FRESH => self.write(&frame).await,
            // One that is too long for a frame answers more than any program can read.
            Ok(_) | Err(_) => Ok(()),
        }
    }

    async fn ask(&mut self, ask: Ask, reply: Pending) -> Result<(), End> {
        self.last += 1;
        let id = self.last;
        let frame = match (Request { id, ask }).encode() {
            Ok(frame) => frame,
            Err(_) => {
                let why = "the arguments and the environment are too long";
                let trouble = Trouble::Refused(Refusal::new(Reason::InvalidParams, why));
                match reply {
                    Pending::Start(_, _, reply) => drop(reply.send(Err(trouble))),
                    Pending::Ask(reply)
                    | Pending::Forget(_, reply)
                    | Pending::Resize(_, _, reply) => drop(reply.send(Err(trouble))),
                    Pending::Sent(_, reply) => drop(reply.send(Err(trouble))),
                    Pending::Watch(_) | Pending::ResizeAgain => {}
                }
                return Ok(());
            }
        };
        let since = Instant::now();
        self.open.insert(id, Open { since, reply });
        self.write(&frame).await
    }

    async fn write(&mut self, frame: &[u8]) -> Result<(), End> {
        // A stopped worker takes nothing, and a start can be larger than what waits in between.
        match timeout(SILENT, self.conversation.stream.write_all(frame)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(End::Over),
            Err(_) => Err(End::Silent),
        }
    }

    /// Before the engine, so that no client waits for the screens of other terminals.
    fn tell_streams(&self, program: ProgramId, news: &News) {
        let (terminal, streams) = (self.task.terminal(program), &self.task.core.streams);
        match news {
            News::Output { at, bytes, .. } => streams.output(&terminal, *at, bytes),
            News::Size(size) => streams.size(&terminal, *size),
            // No worker says it.
            News::Before(_) => {}
            News::State { at: to, .. } | News::Cut { to } => streams.miss(&terminal, Some(*to)),
        }
    }

    /// Output that comes for a program without a screen is dropped: its pane is gone.
    fn tell_engine(&mut self, program: ProgramId, news: News, room: Option<Room>) {
        let terminal = self.task.terminal(program);
        if let Some(given) = self.task.given.get_mut(&program) {
            *given = news.after(*given);
            self.task.core.engine.tell(terminal, news, room);
        }
    }

    /// Whether it was an answer. The state gets the news before whoever asked.
    fn hear(&mut self, said: Heard) -> bool {
        let core = &self.task.core.clone();
        let worker = &self.task.id.clone();
        let (id, answer) = match said {
            Heard::Ended(program, exit) => {
                if core.learn(|model| model.program_ended(worker, program, exit)) == Some(true) {
                    tokio::spawn(ending::finish(core.clone(), worker.clone(), program));
                }
                core.streams.ended(&self.task.terminal(program), exit);
                core.tell_end(self.task.terminal(program), exit);
                shells_after(core, worker);
                if let Some(ended) = self.programs.get_mut(&program) {
                    *ended = true;
                }
                let waiting = std::mem::take(&mut self.waiting);
                let (told, waiting) = waiting.into_iter().partition(|(id, _)| *id == program);
                self.waiting = waiting;
                let told: Vec<(ProgramId, oneshot::Sender<()>)> = told;
                for (_, reply) in told {
                    let _ = reply.send(());
                }
                return false;
            }
            Heard::Dropped(program, bytes, reason) => {
                // The oldest of that length, because the worker drops a frame whole, and in order.
                let sent = self
                    .open
                    .values_mut()
                    .find_map(|open| match &mut open.reply {
                        Pending::Sent(sent, _) if sent.is(program, bytes) => Some(sent),
                        _ => None,
                    });
                if let Some(sent) = sent {
                    sent.dropped = Some(reason);
                }
                (core.streams).dropped(&self.task.terminal(program), bytes, reason);
                return false;
            }
            Heard::Screen(..) | Heard::Other => return false,
            Heard::Answer(answer) => (answer.id, Ok(answer)),
            Heard::Refused(Refused {
                id: Some(id),
                reason,
                cause,
                why,
            }) => (id, Err(Trouble::Refused(Refusal { reason, cause, why }))),
            Heard::Refused(Refused { id: None, .. }) => return false,
        };
        let Some(Open { reply, .. }) = self.open.remove(&id) else {
            return false;
        };
        match reply {
            Pending::Start(program, screen, reply) => {
                // An answer that makes no sense still says that it runs. The next list has more.
                let started = answer.map(|answer| {
                    let pid = answer
                        .read::<Started>()
                        .map_or(0, |started| started.result.pid);
                    self.programs.insert(program, false);
                    // Before anybody knows that it runs, so that its screen can be read at once.
                    if let Some(begins) = screen {
                        let known = engine::Known {
                            size: begins.size,
                            end: Place(0),
                        };
                        let takes = Takes::Everything;
                        let from = self.task.open_screen(program, Some(known), takes);
                        if !begins.rows.is_empty() {
                            let terminal = self.task.terminal(program);
                            core.engine.tell(terminal, News::Before(begins), None);
                        }
                        self.watch.push((program, from));
                    }
                    core.learn(|model| model.program_started(worker, program, pid));
                });
                let _ = reply.send(started);
            }
            Pending::Forget(program, reply) => {
                // It has nothing of this one: it is the program of a worker that is gone.
                let is_unknown = matches!(
                    &answer,
                    Err(Trouble::Refused(refusal)) if refusal.reason == Reason::NoSuchProgram
                );
                if answer.is_ok() || is_unknown {
                    self.programs.remove(&program);
                    core.learn(|model| model.program_forgotten(worker, program));
                    self.task.close_screen(program);
                }
                let _ = reply.send(answer);
            }
            Pending::Ask(reply) => drop(reply.send(answer)),
            // Also when the question behind the input is refused: the worker took the input before it.
            // Whoever hears that it failed would send it twice.
            Pending::Sent(Sent { dropped: None, .. }, reply) => {
                let _ = reply.send(Ok(()));
            }
            Pending::Sent(
                Sent {
                    dropped: Some(reason),
                    ..
                },
                reply,
            ) => {
                let why = match reason {
                    Reason::InputFull => "the program does not read its input, and too much waits",
                    Reason::Ended => "the program has ended",
                    Reason::NoTerminal => "the program has no terminal",
                    _ => "the program did not get it",
                };
                let _ = reply.send(Err(Trouble::Refused(Refusal::new(reason, why))));
            }
            Pending::Resize(program, size, reply) => {
                // A shell that is just drawing its prompt can put the old size back, as bash 3.2
                // does, the one of macOS. The worker cannot tell. When the size held, the system
                // does nothing.
                let is_newest = !(self.open.values())
                    .any(|open| matches!(open.reply, Pending::Resize(id, ..) if id == program));
                if answer.is_ok() && is_newest {
                    self.again.push((Instant::now() + HOLDS, program, size));
                }
                let _ = reply.send(answer);
            }
            Pending::ResizeAgain => {}
            // Nothing of it will come.
            Pending::Watch(program) if answer.is_err() => self.task.close_screen(program),
            Pending::Watch(_) => {}
        }
        true
    }
}

// ---- The connection ----

/// What matters of a frame.
enum Heard {
    Answer(Answer<Unread>),
    Refused(Refused),
    Ended(ProgramId, kea_protocol::worker::Exit),
    Screen(ProgramId, News),
    /// So many bytes of input did not reach the program.
    Dropped(ProgramId, u64, Reason),
    Other,
}

struct Conversation {
    stream: UnixStream,
    buffer: Vec<u8>,
}

impl Conversation {
    /// Can be dropped at any moment without losing anything.
    async fn next(&mut self) -> io::Result<Heard> {
        self.read(|said| match said {
            FromWorker::Answer(answer) => Heard::Answer(answer),
            FromWorker::Refused(refused) => Heard::Refused(refused),
            FromWorker::Tell(Tell::Ended { program, exit, .. }) => Heard::Ended(program, exit),
            FromWorker::Tell(Tell::Size { program, size, .. }) => {
                Heard::Screen(program, News::Size(size))
            }
            FromWorker::Tell(Tell::Cut { program, to, .. }) => {
                Heard::Screen(program, News::Cut { to })
            }
            FromWorker::Tell(Tell::InputDropped {
                program,
                bytes,
                reason,
            }) => Heard::Dropped(program, bytes, reason),
            FromWorker::Output(output) => Heard::Screen(
                output.program,
                News::Output {
                    at: output.at,
                    time: output.time,
                    bytes: output.bytes.to_vec(),
                },
            ),
            FromWorker::State(state) => Heard::Screen(
                state.program,
                News::State {
                    at: state.at,
                    size: state.size,
                    bytes: state.bytes.to_vec(),
                },
            ),
            FromWorker::Hello(_) | FromWorker::Tell(_) | FromWorker::Unknown { .. } => Heard::Other,
        })
        .await
    }

    /// The next frame that makes sense. One that does not is skipped.
    async fn read<T>(&mut self, what: impl Fn(FromWorker) -> T) -> io::Result<T> {
        loop {
            while let Some((frame, len)) = frame::split(&self.buffer).map_err(io::Error::other)? {
                let said = match FromWorker::decode(frame) {
                    Ok(said) => Some(what(said)),
                    // The answer to a request that has this number, or to none.
                    Err(malformed) => malformed.id.map(|id| {
                        what(FromWorker::Refused(Refused {
                            id: Some(id),
                            reason: Reason::System,
                            cause: None,
                            why: "its answer makes no sense".to_owned(),
                        }))
                    }),
                };
                self.buffer.drain(..len);
                if let Some(said) = said {
                    return Ok(said);
                }
            }
            self.buffer.reserve(64 << 10);
            if self.stream.read_buf(&mut self.buffer).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }

    /// Waits until the worker closes it.
    async fn over(mut self) {
        while self.next().await.is_ok() {}
    }
}

/// Tries until it is clear what is there. It waits for ever for a worker that lives and is silent.
async fn greet(core: &Core, id: &WorkerId, is_new: bool) -> Greeting {
    let socket = core.starter.worker_folder(id).join("socket");
    let begin = Instant::now();
    let mut turned_away = false;
    loop {
        match hello(&socket, &core.machine).await {
            Ok(greeting) => return greeting,
            Err(Failed::NotLet) if is_new && begin.elapsed() < LISTENS => {}
            Err(failed) => match (failed, core.starter.lives(id)) {
                (_, false) if is_new => return Greeting::NotStarted,
                (_, false) => return Greeting::Gone,
                // It could also be about to end, so once is not enough.
                (Failed::Closed, true) if turned_away => return Greeting::Foreign,
                (Failed::Closed, true) => turned_away = true,
                (Failed::NotLet, true) => {}
            },
        }
        // Nothing tells when a worker listens.
        let pause = match (begin.elapsed() < SILENT, turned_away) {
            (true, true) => 200,
            (true, false) => 10,
            (false, _) => 1000,
        };
        sleep(Duration::from_millis(pause)).await;
    }
}

enum Failed {
    /// There was no connection.
    NotLet,
    /// It ended before a hello and a list came.
    Closed,
}

async fn hello(socket: &Path, machine: &MachineId) -> Result<Greeting, Failed> {
    let stream = UnixStream::connect(socket)
        .await
        .map_err(|_| Failed::NotLet)?;
    let mut conversation = Conversation {
        stream,
        buffer: Vec::new(),
    };
    let hello = Hello {
        versions: VERSIONS,
        role: Role::Server,
        machine: machine.clone(),
        build: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let hello = hello.encode().map_err(|_| Failed::Closed)?;
    let closed = |_: io::Error| Failed::Closed;
    (conversation.stream.write_all(&hello).await).map_err(closed)?;
    let first = conversation.read(|said| match said {
        FromWorker::Hello(hello) => Some(hello),
        _ => None,
    });
    let Some(Hello {
        versions,
        role: Role::Worker { pid },
        ..
    }) = first.await.map_err(closed)?
    else {
        return Err(Failed::Closed);
    };
    match VERSIONS.agree(versions) {
        Agreement::Agreed { .. } => {}
        Agreement::TooOld => return Ok(Greeting::Unfit(conversation, WorkerState::TooOld { pid })),
        Agreement::TooNew => return Ok(Greeting::Unfit(conversation, WorkerState::TooNew { pid })),
    }
    loop {
        let programs = conversation.read(|said| match said {
            FromWorker::Tell(Tell::Programs { programs, .. }) => Some(programs),
            _ => None,
        });
        if let Some(programs) = programs.await.map_err(closed)? {
            let programs = programs.into_iter().map(readable).collect();
            return Ok(Greeting::Talks(conversation, pid, programs));
        }
    }
}
