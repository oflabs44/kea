//! Ends a program, by "Ending a program" in `docs/protocol.md`.

use std::sync::Arc;
use std::time::Duration;

use kea_protocol::state::WorkerId;
use kea_protocol::worker::{Ask, Process, Processes, ProgramId, Signal, Target};
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, timeout_at};

use crate::core::Core;
use crate::link::{Link, Trouble};
use crate::shell;

/// How long a program, and all that it started in its session, has to end by itself.
const GRACE: Duration = Duration::from_secs(5);
const ROUNDS: usize = 40;
pub const PAUSE: Duration = Duration::from_millis(50);

/// Which program is to end.
#[derive(Clone, Copy)]
pub enum Wish {
    /// This one, whatever it does.
    Always,
    /// The shell with this process, and only while it is idle.
    IfIdle { pid: u32 },
}

pub enum Outcome {
    /// With what nothing can end.
    Ended { left: Vec<Process> },
    /// The shell was not idle any more. It goes on, in a hidden pane.
    Kept,
}

/// Goes on with the end of a program that somebody wanted, with nobody who waits for it.
pub async fn finish(core: Arc<Core>, worker: WorkerId, program: ProgramId) {
    let (tell, _) = oneshot::channel();
    end(core, worker, program, Wish::Always, tell).await;
}

/// Ends it, and lets the worker forget it, which takes its pane away. `tell` gets what became of
/// it. When there is trouble, this stops: the program stays as ending, and the next list of the
/// worker starts this again.
pub async fn end(
    core: Arc<Core>,
    worker: WorkerId,
    program: ProgramId,
    wish: Wish,
    tell: oneshot::Sender<Result<Outcome, Trouble>>,
) {
    let nothing_left = || Outcome::Ended { left: Vec::new() };
    let Some(link) = core.link(&worker) else {
        // The worker is gone, and the pane with it.
        let _ = tell.send(Ok(nothing_left()));
        return;
    };
    // On disk first, or a server that dies now would leave the end half done: the next one would not
    // know that somebody wanted it.
    core.settled().await;
    // That can take long, and the shell can have got something to do.
    if let Wish::IfIdle { pid } = wish
        && is_busy(&link, program, pid).await
    {
        core.learn(|model| model.keep(&worker, program, pid));
        // When it ended just before that, the state had no place for the news.
        if inspect(&link, program)
            .await
            .is_ok_and(|found| !has(&found, pid))
        {
            core.learn(|model| model.missed_end(&worker, program));
        }
        let _ = tell.send(Ok(Outcome::Kept));
        return;
    }
    link.leave_screen(program);
    let left = match hang_up_and_kill(&link, program).await {
        Ok(left) => left,
        Err(trouble) => return drop(tell.send(Err(trouble))),
    };
    // One that nothing can end, such as on a dead network drive, can end much later.
    let tell = match left.is_empty() {
        true => Some(tell),
        false => {
            let _ = tell.send(Ok(Outcome::Ended { left }));
            None
        }
    };
    if link.ended(program).await {
        let forgotten = link.ask(Ask::Forget { program }).await;
        if let Some(tell) = tell {
            let _ = tell.send(forgotten.map(|_| nothing_left()));
        }
    }
}

/// Whether the shell lives and does something. Nobody knows that of a worker that does not answer,
/// so then it counts as busy.
async fn is_busy(link: &Link, program: ProgramId, pid: u32) -> bool {
    match inspect(link, program).await {
        Ok(found) => has(&found, pid) && !shell::is_idle(pid, &found),
        Err(trouble) => matches!(trouble, Trouble::NoAnswer),
    }
}

fn has(found: &Processes, pid: u32) -> bool {
    found.processes.iter().any(|process| process.pid == pid)
}

async fn hang_up_and_kill(link: &Link, program: ProgramId) -> Result<Vec<Process>, Trouble> {
    let until = Instant::now() + GRACE;
    signal(link, program, Signal::Hup).await?;
    // A stopped process only acts on a signal when it goes on.
    signal(link, program, Signal::Cont).await?;
    // The time is for all of the session. It goes on at once when nothing is left.
    let by_itself = async {
        if !link.ended(program).await {
            return Err(Trouble::Gone);
        }
        while !running(link, program).await?.is_empty() {
            sleep(PAUSE).await;
        }
        Ok(())
    };
    if let Ok(ended) = timeout_at(until, by_itself).await {
        return ended.map(|()| Vec::new());
    }
    // Also what ignored the hang-up, such as one with `nohup`: somebody said that the pane must
    // end. This is the one place that decides it. What left the session is not touched.
    let mut left = running(link, program).await?;
    for _ in 0..ROUNDS {
        if left.is_empty() {
            break;
        }
        signal(link, program, Signal::Kill).await?;
        left = running(link, program).await?;
        if !left.is_empty() {
            sleep(PAUSE).await;
        }
    }
    Ok(left)
}

async fn signal(link: &Link, program: ProgramId, signal: Signal) -> Result<(), Trouble> {
    let to = Target::Session;
    let asked = link.ask(Ask::Signal {
        program,
        to,
        signal,
    });
    match asked.await {
        // Such as a process of another user. The others are still worth a try.
        Ok(_) | Err(Trouble::Refused(_)) => Ok(()),
        Err(trouble) => Err(trouble),
    }
}

/// Every process of the program's session.
pub async fn running(link: &Link, program: ProgramId) -> Result<Vec<Process>, Trouble> {
    inspect(link, program).await.map(|found| found.processes)
}

/// What the program has running.
pub async fn inspect(link: &Link, program: ProgramId) -> Result<Processes, Trouble> {
    let nothing = Processes {
        foreground: None,
        line_mode: None,
        processes: Vec::new(),
    };
    match link.ask(Ask::Inspect { program }).await {
        Ok(answer) => Ok(answer.read().map_or(nothing, |answer| answer.result)),
        // The worker cannot say, and nobody else can.
        Err(Trouble::Refused(_)) => Ok(nothing),
        Err(trouble) => Err(trouble),
    }
}
