//! Ends a program, by "Ending a program" in `docs/protocol.md`.

use std::sync::Arc;
use std::time::Duration;

use kea_protocol::state::WorkerId;
use kea_protocol::worker::{Ask, Process, Processes, ProgramId, Signal, Target};
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, timeout_at};

use crate::core::Core;
use crate::link::{Link, Trouble};

/// How long a program, and all that it started in its session, has to end by itself.
const GRACE: Duration = Duration::from_secs(5);
const ROUNDS: usize = 40;
const PAUSE: Duration = Duration::from_millis(50);

/// Goes on with the end of a program that somebody wanted, with nobody who waits for it.
pub async fn finish(core: Arc<Core>, worker: WorkerId, program: ProgramId) {
    let (tell, _) = oneshot::channel();
    end(core, worker, program, tell).await;
}

/// Ends it, and lets the worker forget it, which takes its pane away. `tell` gets what is left of
/// it. When there is trouble, this stops: the program stays as ending, and the next list of the
/// worker starts this again.
pub async fn end(
    core: Arc<Core>,
    worker: WorkerId,
    program: ProgramId,
    tell: oneshot::Sender<Result<Vec<Process>, Trouble>>,
) {
    let Some(link) = core.link(&worker) else {
        // The worker is gone, and the pane with it.
        let _ = tell.send(Ok(Vec::new()));
        return;
    };
    // On disk first, or a server that dies now would leave the end half done: the next one would not
    // know that somebody wanted it.
    core.settled().await;
    let left = match hang_up_and_kill(&link, program).await {
        Ok(left) => left,
        Err(trouble) => return drop(tell.send(Err(trouble))),
    };
    // One that nothing can end, such as on a dead network drive, can end much later.
    let tell = match left.is_empty() {
        true => Some(tell),
        false => {
            let _ = tell.send(Ok(left));
            None
        }
    };
    if link.ended(program).await {
        let forgotten = link.ask(Ask::Forget { program }).await;
        if let Some(tell) = tell {
            let _ = tell.send(forgotten.map(|_| Vec::new()));
        }
    }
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
        processes: Vec::new(),
    };
    match link.ask(Ask::Inspect { program }).await {
        Ok(answer) => Ok(answer.read().map_or(nothing, |answer| answer.result)),
        // The worker cannot say, and nobody else can.
        Err(Trouble::Refused(_)) => Ok(nothing),
        Err(trouble) => Err(trouble),
    }
}
