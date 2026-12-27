//! The orchestrator of a project: the pane whose agent leads the work. The state has it, and [`Model::orchestrates`]
//! changes it. What each agent is to the others, `AgentRole::of` says.

use std::sync::Arc;

use kea_protocol::state::{Message, MessageState, PaneId};

use crate::core::Core;
use crate::messages::{self, Caller, Saved, change};
use crate::model::{Model, PaneRef, Refusal};
use crate::registry::{Answer, Registry, fields};
use crate::tasks::now;

pub fn add(all: &mut Registry) {
    all.add_work(
        "pane.orchestrator",
        "Make the agent of a pane the orchestrator of its project, in the place of the one before: it leads the work, \
         gives larger parts to helpers, and owns the result. The pane keeps this when its agent starts again. The old \
         and the new one get one line",
        set,
    );
}

fields! {
    struct Set {
        /// The pane
        pane: PaneRef,
        /// It is not the orchestrator any more, and the project has none
        off: Option<bool>,
    }

    struct Nothing {}
}

async fn set(core: Arc<Core>, args: Set) -> Result<Answer<Nothing>, Refusal> {
    let is_on = args.off != Some(true);
    let (pane, before) = core.act(|draft| {
        let pane = draft.model.resolve(&args.pane)?;
        Ok((pane, draft.model.orchestrates(pane, is_on)?))
    })?;
    if is_on && before == Some(pane) {
        return Ok(Nothing {}.into());
    }
    let chain = Caller::chain();
    let told = change(&core, move |saved, model| {
        let caller = chain.iter().find_map(|id| model.pane_of_process(*id));
        let others = [Some(pane), before.filter(|before| *before != pane)];
        // Nobody hears of their own doing.
        for to in others
            .into_iter()
            .flatten()
            .filter(|to| Some(*to) != caller)
        {
            tell(saved, model, to, caller);
        }
        Ok(())
    });
    let notices = match told.await {
        Ok(()) => Vec::new(),
        Err(refusal) => vec![format!(
            "it is done, but no agent hears of it: {}",
            refusal.why
        )],
    };
    let result = Nothing {};
    Ok(Answer { result, notices })
}

/// Says what is so now, which can be newer than the change. Without an agent there, nobody needs to hear it.
fn tell(saved: &mut Saved, model: &Model, to: PaneId, caller: Option<PaneId>) {
    let Ok(at) = model.project_with(to) else {
        return;
    };
    let text = match model.projects[at].orchestrator {
        Some(now) if now == to => {
            "you are the orchestrator of your project now: you lead the work, give larger parts to helpers, and own the result".to_owned()
        }
        Some(PaneId(now)) => {
            format!("you are not the orchestrator of your project any more. The agent in pane {now} is")
        }
        None => "you are not the orchestrator of your project any more. It has none now".to_owned(),
    };
    saved.forget_role(to);
    if saved.agent_in(to, model).is_none() || saved.count(caller, to, now()).is_err() {
        return;
    }
    // Refused when too many wait there.
    let _ = messages::post(saved, model, |id| Message {
        id,
        from: None,
        name: None,
        to,
        answers: None,
        task: None,
        about_role: true,
        there: None,
        since: now(),
        state: MessageState::Waiting,
        text,
    });
}
