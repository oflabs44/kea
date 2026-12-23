//! The connection to one worker, in a task of its own. Nothing else waits for a worker: a command
//! gives the task a job, and gets one answer in bounded time.
//!
//! The task tells the state what the worker says, also when nobody waits for it any more. Nothing
//! is ever sent twice. When it is not clear what the worker did, a new connection tells: it begins
//! with the list of all programs.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::frame;
use kea_protocol::hello::{Agreement, Hello, MachineId, Role};
use kea_protocol::rpc::{Reason, Refused};
use kea_protocol::state::{ProjectId, WorkerId, WorkerState};
use kea_protocol::worker::{
    Answer, Ask, FromWorker, Listed, ProgramId, ProgramState, Request, Size, Start, Started, Tell,
    Unread, VERSIONS,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::core::Core;
use crate::ending;
use crate::launch;
use crate::model::{Refusal, readable};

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
        Refusal { reason, why }
    }
}

type Reply<T> = oneshot::Sender<Result<T, Trouble>>;

enum Job {
    Start(Box<Start>, Size, Reply<()>),
    Ask(Ask, Reply<Answer<Unread>>),
    /// Waits until the program ended. One that the worker does not have has ended.
    End(ProgramId, oneshot::Sender<()>),
    /// The IDs of all programs that the worker has.
    List(Reply<Vec<ProgramId>>),
}

impl Job {
    fn fail(self, trouble: Trouble) {
        // Whoever asked can be gone.
        match self {
            Job::Start(_, _, reply) => drop(reply.send(Err(trouble))),
            Job::Ask(_, reply) => drop(reply.send(Err(trouble))),
            Job::List(reply) => drop(reply.send(Err(trouble))),
            Job::End(..) => {}
        }
    }
}

/// Gives jobs to the task.
#[derive(Clone)]
pub struct Link(mpsc::UnboundedSender<Job>);

impl Link {
    pub async fn start(&self, start: Start, size: Size) -> Result<(), Trouble> {
        self.give(|reply| Job::Start(Box::new(start), size, reply))
            .await
    }

    pub async fn ask(&self, ask: Ask) -> Result<Answer<Unread>, Trouble> {
        self.give(|reply| Job::Ask(ask, reply)).await
    }

    /// Without those whose ID cannot be read.
    pub async fn programs(&self) -> Result<Vec<ProgramId>, Trouble> {
        self.give(Job::List).await
    }

    async fn give<T>(&self, job: impl FnOnce(Reply<T>) -> Job) -> Result<T, Trouble> {
        let (reply, answer) = oneshot::channel();
        // One that is not taken is dropped, and its reply too.
        let _ = self.0.send(job(reply));
        answer.await.unwrap_or(Err(Trouble::Gone))
    }

    /// `false`: the connection ended first.
    pub async fn ended(&self, program: ProgramId) -> bool {
        let (reply, ended) = oneshot::channel();
        let _ = self.0.send(Job::End(program, reply));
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
    let task = Task {
        core,
        id,
        jobs,
        unclear: BTreeMap::new(),
    };
    tokio::spawn(task.run(origin));
    Link(give)
}

struct Task {
    core: Arc<Core>,
    id: WorkerId,
    jobs: mpsc::UnboundedReceiver<Job>,
    /// Starts whose connection ended before the answer. The next list says if they happened.
    unclear: BTreeMap<ProgramId, Reply<()>>,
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
        let mut patience = SILENT;
        let mut pause = Duration::ZERO;
        loop {
            let greeting = self.greet(starting.take(), patience).await;
            let begin = Instant::now();
            match greeting {
                Greeting::Talks(conversation, pid, programs) => {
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
                Greeting::Gone => return self.gone(|| Trouble::Gone),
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
        self.core.starter.clean(&self.id);
        self.fail_all(trouble);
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
        for entry in &listed {
            match entry {
                Listed::Program(program) => {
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
        let ending = (self.core).learn(|model| model.worker_has(&self.id, pid, listed));
        for program in ending.unwrap_or_default() {
            tokio::spawn(ending::finish(self.core.clone(), self.id.clone(), program));
        }
        let mut talk = Talk {
            task: self,
            conversation,
            last: 0,
            open: BTreeMap::new(),
            programs,
            waiting: Vec::new(),
        };
        let end = talk.go(is_new).await;
        let open = std::mem::take(&mut talk.open);
        for (_, Open { reply, .. }) in open {
            match (reply, &end) {
                (Pending::Start(program, reply), End::Over | End::Released) => {
                    self.unclear.insert(program, reply);
                }
                (Pending::Start(_, reply), End::Silent) => {
                    let _ = reply.send(Err(Trouble::NoAnswer));
                }
                (Pending::Ask(reply) | Pending::Forget(_, reply), End::Silent) => {
                    let _ = reply.send(Err(Trouble::NoAnswer));
                }
                (Pending::Ask(reply) | Pending::Forget(_, reply), _) => {
                    let _ = reply.send(Err(Trouble::Gone));
                }
            }
        }
        end
    }
}

/// A request without an answer.
struct Open {
    since: Instant,
    reply: Pending,
}

enum Pending {
    Start(ProgramId, Reply<()>),
    Forget(ProgramId, Reply<Answer<Unread>>),
    Ask(Reply<Answer<Unread>>),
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
}

impl Talk<'_> {
    async fn go(&mut self, is_new: bool) -> End {
        // The first job of a new worker is still to come.
        let mut can_go = !is_new;
        loop {
            if can_go && self.programs.is_empty() && self.open.is_empty() {
                return End::Released;
            }
            let oldest = self.open.values().next().map(|open| open.since + SILENT);
            // The worker ends after it forgot its last program, so nothing more may go to it.
            let forgets = (self.open.values())
                .filter(|open| matches!(open.reply, Pending::Forget(..)))
                .count();
            let hears = forgets == 0 || forgets < self.programs.len();
            tokio::select! {
                frame = self.conversation.next() => match frame {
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
            Job::Start(start, size, reply) => {
                let program = start.program;
                let start = *start;
                (Ask::Start { start, size }, Pending::Start(program, reply))
            }
            Job::Ask(ask @ Ask::Forget { program }, reply) => {
                (ask, Pending::Forget(program, reply))
            }
            Job::Ask(ask, reply) => (ask, Pending::Ask(reply)),
        };
        self.last += 1;
        let id = self.last;
        let frame = match (Request { id, ask }).encode() {
            Ok(frame) => frame,
            Err(_) => {
                let refusal = Refusal {
                    reason: Reason::InvalidParams,
                    why: "the arguments and the environment are too long".to_owned(),
                };
                let trouble = Trouble::Refused(refusal);
                match reply {
                    Pending::Start(_, reply) => drop(reply.send(Err(trouble))),
                    Pending::Ask(reply) | Pending::Forget(_, reply) => {
                        drop(reply.send(Err(trouble)));
                    }
                }
                return Ok(());
            }
        };
        let since = Instant::now();
        self.open.insert(id, Open { since, reply });
        // A stopped worker takes nothing, and a start can be larger than what waits in between.
        match timeout(SILENT, self.conversation.stream.write_all(&frame)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(End::Over),
            Err(_) => Err(End::Silent),
        }
    }

    /// Whether it was an answer. The state gets the news before whoever asked.
    fn hear(&mut self, said: Said) -> bool {
        let core = &self.task.core;
        let worker = &self.task.id;
        let (id, answer) = match said {
            Said::Ended(program, exit) => {
                core.learn(|model| model.program_ended(worker, program, exit));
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
            Said::Other => return false,
            Said::Answer(answer) => (answer.id, Ok(answer)),
            Said::Refused(Refused {
                id: Some(id),
                reason,
                why,
            }) => (id, Err(Trouble::Refused(Refusal { reason, why }))),
            Said::Refused(Refused { id: None, .. }) => return false,
        };
        let Some(Open { reply, .. }) = self.open.remove(&id) else {
            return false;
        };
        match reply {
            Pending::Start(program, reply) => {
                // An answer that makes no sense still says that it runs. The next list has more.
                let started = answer.map(|answer| {
                    let pid = answer
                        .read::<Started>()
                        .map_or(0, |started| started.result.pid);
                    self.programs.insert(program, false);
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
                }
                let _ = reply.send(answer);
            }
            Pending::Ask(reply) => drop(reply.send(answer)),
        }
        true
    }
}

// ---- The connection ----

/// What matters of a frame.
enum Said {
    Answer(Answer<Unread>),
    Refused(Refused),
    Ended(ProgramId, kea_protocol::worker::Exit),
    Other,
}

struct Conversation {
    stream: UnixStream,
    buffer: Vec<u8>,
}

impl Conversation {
    /// Can be dropped at any moment without losing anything.
    async fn next(&mut self) -> io::Result<Said> {
        self.read(|said| match said {
            FromWorker::Answer(answer) => Said::Answer(answer),
            FromWorker::Refused(refused) => Said::Refused(refused),
            FromWorker::Tell(Tell::Ended { program, exit, .. }) => Said::Ended(program, exit),
            _ => Said::Other,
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
                        let (reason, why) =
                            (Reason::System, "its answer makes no sense".to_owned());
                        let id = Some(id);
                        what(FromWorker::Refused(Refused { id, reason, why }))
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
