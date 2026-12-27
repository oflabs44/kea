//! Looks for what a task waits for outside of Kea: a time, or a command that ends with 0. Only the server that has
//! the task does it. What happened is saved in one step with the line for the agent (`tasks::wake`): a server that
//! dies before that step looks again, and one that dies after it has nothing more to look for.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::future::pending;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_protocol::state::{Task, Watch};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::core::{Core, Phase};
use crate::tasks::{self, Event};
use crate::{environment, login, sys};

/// So many commands run at the same time, also after a new start with many tasks.
const AT_ONCE: usize = 4;
/// Of the end of an output.
const LINES: usize = 5;
const CHARACTERS: usize = 500;

/// Every pause and limit here.
#[derive(Clone, Copy)]
struct Times {
    /// Between two looks. Within these, it is a quarter of the time that the task has waited: soon after a short
    /// wait, and seldom in a long one.
    shortest: Duration,
    longest: Duration,
    /// Then a command and all that it started end.
    runs: Duration,
    /// The clock of a sleep stands still while the machine sleeps, so nothing sleeps longer than this.
    naps: Duration,
    /// So long an agent rests, or waits for the person, before anybody hears of it.
    rests: Duration,
}

impl Times {
    fn get() -> Times {
        // For tests: all of them are so many times shorter. They can never be longer.
        let by = std::env::var("KEA_WATCH_FASTER").ok();
        let by = by.and_then(|by| by.parse().ok()).unwrap_or(1).max(1);
        Times {
            shortest: Duration::from_secs(15) / by,
            longest: Duration::from_secs(10 * 60) / by,
            runs: Duration::from_secs(60) / by,
            naps: Duration::from_secs(20) / by,
            rests: Duration::from_secs(2 * 60) / by,
        }
    }
}

/// What `task.show` and `task.list` add to a task whose command runs now and then. It is not saved, because it changes
/// with each look.
#[derive(Default)]
pub struct Watches {
    looks: Mutex<BTreeMap<u64, Look>>,
    /// The commands that run now, each by the process that leads its session, with its task.
    runs: Mutex<BTreeMap<u32, u64>>,
}

/// A command that runs, as long as this is there.
struct Runs<'a>(&'a Watches, u32);

impl Drop for Runs<'_> {
    fn drop(&mut self) {
        self.0.runs().remove(&self.1);
    }
}

#[derive(Default)]
struct Look {
    /// `None`: it runs, or waits for its turn.
    next: Option<u64>,
    output: Option<String>,
}

impl Watches {
    fn all(&self) -> MutexGuard<'_, BTreeMap<u64, Look>> {
        self.looks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn runs(&self) -> MutexGuard<'_, BTreeMap<u32, u64>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The task whose command a program comes from. `chain`: [`Caller::chain`](crate::messages::Caller::chain).
    pub fn task_of(&self, chain: &[u32]) -> Option<u64> {
        let runs = self.runs();
        chain.iter().find_map(|process| runs.get(process).copied())
    }

    pub fn add_to(&self, task: &mut Task) {
        let id = task.id;
        if let Some(Watch::Command { next, .. }) = task.watch_mut()
            && let Some(look) = self.all().get(&id)
        {
            *next = look.next;
            task.output.clone_from(&look.output);
        }
    }
}

/// One waiting of one task. A new waiting is another one.
#[derive(Clone, PartialEq)]
pub struct Waiting {
    pub task: u64,
    since: u64,
    watch: Watch,
}

impl Waiting {
    pub fn of(task: &Task) -> Option<Waiting> {
        let mut watch = task.watch()?.clone();
        if let Watch::Command { told, .. } = &mut watch {
            *told = false;
        }
        let (task, since) = (task.id, task.since);
        Some(Waiting { task, since, watch })
    }
}

/// Ends its work, and with it the command, when nobody waits for it any more.
struct Follows(JoinHandle<()>);

impl Drop for Follows {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Follows each task that has something to look for, until the server stops.
pub async fn run(core: Arc<Core>) {
    let times = Times::get();
    let places = Arc::new(Semaphore::new(AT_ONCE));
    let mut changes = core.messages.changes();
    let mut all: Vec<(Waiting, Follows)> = Vec::new();
    // The programs in the panes, and the links of their agents, come first.
    let mut comes = Box::pin(sleep(times.shortest));
    tokio::select! {
        () = &mut comes => {}
        () = core.reaches(Phase::Stopping) => return,
    }
    loop {
        changes.borrow_and_update();
        let tasks = core.look(|model| core.messages.read(model)).tasks;
        let now: Vec<_> = tasks.iter().filter_map(Waiting::of).collect();
        all.retain(|(old, _)| now.contains(old));
        (core.watches.all()).retain(|id, _| all.iter().any(|(own, _)| own.task == *id));
        for new in now {
            if all.iter().all(|(old, _)| *old != new) {
                core.watches.all().insert(new.task, Look::default());
                let follows = follow(core.clone(), times, places.clone(), new.clone());
                all.push((new, Follows(tokio::spawn(follows))));
            }
        }
        tokio::select! {
            // The sender is in `core`.
            _ = changes.changed() => {}
            () = core.reaches(Phase::Stopping) => return,
        }
    }
}

/// Looks at the agents of the tasks, for as long as one is there. It begins later, for the same reason as [`run`].
pub async fn agents(core: Arc<Core>) {
    let times = Times::get();
    let began = tasks::now();
    let mut changes = core.messages.changes();
    let mut gone = Vec::new();
    loop {
        changes.borrow_and_update();
        let all = core.look(|model| core.messages.read(model)).tasks;
        let next = async {
            if all.iter().all(|task| task.pane().is_none()) {
                // The sender is in `core`.
                let _ = changes.changed().await;
            }
            sleep(times.shortest).await;
        };
        tokio::select! {
            () = next => {}
            () = core.reaches(Phase::Stopping) => return,
        }
        gone = tasks::look_at_agents(&core, (began, times.rests.as_secs()), &gone).await;
    }
}

async fn follow(core: Arc<Core>, times: Times, places: Arc<Semaphore>, waiting: Waiting) {
    let id = waiting.task;
    loop {
        let event = match &waiting.watch {
            Watch::Time { at } => {
                nap_until(UNIX_EPOCH + Duration::from_secs(*at), times.naps).await;
                Some(Event::Time)
            }
            Watch::Command {
                run, folder, limit, ..
            } => {
                let folder = PathBuf::from(OsString::from(folder.clone()));
                let place = places.acquire().await;
                let (ended, output) = look(&core, id, run, folder, times.runs).await;
                drop(place);
                if let Some(look) = core.watches.all().get_mut(&id) {
                    look.output = output;
                }
                let is_late = waited(&waiting) >= Duration::from_secs(*limit);
                match ended {
                    Ended::Well => Some(Event::Command),
                    Ended::CannotRun => Some(Event::CannotRun),
                    Ended::NotYet if is_late => Some(Event::Late),
                    Ended::NotYet => None,
                }
            }
        };
        if let Some(event) = event {
            let output = core.watches.all().get(&id).and_then(|l| l.output.clone());
            // On its own: the change that it makes ends this one.
            let wakes = tasks::wake(core.clone(), waiting.clone(), event, output);
            let _ = tokio::spawn(wakes).await;
        }
        // Also when it could not be saved, such as on a full disk.
        let pause = (waited(&waiting) / 4).clamp(times.shortest, times.longest);
        let next = SystemTime::now() + pause;
        if let Some(look) = core.watches.all().get_mut(&id) {
            look.next = next.duration_since(UNIX_EPOCH).ok().map(|at| at.as_secs());
        }
        nap_until(next, times.naps).await;
        if let Some(look) = core.watches.all().get_mut(&id) {
            look.next = None;
        }
    }
}

fn waited(waiting: &Waiting) -> Duration {
    let since = UNIX_EPOCH + Duration::from_secs(waiting.since);
    SystemTime::now().duration_since(since).unwrap_or_default()
}

/// By the clock of the wall, which goes on while the machine sleeps.
async fn nap_until(moment: SystemTime, naps: Duration) {
    while let Ok(left) = moment.duration_since(SystemTime::now())
        && !left.is_zero()
    {
        sleep(left.min(naps)).await;
    }
}

enum Ended {
    Well,
    /// Any other end, also by the limit.
    NotYet,
    /// The shell did not find its program, or may not run it.
    CannotRun,
}

/// Runs the command once, with the environment of the login shell, as a program in a new pane has it. It and its group
/// end when this is dropped, and also when somebody kills the server.
async fn look(
    core: &Core,
    task: u64,
    run: &str,
    folder: PathBuf,
    limit: Duration,
) -> (Ended, Option<String>) {
    let (login, _) = core.login.get().await;
    let env = environment::for_program(&login, &core.starter)
        .0
        .into_iter();
    let mut command = Command::new("/bin/sh");
    command.args(["-c", login::WATCHED, "/bin/sh", "-c"]);
    // Both in one pipe, so that they are in their order.
    command.args(["exec 2>&1; eval \"$0\"", run]);
    command.env_clear();
    command.envs(env.map(|(name, value)| (OsString::from(name), OsString::from(value))));
    command.current_dir(folder);
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    command.stderr(Stdio::null());
    sys::lead_a_session(&mut command);
    let mut child = match tokio::process::Command::from(command).spawn() {
        Ok(child) => child,
        Err(e) => return (Ended::CannotRun, Some(format!("cannot run it: {e}"))),
    };
    // Before the next await, so also before this server hears from the command.
    let _runs = child.id().map(|process| {
        core.watches.runs().insert(process, task);
        Runs(&core.watches, process)
    });
    let watch = child.stdin.take();
    let mut from = child.stdout.take().expect("it is a pipe");
    let mut said = Vec::new();
    let ends = async {
        // Its end, or that of the limit, also ends what it left behind.
        let _watch = watch;
        child.wait().await
    };
    let status = tokio::select! {
        status = timeout(limit, ends) => status,
        () = async { read(&mut from, &mut said).await; pending().await } => unreachable!(),
    };
    // Not for ever: a program can have left the group with the pipe.
    let _ = timeout(limit / 60, read(&mut from, &mut said)).await;
    let said = end_of(&String::from_utf8_lossy(&said));
    match status.map(|status| status.map(|status| status.code())) {
        Ok(Ok(Some(0))) => (Ended::Well, said),
        // sh(1) has these two for it.
        Ok(Ok(Some(126 | 127))) => (Ended::CannotRun, said),
        Ok(_) => (Ended::NotYet, said),
        Err(_) => {
            let late = format!("{}\nKea ended it after {limit:?}", said.unwrap_or_default());
            (Ended::NotYet, Some(late.trim_start().to_owned()))
        }
    }
}

/// Keeps the end of the output. Nothing is lost when this is dropped.
async fn read(from: &mut (impl AsyncRead + Unpin), said: &mut Vec<u8>) {
    while let Ok(1..) = from.read_buf(said).await {
        // Four bytes are the longest character.
        let more = said.len().saturating_sub(CHARACTERS * 4);
        said.drain(..more);
    }
}

fn end_of(said: &str) -> Option<String> {
    let said = said.trim();
    let more = said.chars().count().saturating_sub(CHARACTERS);
    let said: String = said.chars().skip(more).collect();
    let lines: Vec<_> = said.lines().collect();
    let last = lines[lines.len().saturating_sub(LINES)..].join("\n");
    (!last.is_empty()).then_some(last)
}
