//! Which agents work for which one, from the tasks of the server, and the order of a project in the sidebar: each
//! tab, and below it the agents that work for a pane in it.

use std::collections::{HashMap, HashSet};

use kea_client::{
    Need, Pane, PaneId, PaneStatus, ProgramStatus, Project, ProjectId, Tab, TabId, Task, TaskState,
    WaitsFor,
};

use crate::agent;
use crate::layout::{Rect, place};
use crate::link::Work;
use crate::machine::{At, On};
use crate::sidebar::Waiting;

/// What a pane does for another one.
#[derive(Clone, Copy)]
struct Does<'a> {
    /// The orchestrator, which does nothing for another pane.
    lead: PaneId,
    task: &'a Task,
}

pub struct Teams<'a> {
    work: &'a Work,
    /// The project of each pane that a tab shows.
    shown: HashMap<PaneId, ProjectId>,
    agents: HashMap<PaneId, Does<'a>>,
}

/// A tab, and who works for the panes in it.
pub struct Group<'a> {
    pub tab: &'a Tab,
    /// Those with no row of their own. There is always one.
    pub panes: Vec<&'a Pane>,
    pub agents: Vec<Agent<'a>>,
}

/// It has a row of its own, below its orchestrator, also when it shares its tab.
#[derive(Clone, Copy)]
pub struct Agent<'a> {
    /// `None`: it is hidden.
    pub tab: Option<&'a Tab>,
    pub pane: &'a Pane,
}

/// The pane that does this task, or that did it.
pub fn by(task: &Task) -> Option<PaneId> {
    match task.state {
        TaskState::Done { pane, .. } => pane,
        _ => task.pane(),
    }
}

fn is_done(task: &Task) -> bool {
    matches!(task.state, TaskState::Done { .. })
}

pub fn shown(tab: &Tab) -> impl Iterator<Item = &Pane> {
    let panes = place(&tab.layout, Rect::default()).panes;
    panes.into_iter().map(|(pane, _)| pane)
}

/// Those in the tabs, and then the hidden ones.
fn panes(project: &Project) -> impl Iterator<Item = Agent<'_>> {
    let tabs = project.tabs.iter().flat_map(|tab| {
        let tab_of = Some(tab);
        shown(tab).map(move |pane| Agent { tab: tab_of, pane })
    });
    let hidden = project.hidden.iter().map(|hidden| &hidden.pane);
    tabs.chain(hidden.map(|pane| Agent { tab: None, pane }))
}

impl<'a> Teams<'a> {
    pub fn new(work: &'a Work) -> Teams<'a> {
        let mut there = HashSet::new();
        let mut shown = HashMap::new();
        for project in &work.projects {
            for Agent { tab, pane } in panes(project) {
                there.insert(pane.id);
                if tab.is_some() {
                    shown.insert(pane.id, project.id);
                }
            }
        }
        // Of each pane the newest task, but one that is done only when none is open.
        let mut newest: HashMap<PaneId, (PaneId, &Task)> = HashMap::new();
        for task in &work.tasks {
            let (Some(from), Some(by)) = (task.giver.pane(), by(task)) else {
                continue;
            };
            let old = newest.get(&by);
            let counts = old.is_none_or(|(_, old)| is_done(old) || !is_done(task));
            if from != by && counts && there.contains(&from) && there.contains(&by) {
                newest.insert(by, (from, task));
            }
        }
        let mut newest: Vec<_> = newest.into_iter().collect();
        newest.sort_by_key(|(_, (_, task))| task.id);
        let mut from: HashMap<PaneId, PaneId> = HashMap::new();
        let mut agents = HashMap::new();
        for (pane, (gave, task)) in newest {
            // The newest task of a circle makes no connection, so there is always an end.
            if top(&from, gave) != pane {
                from.insert(pane, gave);
                agents.insert(pane, Does { lead: gave, task });
            }
        }
        for does in agents.values_mut() {
            does.lead = top(&from, does.lead);
        }
        Teams {
            work,
            shown,
            agents,
        }
    }

    /// The order that one sees, also of what is folded.
    pub fn groups(&self, project: &'a Project) -> Vec<Group<'a>> {
        let below: Vec<_> = panes(project)
            .filter(|agent| self.is_below(project, agent.pane.id))
            .collect();
        let groups = project.tabs.iter().map(|tab| {
            let panes: Vec<_> = shown(tab)
                .filter(|pane| !self.is_below(project, pane.id))
                .collect();
            let is_ours = |id: PaneId| {
                let lead = self.agents.get(&id).map(|does| does.lead);
                lead.is_some_and(|lead| panes.iter().any(|pane| pane.id == lead))
            };
            let agents = below.iter().filter(|agent| is_ours(agent.pane.id));
            Group {
                tab,
                agents: agents.copied().collect(),
                panes,
            }
        });
        groups.filter(|group| !group.panes.is_empty()).collect()
    }

    /// Whether this pane of the project has a row below its orchestrator. That one can also be hidden, or in another
    /// project. Then the pane stays where it is.
    pub fn is_below(&self, project: &Project, pane: PaneId) -> bool {
        let lead = self.agents.get(&pane).map(|does| does.lead);
        lead.is_some_and(|lead| self.shown.get(&lead) == Some(&project.id))
    }

    fn reported(&self, pane: PaneId) -> Option<&'a PaneStatus> {
        self.work.statuses.iter().find(|agent| agent.pane == pane)
    }

    /// Of its agent. One whose task waits for the person needs them, also when it has ended its turn.
    pub fn status(&self, pane: PaneId) -> Option<ProgramStatus> {
        let status = self.reported(pane).map(|agent| agent.reported.status);
        match (status, self.wanted(pane)) {
            (Some(ProgramStatus::Blocked { .. }), _) | (_, None) => status,
            (_, Some(_)) => Some(ProgramStatus::Blocked { kind: None::<Need> }),
        }
    }

    /// What its task wants from the person.
    fn wanted(&self, pane: PaneId) -> Option<&'a str> {
        match &self.agents.get(&pane)?.task.state {
            TaskState::Waits {
                on: WaitsFor::Person(wanted),
                ..
            } => Some(&wanted.title),
            _ => None,
        }
    }

    /// What it does, in a few words.
    pub fn says(&self, pane: PaneId) -> Option<&'a str> {
        let task = self.agents.get(&pane)?.task;
        let title = if is_done(task) { "done" } else { &task.title };
        Some(self.wanted(pane).unwrap_or(title))
    }

    /// The name of the pane that it works for.
    pub fn lead(&self, pane: PaneId) -> Option<String> {
        self.called(self.agents.get(&pane)?.lead)
    }

    /// The name of this pane, if it is still there.
    pub fn called(&self, pane: PaneId) -> Option<String> {
        let mut all = self.work.projects.iter().flat_map(panes);
        Some(self.name(all.find(|agent| agent.pane.id == pane)?))
    }

    /// Its own name, or that of a tab that has only this pane, or what runs in it.
    pub fn name(&self, agent: Agent) -> String {
        let of_tab = agent.tab.filter(|tab| shown(tab).count() == 1);
        let of_tab = of_tab.and_then(|tab| tab.name.clone());
        let reported = self.reported(agent.pane.id).map(|agent| &agent.reported);
        match (&agent.pane.name, of_tab) {
            (None, Some(name)) => name,
            _ => agent::title(agent.pane, reported),
        }
    }
}

/// Who gave the first of the tasks that led to this pane.
fn top(from: &HashMap<PaneId, PaneId>, pane: PaneId) -> PaneId {
    std::iter::successors(Some(pane), |pane| from.get(pane).copied())
        .last()
        .unwrap_or(pane)
}

impl Group<'_> {
    pub fn has(&self, pane: PaneId) -> bool {
        self.panes.iter().any(|own| own.id == pane)
            || self.agents.iter().any(|agent| agent.pane.id == pane)
    }

    /// The pane that the row of the tab is about: the one that has the keys, unless that one has its own row.
    pub fn main(&self) -> &Pane {
        let focus = self.tab.focus;
        let main = self.panes.iter().find(|pane| Some(pane.id) == focus);
        main.unwrap_or(&self.panes[0])
    }

    /// Where a click on the row of the tab goes. Without a pane, to the one that had the keys there.
    pub fn goes(&self) -> (TabId, Option<PaneId>) {
        let is_whole = self.panes.len() == shown(self.tab).count();
        (self.tab.id, (!is_whole).then(|| self.main().id))
    }
}

impl Agent<'_> {
    pub fn place(self, machine: At) -> Waiting {
        let pane = machine.on(self.pane.id);
        match self.tab {
            Some(tab) => Waiting::Shown(machine.on(tab.id), pane),
            None => Waiting::Hidden(pane),
        }
    }
}

/// The tab or the agent that is so many rows further in these projects, which stand together in the sidebar: that of
/// the person first, then the places for its guests. After the last one comes the first.
pub fn step<'a>(
    projects: impl IntoIterator<Item = (At, &'a Work, &'a Project)>,
    focus: Option<On<PaneId>>,
    by: isize,
) -> Option<(On<TabId>, Option<On<PaneId>>)> {
    let mut rows = Vec::new();
    let mut at = 0;
    for (machine, work, project) in projects {
        let has_focus = |pane: PaneId| Some(machine.on(pane)) == focus;
        for group in Teams::new(work).groups(project) {
            if group.panes.iter().any(|pane| has_focus(pane.id)) {
                at = rows.len();
            }
            let (tab, pane) = group.goes();
            rows.push((machine.on(tab), pane.map(|pane| machine.on(pane))));
            for Agent { tab, pane } in group.agents {
                // To show a hidden one would change the tab.
                let Some(tab) = tab else { continue };
                if has_focus(pane.id) {
                    at = rows.len();
                }
                rows.push((machine.on(tab.id), Some(machine.on(pane.id))));
            }
        }
    }
    let next = (at as isize + by).checked_rem_euclid(rows.len() as isize)?;
    rows.get(next as usize).copied()
}

/// The tab with the orchestrator of this pane, or with the pane itself when others work for it.
pub fn of(work: &Work, project: &Project, pane: PaneId) -> Option<TabId> {
    let groups = Teams::new(work).groups(project);
    let mut teams = groups.iter().filter(|group| !group.agents.is_empty());
    Some(teams.find(|group| group.has(pane))?.tab.id)
}

/// Whether this pane has a row of its own.
pub fn has_row(work: &Work, pane: PaneId) -> bool {
    let teams = Teams::new(work);
    work.projects
        .iter()
        .any(|project| teams.is_below(project, pane))
}
