//! Ends a Neovim, and starts another one for the same panes, such as after a change of its setup.
//!
//! [`Life`] has the states. Each one is on disk before the next step, so a server that starts in the middle goes on with
//! it ([`go_on`]). No Neovim ends that has text to lose: it looks itself, in the same step in which it ends.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use kea_nvim::Value;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Life, Window, WorkerId, WorkerState};
use kea_protocol::worker::ProgramId;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};

use crate::commands;
use crate::core::Core;
use crate::editor::{Editor, Restarts};
use crate::ending::{self, Wish};
use crate::model::{Neovim, Refusal, refuse};
use crate::nvim::{self, Nvim};

/// How long a server that just started looks for the worker of a Neovim.
const CONNECTS: Duration = Duration::from_secs(5);
/// How long the news takes that a program ended.
const ENDS: Duration = Duration::from_secs(1);
const LOOKS: Duration = Duration::from_millis(20);
/// Longer than an end and a start take.
const JOINS: Duration = Duration::from_secs(40);

/// Text that is not saved: its Neovim, its buffer, and its file.
pub type Unsaved = (ProgramId, u64, String);

/// Why nothing restarts.
pub enum No {
    Unsaved(Vec<Unsaved>),
    Refused(Refusal),
}

impl From<Refusal> for No {
    fn from(refusal: Refusal) -> No {
        No::Refused(refusal)
    }
}

/// How the old one goes.
enum Leaves {
    /// It is asked, and can refuse.
    Asked,
    /// It never showed a file, such as when its setup hangs. So nothing is lost, and nobody can ask it.
    Unasked,
}

/// Restarts these: all of them, or none when one of them cannot. It waits until their files are open again. `saves`: the
/// buffers that somebody wants saved before. Gives the errors that they had at the start, such as one in the setup.
pub async fn restart(
    core: &Arc<Core>,
    programs: Vec<ProgramId>,
    saves: &[(ProgramId, u64)],
) -> Result<BTreeSet<String>, No> {
    let mut ready = Vec::new();
    let mut unsaved = Vec::new();
    let mut to_save = Vec::new();
    for program in programs {
        let Some(found) = core.look(|model| model.neovim(program)) else {
            continue;
        };
        let process = match found.state {
            Life::Running { pid } => Some(pid),
            // It restarts already, and is only waited for.
            Life::Restarting { .. } | Life::StartingAgain | Life::Starting => None,
            Life::Ended(_) | Life::Ending | Life::Lost => {
                return Err(ended().into());
            }
        };
        let id = (program, process);
        if process.is_none() || !shows_a_file(&found) {
            ready.push((id, None));
            continue;
        }
        let Some(editor) = editor_of(core, &found, program) else {
            return Err(no_answer().into());
        };
        match editor.restarts().await? {
            Restarts::Can(at, left) => ready.push((id, Some((at, left)))),
            Restarts::Unsaved(texts) => {
                let is_new = |(buffer, _): &(u64, String)| !saves.contains(&(program, *buffer));
                if texts.iter().any(is_new) {
                    let texts = texts.into_iter();
                    unsaved.extend(texts.map(|(buffer, file)| (program, buffer, file)));
                } else {
                    let buffers = texts.into_iter().map(|(buffer, _)| buffer).collect();
                    to_save.push((id, editor, buffers));
                }
            }
        }
    }
    if !unsaved.is_empty() {
        return Err(No::Unsaved(unsaved));
    }
    for (id, editor, buffers) in to_save {
        editor.save(buffers).await?;
        match editor.restarts().await? {
            Restarts::Can(at, left) => ready.push((id, Some((at, left)))),
            Restarts::Unsaved(texts) => {
                let texts = texts.into_iter();
                let texts = texts.map(|(buffer, file)| (id.0, buffer, file));
                return Err(No::Unsaved(texts.collect()));
            }
        }
    }
    let mut all = JoinSet::new();
    for ((program, process), places) in ready {
        let how = match &places {
            Some(_) => Leaves::Asked,
            None => Leaves::Unasked,
        };
        let (at, left) = places.unzip();
        let at = at.unwrap_or_default();
        let core = core.clone();
        all.spawn(async move {
            let begins = match process {
                Some(pid) => core.act(|draft| Ok(draft.model.restarts(program, pid, &at)))?,
                None => false,
            };
            match begins {
                true => {
                    if let Some(left) = left {
                        core.leaves(program, left);
                    }
                    // It goes on when nobody waits any more.
                    let goes = tokio::spawn(go(core.clone(), program, how));
                    goes.await
                        .unwrap_or_else(|_| failed("the restart stopped"))?;
                }
                false => joins(&core, program).await?,
            }
            opens(&core, program).await
        });
    }
    let mut done = Ok(());
    // Neovims that share a setup have the same ones.
    let mut errors = BTreeSet::new();
    while let Some(one) = all.join_next().await {
        match one.unwrap_or_else(|_| failed("the restart stopped")) {
            Ok(one) => errors.extend(one),
            Err(why) => done = done.and(Err(why)),
        }
    }
    done.map_err(No::Refused)?;
    Ok(errors)
}

fn ended() -> Refusal {
    Refusal::new(
        Reason::Ended,
        "the Neovim of this pane has ended. Close the pane, and open the file again",
    )
}

fn no_answer() -> Refusal {
    Refusal::new(
        Reason::NoAnswer,
        "the worker of this editor does not answer",
    )
}

fn failed<T>(why: &str) -> Result<T, Refusal> {
    refuse(Reason::System, why)
}

fn editor_of(core: &Core, found: &Neovim, program: ProgramId) -> Option<Editor> {
    core.editor(found.worker.as_ref()?, program)
}

fn shows_a_file(found: &Neovim) -> bool {
    (found.panes.iter()).any(|(_, editor)| editor.window == Window::Open)
}

/// Somebody else restarts it.
async fn joins(core: &Core, program: ProgramId) -> Result<(), Refusal> {
    let is_done = core.until(|model| {
        !model.neovim(program).is_some_and(|found| {
            matches!(found.state, Life::Restarting { .. } | Life::StartingAgain)
        })
    });
    match timeout(JOINS, is_done).await {
        Ok(()) => Ok(()),
        Err(_) => refuse(Reason::NoAnswer, "the editor still restarts"),
    }
}

/// Waits until its files are open, or its setup asks something. Gives the errors that it had until then.
async fn opens(core: &Core, program: ProgramId) -> Result<Vec<String>, Refusal> {
    let found = core.look(|model| model.neovim(program));
    let editor = found.and_then(|found| editor_of(core, &found, program));
    match editor {
        Some(editor) => Ok(editor.to_show().await?.errors()),
        None => refuse(Reason::Ended, "Neovim ended as it started again"),
    }
}

/// For a server that starts: what the last one did not finish.
pub fn go_on(core: &Arc<Core>) {
    let is_begun = |state| matches!(state, Life::Restarting { .. } | Life::StartingAgain);
    for program in core.look(|model| model.neovims_that(is_begun)) {
        goes_on(core, program);
    }
}

pub fn goes_on(core: &Arc<Core>, program: ProgramId) {
    tokio::spawn(go(core.clone(), program, Leaves::Asked));
}

/// From any state of a restart to its end.
async fn go(core: Arc<Core>, program: ProgramId, how: Leaves) -> Result<(), Refusal> {
    let done = steps(&core, program, how).await;
    if done.is_err() {
        core.learn(|model| model.restarts_not(program));
        core.leaves_nothing(program);
        let found = core.look(|model| model.neovim(program));
        if let Some(editor) = found.and_then(|found| editor_of(&core, &found, program)) {
            editor.stays();
        }
    }
    done
}

async fn steps(core: &Arc<Core>, program: ProgramId, how: Leaves) -> Result<(), Refusal> {
    // Or the next server would take its end for one that somebody wanted, and its panes would go.
    core.settled().await;
    // A server that just started does not know yet what runs.
    let is_known = core.until(|model| {
        let worker = model.neovim(program).and_then(|found| found.worker);
        let mut workers = model.workers.iter();
        !workers.any(|one| Some(&one.id) == worker.as_ref() && one.state == WorkerState::Connecting)
    });
    let _ = timeout(CONNECTS, is_known).await;
    let Some(found) = core.look(|model| model.neovim(program)) else {
        return Ok(());
    };
    if let (Life::Restarting { .. }, Some(worker)) = (&found.state, &found.worker) {
        ends(core, worker, program, how).await?;
    }
    let state = core.look(|model| {
        model
            .neovim(program)
            .map(|found| (found.state, found.panes))
    });
    match state {
        Some((Life::StartingAgain, panes)) => {
            // Its worker went before it did. With a second one, nobody would see the text in the first.
            let until = Instant::now() + ENDS;
            while core.starter.left_neovim(program).is_some() {
                if Instant::now() > until {
                    return refuse(
                        Reason::Ended,
                        "the worker of this editor is gone, and its Neovim still runs",
                    );
                }
                sleep(LOOKS).await;
            }
            commands::start_again(core, panes[0].0).await
        }
        // Its worker does not answer.
        Some((Life::Restarting { .. }, _)) => Err(no_answer()),
        _ => Ok(()),
    }
}

async fn ends(
    core: &Arc<Core>,
    worker: &WorkerId,
    program: ProgramId,
    how: Leaves,
) -> Result<(), Refusal> {
    let (Some(link), Some(editor)) = (core.link(worker), core.editor(worker, program)) else {
        return Err(no_answer());
    };
    let _turn = match how {
        Leaves::Asked => tokio::select! {
            // It ended before a server died, or just now.
            true = link.ended(program) => None,
            left = editor.leave() => match left {
                Ok(turn) => {
                    // A hang-up in the middle of its end makes Neovim leave its swap files.
                    let _ = timeout(ENDS, link.ended(program)).await;
                    Some(turn)
                }
                // Its connection ended without a word. When it ended too, another one can start.
                Err(why) if why.reason == Reason::Ended => {
                    match timeout(ENDS, link.ended(program)).await {
                        Ok(true) => None,
                        _ => return Err(why),
                    }
                }
                Err(why) => return Err(why),
            },
        },
        Leaves::Unasked => {
            editor.leaves_unasked();
            None
        }
    };
    let (tell, told) = oneshot::channel();
    tokio::spawn(ending::end(
        core.clone(),
        worker.clone(),
        program,
        Wish::Always,
        tell,
    ));
    // What became of it is in the state.
    let _ = told.await;
    Ok(())
}

/// All of the profile, because they share one setup. When there is text to save, or something is in the way, the person
/// hears it in the Neovim that they are in.
pub async fn for_person(core: Arc<Core>, nvim: Nvim, saves: Vec<(ProgramId, u64)>) {
    let says = match restart(&core, running(&core), &saves).await {
        // Its notes say what is wrong in the setup.
        Ok(_) => return,
        Err(No::Unsaved(texts)) => {
            let texts = texts.into_iter().map(|(program, buffer, file)| {
                Value::Array(vec![program.0.into(), buffer.into(), file.into()])
            });
            nvim::lua("ask_restart", vec![Value::Array(texts.collect())])
        }
        Err(No::Refused(refusal)) => nvim::lua("not_restarted", vec![refusal.why.into()]),
    };
    nvim.tell("nvim_exec_lua", says);
}

/// Those that run, and those that somebody restarts already.
pub fn running(core: &Core) -> Vec<ProgramId> {
    core.look(|model| {
        model.neovims_that(|state| match state {
            Life::Running { .. } | Life::Restarting { .. } | Life::StartingAgain => true,
            Life::Starting | Life::Ended(_) | Life::Ending | Life::Lost => false,
        })
    })
}
