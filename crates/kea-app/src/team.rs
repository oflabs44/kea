//! Which agents work for which one, from the tasks of all servers, and the order of a project in the sidebar: each
//! tab, and below it the agents that work for a pane in it, also those on another machine.

use std::collections::{HashMap, HashSet};

use kea_client::{
    Giver, Need, Pane, PaneId, PaneStatus, ProgramStatus, Project, ProjectId, Tab, TabId, Task,
    TaskState, WaitsFor,
};

use crate::agent;
use crate::layout::{Rect, place};
use crate::link::Work;
use crate::machine::{At, Machine, On};
use crate::sidebar::{Block, Member, Waiting, blocks};

/// What a pane does for another one.
#[derive(Clone, Copy)]
struct Does<'a> {
    /// The orchestrator, which does nothing for another pane.
    lead: On<PaneId>,
    task: &'a Task,
}

pub struct Teams<'a> {
    machines: &'a [Machine],
    /// The project of each pane that a tab shows.
    shown: HashMap<On<PaneId>, On<ProjectId>>,
    agents: HashMap<On<PaneId>, Does<'a>>,
}

/// A tab, and who works for the panes in it.
pub struct Group<'a> {
    pub machine: At,
    pub tab: &'a Tab,
    /// Those with no row of their own. There is always one.
    pub panes: Vec<&'a Pane>,
    pub agents: Vec<Agent<'a>>,
}

/// It has a row of its own, below its orchestrator, also when it shares its tab.
#[derive(Clone, Copy)]
pub struct Agent<'a> {
    pub machine: At,
    /// `None`: it is hidden.
    pub tab: Option<&'a Tab>,
    pub pane: &'a Pane,
}

pub fn shown(tab: &Tab) -> impl Iterator<Item = &Pane> {
    let panes = place(&tab.layout, Rect::default()).panes;
    panes.into_iter().map(|(pane, _)| pane)
}

/// Those in the tabs, and then the hidden ones.
fn panes(machine: At, project: &Project) -> impl Iterator<Item = Agent<'_>> {
    let agent = move |tab, pane| Agent { machine, tab, pane };
    let tabs = project.tabs.iter();
    let tabs = tabs.flat_map(move |tab| shown(tab).map(move |pane| agent(Some(tab), pane)));
    let hidden = project.hidden.iter();
    tabs.chain(hidden.map(move |hidden| agent(None, &hidden.pane)))
}

impl<'a> Teams<'a> {
    pub fn new(machines: &'a [Machine]) -> Teams<'a> {
        let mut there = HashSet::new();
        let mut shown = HashMap::new();
        let mut leads = HashSet::new();
        for (at, work) in last(machines) {
            for project in &work.projects {
                leads.extend(project.orchestrator.map(|pane| at.on(pane)));
                for agent in panes(at, project) {
                    there.insert(agent.id());
                    if agent.tab.is_some() {
                        shown.insert(agent.id(), at.on(project.id));
                    }
                }
            }
        }
        // Of each pane the newest task, but one that is done only when none is open.
        let mut newest: HashMap<On<PaneId>, (On<PaneId>, &Task)> = HashMap::new();
        for (at, work) in last(machines) {
            for task in &work.tasks {
                let (Some(from), Some(by)) = (giver(machines, at, task), task.by()) else {
                    continue;
                };
                let by = at.on(by);
                let old = newest.get(&by);
                let counts = old.is_none_or(|(_, old)| old.is_done() || !task.is_done());
                if from != by && counts && there.contains(&from) && there.contains(&by) {
                    newest.insert(by, (from, task));
                }
            }
        }
        let mut newest: Vec<_> = newest.into_iter().collect();
        // Each machine counts its tasks from 1, so between two of them the number does not say which one is newer.
        // An orchestrator comes last: a helper that asks it back does not get it below itself.
        newest.sort_by_key(|(pane, (_, task))| (leads.contains(pane), task.id, pane.machine.0));
        let mut from: HashMap<On<PaneId>, On<PaneId>> = HashMap::new();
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
            machines,
            shown,
            agents,
        }
    }

    /// The tabs of a member of this block, in the order that one sees, also of what is folded.
    pub fn groups(
        &self,
        block: &[Member<'a>],
        (machine, _, project): Member<'a>,
    ) -> Vec<Group<'a>> {
        let below = block.iter().flat_map(|(at, _, one)| panes(*at, one));
        let below: Vec<_> = below
            .filter(|agent| self.is_below(block, agent.id()))
            .collect();
        let groups = project.tabs.iter().map(|tab| {
            let panes: Vec<_> = shown(tab)
                .filter(|pane| !self.is_below(block, machine.on(pane.id)))
                .collect();
            let is_ours = |agent: &&Agent| {
                let lead = self.agents.get(&agent.id()).map(|does| does.lead);
                lead.is_some_and(|lead| panes.iter().any(|pane| machine.on(pane.id) == lead))
            };
            Group {
                machine,
                tab,
                agents: below.iter().filter(is_ours).copied().collect(),
                panes,
            }
        });
        groups.filter(|group| !group.panes.is_empty()).collect()
    }

    /// Whether this pane of the block has a row below its orchestrator. That one can also be hidden, or in another
    /// project. Then the pane stays where it is.
    pub fn is_below(&self, block: &[Member], pane: On<PaneId>) -> bool {
        let lead = self.agents.get(&pane).map(|does| does.lead);
        let project = lead.and_then(|lead| self.shown.get(&lead));
        project.is_some_and(|id| block.iter().any(|(at, _, one)| at.on(one.id) == *id))
    }

    /// What its agent says.
    pub fn reported(&self, pane: On<PaneId>) -> Option<&'a PaneStatus> {
        let work = self.machines[pane.machine.0].server.last()?;
        work.statuses.iter().find(|agent| agent.pane == pane.id)
    }

    /// Of its agent. One whose task waits for the person needs them, also when it has ended its turn.
    pub fn status(&self, pane: On<PaneId>) -> Option<ProgramStatus> {
        let status = self.reported(pane).map(|agent| agent.reported.status);
        match (status, self.wanted(pane)) {
            (Some(ProgramStatus::Blocked { .. }), _) | (_, None) => status,
            (_, Some(_)) => Some(ProgramStatus::Blocked { kind: None::<Need> }),
        }
    }

    /// What its row shows. Done says that there is something new for the person: so not of an agent with an
    /// orchestrator, which gets the report, and not once they saw the pane.
    pub fn shows(&self, pane: On<PaneId>, seen: &HashSet<On<PaneId>>) -> Option<ProgramStatus> {
        match self.status(pane) {
            Some(ProgramStatus::Done)
                if self.agents.contains_key(&pane) || seen.contains(&pane) =>
            {
                Some(ProgramStatus::Idle)
            }
            status => status,
        }
    }

    /// Of its task.
    pub fn task(&self, pane: On<PaneId>) -> Option<&'a str> {
        Some(&self.agents.get(&pane)?.task.title)
    }

    /// What its task wants from the person.
    pub fn wanted(&self, pane: On<PaneId>) -> Option<&'a str> {
        match &self.agents.get(&pane)?.task.state {
            TaskState::Waits {
                on: WaitsFor::Person(wanted),
                ..
            } => Some(&wanted.title),
            _ => None,
        }
    }

    /// Its task, or what that wants from the person.
    pub fn says(&self, pane: On<PaneId>) -> Option<&'a str> {
        let title = &self.agents.get(&pane)?.task.title;
        Some(self.wanted(pane).unwrap_or(title))
    }

    /// The agents of a group whose work is done, and that do and want nothing now.
    pub fn done(&self, group: &Group<'a>) -> Vec<Agent<'a>> {
        let is_done = |agent: &&Agent| {
            let task = self.agents.get(&agent.id()).map(|does| does.task);
            let rests = matches!(
                self.status(agent.id()),
                None | Some(ProgramStatus::Done | ProgramStatus::Idle)
            );
            rests && task.is_some_and(Task::is_done)
        };
        group.agents.iter().filter(is_done).copied().collect()
    }

    /// The name of the pane that it works for.
    pub fn lead(&self, pane: On<PaneId>) -> Option<String> {
        self.called(self.agents.get(&pane)?.lead)
    }

    /// The name of this pane, if it is still there.
    pub fn called(&self, pane: On<PaneId>) -> Option<String> {
        let work = self.machines[pane.machine.0].server.last()?;
        let mut all = (work.projects.iter()).flat_map(|project| panes(pane.machine, project));
        Some(self.name(all.find(|agent| agent.id() == pane)?))
    }

    /// Its own name, or that of a tab that has only this pane, or what runs in it.
    pub fn name(&self, agent: Agent) -> String {
        let of_tab = agent.tab.filter(|tab| shown(tab).count() == 1);
        let of_tab = of_tab.and_then(|tab| tab.name.clone());
        let reported = self.reported(agent.id()).map(|agent| &agent.reported);
        match (&agent.pane.name, of_tab) {
            (None, Some(name)) => name,
            _ => agent::title(agent.pane, reported),
        }
    }
}

/// What each machine has, or had when its connection ended.
fn last(machines: &[Machine]) -> impl Iterator<Item = (At, &Work)> {
    let machines = machines.iter().enumerate();
    machines.filter_map(|(at, machine)| Some((At(at), &**machine.server.last()?)))
}

/// The pane that gave a task of this machine.
fn giver(machines: &[Machine], at: At, task: &Task) -> Option<On<PaneId>> {
    match &task.giver {
        Giver::Pane { from } => Some(at.on(*from)),
        Giver::There { from_there } => {
            let is_it = |work: &Work| work.machine.as_ref() == Some(&from_there.machine);
            let (there, _) = last(machines).find(|(_, work)| is_it(work))?;
            Some(there.on(from_there.pane?))
        }
        Giver::Nobody {} => None,
    }
}

/// The pane that does a task of this machine, or did it. `None` also when the window does not have its machine.
pub fn doer(machines: &[Machine], at: At, task: &Task) -> Option<On<PaneId>> {
    let Some(does) = &task.does_there else {
        return Some(at.on(task.by()?));
    };
    let is_it = |work: &Work| work.machine.as_ref() == Some(&does.machine);
    let (there, _) = last(machines).find(|(_, work)| is_it(work))?;
    Some(there.on(does.pane?))
}

/// Who gave the first of the tasks that led to this pane.
fn top(from: &HashMap<On<PaneId>, On<PaneId>>, pane: On<PaneId>) -> On<PaneId> {
    std::iter::successors(Some(pane), |pane| from.get(pane).copied())
        .last()
        .unwrap_or(pane)
}

impl Group<'_> {
    /// The pane that the row of the tab is about: the one that has the keys, unless that one has its own row.
    pub fn main(&self) -> &Pane {
        let focus = self.tab.focus;
        let main = self.panes.iter().find(|pane| Some(pane.id) == focus);
        main.unwrap_or(&self.panes[0])
    }

    /// Where a click on the row of the tab goes. Without a pane, to the one that had the keys there.
    pub fn goes(&self) -> (On<TabId>, Option<On<PaneId>>) {
        let is_whole = self.panes.len() == shown(self.tab).count();
        let pane = (!is_whole).then(|| self.machine.on(self.main().id));
        (self.machine.on(self.tab.id), pane)
    }
}

impl Agent<'_> {
    pub fn id(&self) -> On<PaneId> {
        self.machine.on(self.pane.id)
    }

    pub fn place(self) -> Waiting {
        match self.tab {
            Some(tab) => Waiting::Shown(self.machine.on(tab.id), self.id()),
            None => Waiting::Hidden(self.id()),
        }
    }
}

/// The tab or the agent that is so many rows further in this block of the sidebar. After the last one comes the first.
/// Those on a machine that is away are left out.
pub fn step(
    machines: &[Machine],
    block: &[Member],
    focus: Option<On<PaneId>>,
    by: isize,
) -> Option<(On<TabId>, Option<On<PaneId>>)> {
    let teams = Teams::new(machines);
    let mut rows = Vec::new();
    let mut at = 0;
    let is_there = |machine: At| machines[machine.0].server.now().is_some();
    for member in block {
        for group in teams.groups(block, *member) {
            if is_there(group.machine) {
                let has_focus = |pane: &&Pane| Some(group.machine.on(pane.id)) == focus;
                if group.panes.iter().any(has_focus) {
                    at = rows.len();
                }
                rows.push(group.goes());
            }
            for agent in group.agents {
                // To show a hidden one would change the tab.
                let Some(tab) = agent.tab.filter(|_| is_there(agent.machine)) else {
                    continue;
                };
                if Some(agent.id()) == focus {
                    at = rows.len();
                }
                rows.push((agent.machine.on(tab.id), Some(agent.id())));
            }
        }
    }
    let next = (at as isize + by).checked_rem_euclid(rows.len() as isize)?;
    rows.get(next as usize).copied()
}

/// The helpers of this tab that are done, with what they did, in the order of the sidebar.
pub fn done<'a>(teams: &Teams<'a>, blocks: &[Block<'a>], tab: On<TabId>) -> Vec<Agent<'a>> {
    let mut groups = blocks.iter().flat_map(|block| {
        let members = block.members.iter();
        members.flat_map(|member| teams.groups(&block.members, *member))
    });
    let group = groups.find(|group| group.machine.on(group.tab.id) == tab);
    group.map_or(Vec::new(), |group| teams.done(&group))
}

/// Whether this pane has a row of its own.
pub fn has_row(machines: &[Machine], pane: On<PaneId>) -> bool {
    let teams = Teams::new(machines);
    let blocks = blocks(machines);
    let is_in = |(at, _, one): &Member| panes(*at, one).any(|agent| agent.id() == pane);
    let block = blocks.iter().find(|block| block.members.iter().any(is_in));
    block.is_some_and(|block| teams.is_below(&block.members, pane))
}
