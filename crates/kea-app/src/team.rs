//! Which agents work for which one, from the tasks of all servers, and who has a row in the sidebar, and where. Each
//! agent has one, and so has each tab without an agent. The orchestrator comes first, then the agents that work for it,
//! also those on another machine, and then the others in the order of their tabs. A project on several computers can have
//! an orchestrator on each: they are equal, and each has its own rows below it.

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

/// An orchestrator without a name of its own.
pub const LEAD: &str = "Orchestrator";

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
    /// The orchestrator of each project.
    leads: HashSet<On<PaneId>>,
}

/// A row for some panes of a tab, and who works for them.
pub struct Group<'a> {
    pub machine: At,
    pub tab: &'a Tab,
    /// Those that this row stands for, the main one first. There is always one.
    pub panes: Vec<&'a Pane>,
    /// The other agents of the tab that have no other place in the tree.
    pub mates: Vec<&'a Pane>,
    /// The main pane of its tab, when that has another place in the tree.
    pub beside: Option<On<PaneId>>,
    /// The one of them that is an agent.
    pub agent: Option<&'a Pane>,
    pub row: Of,
    pub stands: Stands,
    pub agents: Vec<Seat<'a>>,
}

/// The row of an agent below another one, with what else it stands for: as in [`Group`].
pub struct Seat<'a> {
    pub agent: Agent<'a>,
    /// What is no agent in its tab, when it is the main pane there.
    pub with: Vec<&'a Pane>,
    pub mates: Vec<&'a Pane>,
    pub beside: Option<On<PaneId>>,
}

impl<'a> std::ops::Deref for Seat<'a> {
    type Target = Agent<'a>;

    fn deref(&self) -> &Agent<'a> {
        &self.agent
    }
}

impl Seat<'_> {
    pub fn has(&self, pane: On<PaneId>) -> bool {
        let with = self.with.iter().map(|one| self.machine.on(one.id));
        self.id() == pane || with.into_iter().any(|one| one == pane)
    }

    /// All panes of its row and of those right below it.
    pub fn all(&self) -> impl Iterator<Item = &Pane> {
        let others = self.with.iter().chain(&self.mates).copied();
        std::iter::once(self.pane).chain(others)
    }
}

/// The panes of a tab by their place in the sidebar.
struct Split<'a> {
    /// Its orchestrator, or its first agent.
    main: Option<&'a Pane>,
    with: Vec<&'a Pane>,
    mates: Vec<&'a Pane>,
    /// Agents with a place of their own in the tree, such as a helper below the one in the same tab.
    apart: Vec<&'a Pane>,
}

/// What the row of a group is of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Of {
    /// The tab: its orchestrator, or its first agent, with all that is no agent.
    Tab,
    /// One more agent in the same tab.
    Agent,
}

/// An orchestrator with all that stands below it. In a block where no tab shows one: all of the block.
pub struct Part<'a> {
    /// What the computers that belong to it have of the project.
    pub members: Vec<Member<'a>>,
    /// In the order that one sees, also of what is folded.
    pub groups: Vec<Group<'a>>,
}

/// Where a group stands in its part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stands {
    /// In a plain list: no tab of the block shows an orchestrator.
    Alone,
    /// It is the one of the orchestrator, where the line of the tree begins.
    First,
    /// On that line, after those who work for the orchestrator.
    After,
}

/// It has a row of its own, below its orchestrator, also when it shares its tab.
#[derive(Clone, Copy)]
pub struct Agent<'a> {
    pub machine: At,
    /// `None`: it is hidden.
    pub tab: Option<&'a Tab>,
    pub pane: &'a Pane,
}

/// The orchestrators of a block: at most one on each computer, that of the window first.
pub fn leads(block: &[Member]) -> impl Iterator<Item = On<PaneId>> + Clone {
    let leads = block.iter();
    leads.filter_map(|(at, _, one)| Some(at.on(one.orchestrator?)))
}

pub fn shown(tab: &Tab) -> impl Iterator<Item = &Pane> {
    let panes = place(&tab.layout, Rect::default()).panes;
    panes.into_iter().map(|(pane, _)| pane)
}

/// Those in the tabs, and then the hidden ones.
pub fn panes(machine: At, project: &Project) -> impl Iterator<Item = Agent<'_>> {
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
                let (Some(from), Some(by)) = (giver(machines, at, &task.giver), task.by()) else {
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
        // An orchestrator comes last: a helper that asks it back does not take its place.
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
            // Whoever asks an orchestrator does not lead its helpers.
            let mut up = std::iter::successors(Some(does.lead), |pane| from.get(pane).copied());
            let lead = up.find(|pane| leads.contains(pane));
            does.lead = lead.unwrap_or_else(|| top(&from, does.lead));
        }
        Teams {
            machines,
            shown,
            agents,
            leads,
        }
    }

    /// The orchestrator that all of this computer stands below when no task says more: its own one, or else the first of
    /// the block, which begins with the computer of the window.
    fn head(&self, block: &[Member], machine: At) -> Option<On<PaneId>> {
        let mut shown = leads(block).filter(|pane| self.shown.contains_key(pane));
        let first = shown.clone().next();
        shown.find(|pane| pane.machine == machine).or(first)
    }

    pub fn parts(&self, block: &[Member<'a>]) -> Vec<Part<'a>> {
        let mut parts: Vec<(Option<On<PaneId>>, Part)> = Vec::new();
        for &member in block {
            let head = self.head(block, member.0);
            let at = parts.iter().position(|(one, _)| *one == head);
            let at = at.unwrap_or_else(|| {
                let (members, groups) = (Vec::new(), Vec::new());
                parts.push((head, Part { members, groups }));
                parts.len() - 1
            });
            let part = &mut parts[at].1;
            part.members.push(member);
            part.groups.extend(self.groups(block, member));
        }
        let parts = parts.into_iter().map(|(_, mut part)| {
            (part.groups).sort_by_key(|group| group.stands != Stands::First);
            part
        });
        parts.collect()
    }

    /// All rows of this block, in the order that one sees, also of what is folded.
    pub fn rows(&self, block: &[Member<'a>]) -> Vec<Group<'a>> {
        let parts = self.parts(block).into_iter();
        parts.flat_map(|part| part.groups).collect()
    }

    /// Those of one member of the block, in the order of its tabs.
    pub fn groups(
        &self,
        block: &[Member<'a>],
        (machine, _, project): Member<'a>,
    ) -> Vec<Group<'a>> {
        let mut below = Vec::new();
        for &(at, _, one) in block {
            let is_below = |pane: &Pane| self.is_below(block, at.on(pane.id));
            for tab in &one.tabs {
                let seat = |pane| Seat {
                    agent: Agent {
                        machine: at,
                        tab: Some(tab),
                        pane,
                    },
                    with: Vec::new(),
                    mates: Vec::new(),
                    beside: None,
                };
                let split = self.split(block, at, tab);
                let main = split.main.map(|main| at.on(main.id));
                below.extend(split.main.filter(|main| is_below(main)).map(|main| Seat {
                    with: split.with,
                    mates: split.mates,
                    ..seat(main)
                }));
                let apart = split.apart.into_iter().filter(|pane| is_below(pane));
                below.extend(apart.map(|pane| Seat {
                    beside: main,
                    ..seat(pane)
                }));
            }
            let hidden = one.hidden.iter().map(|hidden| &hidden.pane);
            below.extend(hidden.filter(|pane| is_below(pane)).map(|pane| Seat {
                agent: Agent {
                    machine: at,
                    tab: None,
                    pane,
                },
                with: Vec::new(),
                mates: Vec::new(),
                beside: None,
            }));
        }
        let head = self.head(block, machine);
        let mut group = |tab, row, panes: Vec<&'a Pane>, mates, agent, beside| {
            let has = |id| panes.iter().any(|pane| machine.on(pane.id) == id);
            let is_ours = |agent: &mut Seat| {
                let lead = self.agents.get(&agent.id()).map(|does| does.lead);
                lead.is_some_and(has)
            };
            Group {
                machine,
                tab,
                agent,
                row,
                stands: match head {
                    None => Stands::Alone,
                    Some(head) if has(head) => Stands::First,
                    Some(_) => Stands::After,
                },
                agents: below.extract_if(.., is_ours).collect(),
                panes,
                mates,
                beside,
            }
        };
        let mut groups = Vec::new();
        for tab in &project.tabs {
            let is_below = |pane: &Pane| self.is_below(block, machine.on(pane.id));
            let split = self.split(block, machine, tab);
            let main = split.main.map(|main| machine.on(main.id));
            if !split.main.is_some_and(is_below) {
                let panes = split.main.into_iter().chain(split.with).collect();
                groups.push(group(tab, Of::Tab, panes, split.mates, split.main, None));
            }
            let apart = split.apart.into_iter().filter(|pane| !is_below(pane));
            groups.extend(
                apart.map(|pane| group(tab, Of::Agent, vec![pane], Vec::new(), Some(pane), main)),
            );
        }
        groups
    }

    fn split(&self, block: &[Member], machine: At, tab: &'a Tab) -> Split<'a> {
        let id = |pane: &Pane| machine.on(pane.id);
        let main = self.main(machine, tab);
        let place = |pane: &Pane| {
            let does = self.agents.get(&id(pane)).map(|does| does.lead);
            does.filter(|_| self.is_below(block, id(pane)))
        };
        let others = shown(tab).filter(|pane| main.is_none_or(|main| main.id != pane.id));
        let (agents, with): (Vec<_>, Vec<_>) = others.partition(|pane| self.does(id(pane)));
        let (mates, apart) = agents
            .into_iter()
            .partition(|pane| main.is_some_and(|main| place(main) == place(pane)));
        Split {
            main,
            with,
            mates,
            apart,
        }
    }

    /// The pane that a tab is about: its orchestrator, or its first agent that works for no other one in the tab.
    fn main(&self, machine: At, tab: &'a Tab) -> Option<&'a Pane> {
        let id = |pane: &Pane| machine.on(pane.id);
        let works_here = |pane: &Pane| {
            let lead = self.agents.get(&id(pane)).map(|does| does.lead);
            lead.is_some_and(|lead| shown(tab).any(|pane| id(pane) == lead))
        };
        let lead = shown(tab).find(|pane| self.leads(id(pane)));
        lead.or_else(|| shown(tab).find(|pane| self.does(id(pane)) && !works_here(pane)))
    }

    /// Whether it is an agent, or does a task of another pane, or gave one.
    fn does(&self, pane: On<PaneId>) -> bool {
        self.is_agent(pane)
            || self.agents.contains_key(&pane)
            || self.agents.values().any(|does| does.lead == pane)
    }

    /// Whether it is the orchestrator of its project.
    pub fn leads(&self, pane: On<PaneId>) -> bool {
        self.leads.contains(&pane)
    }

    /// An orchestrator stays one while its agent starts again.
    fn is_agent(&self, pane: On<PaneId>) -> bool {
        let reported = self.reported(pane);
        self.leads(pane) || reported.is_some_and(|agent| agent.reported.app.is_some())
    }

    /// Whether this pane of the block has a row below the one that it works for. That one can also be hidden, or in
    /// another project. Then the pane stays where it is, as an orchestrator always does.
    pub fn is_below(&self, block: &[Member], pane: On<PaneId>) -> bool {
        if self.leads(pane) {
            return false;
        }
        let lead = self.agents.get(&pane).map(|does| does.lead);
        let project = lead.and_then(|lead| self.shown.get(&lead));
        project.is_some_and(|id| block.iter().any(|(at, _, one)| at.on(one.id) == *id))
    }

    /// What its agent says.
    pub fn reported(&self, pane: On<PaneId>) -> Option<&'a PaneStatus> {
        let work = self.machines[pane.machine.0].server.last()?;
        work.statuses.iter().find(|agent| agent.pane == pane.id)
    }

    /// Of its agent. `None` also while its machine is away: nobody knows what it does now.
    pub fn status(&self, pane: On<PaneId>) -> Option<ProgramStatus> {
        let is_there = self.machines[pane.machine.0].server.now().is_some();
        self.last_status(pane).filter(|_| is_there)
    }

    /// The last one that is known. One whose task waits for the person needs them, also when it has ended its turn.
    fn last_status(&self, pane: On<PaneId>) -> Option<ProgramStatus> {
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

    /// The title of its task. `None` also when it is not known: see [`crate::had`].
    pub fn task(&self, pane: On<PaneId>) -> Option<&'a str> {
        let title = &self.agents.get(&pane)?.task.title[..];
        Some(title).filter(|title| !title.is_empty())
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
        self.wanted(pane).or_else(|| self.task(pane))
    }

    /// The agents of a group whose work is done, and that do and want nothing now, as what shares their rows. One with
    /// another agent below it is none of them, because that one has a row.
    pub fn done(&self, group: &Group<'a>) -> Vec<Agent<'a>> {
        let is_done = |seat: &&Seat| {
            let task = self.agents.get(&seat.id()).map(|does| does.task);
            let rests = |pane: &Pane| {
                matches!(
                    self.last_status(seat.machine.on(pane.id)),
                    None | Some(ProgramStatus::Done | ProgramStatus::Idle)
                )
            };
            seat.mates.is_empty() && seat.all().all(rests) && task.is_some_and(Task::is_done)
        };
        let done = group.agents.iter().filter(is_done);
        done.map(|seat| seat.agent).collect()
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

    /// What runs in this pane, as the sidebar shows it, if it is still there.
    pub fn sign(&self, pane: On<PaneId>) -> Option<agent::Sign> {
        let work = self.machines[pane.machine.0].server.last()?;
        let mut all = (work.projects.iter()).flat_map(|project| panes(pane.machine, project));
        let agent = all.find(|agent| agent.id() == pane)?;
        let reported = self.reported(pane).map(|agent| &agent.reported);
        Some(agent::Sign::of(&agent.pane.content, reported))
    }

    /// The name of the tab, for a row of these panes of it. It belongs to its orchestrator or its first agent, also when
    /// that one stands below another agent, and in a tab without an agent to all of its panes.
    pub fn tab_name(&self, machine: At, tab: &'a Tab, panes: &[&Pane]) -> Option<&'a str> {
        let is_its = match self.main(machine, tab) {
            Some(main) => panes.iter().any(|pane| pane.id == main.id),
            None => panes.len() == shown(tab).count(),
        };
        tab.name.as_deref().filter(|_| is_its)
    }

    /// Its own name, or that of its tab, or its role, or what runs in it.
    pub fn name(&self, agent: Agent<'a>) -> String {
        let of_tab = (agent.tab).and_then(|tab| self.tab_name(agent.machine, tab, &[agent.pane]));
        let reported = self.reported(agent.id()).map(|agent| &agent.reported);
        match (&agent.pane.name, of_tab) {
            (None, Some(name)) => name.to_owned(),
            (None, None) if self.leads(agent.id()) => LEAD.to_owned(),
            _ => agent::title(agent.pane, reported),
        }
    }
}

/// What each machine has, or had when its connection ended.
fn last(machines: &[Machine]) -> impl Iterator<Item = (At, &Work)> {
    let machines = machines.iter().enumerate();
    machines.filter_map(|(at, machine)| Some((At(at), &**machine.server.last()?)))
}

/// The pane that gave a task of this machine, or wrote in its thread. `None` also when the window does not have its machine.
pub fn giver(machines: &[Machine], at: At, by: &Giver) -> Option<On<PaneId>> {
    match by {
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
    /// Whether it stands for all panes of its tab.
    fn is_whole(&self) -> bool {
        self.panes.len() == shown(self.tab).count()
    }

    /// The pane that the row is about. It stays the same when the keys go to another one of the tab.
    pub fn main(&self) -> &Pane {
        self.agent.unwrap_or(self.panes[0])
    }

    pub fn has(&self, pane: On<PaneId>) -> bool {
        (self.panes.iter()).any(|one| self.machine.on(one.id) == pane)
    }

    /// Where a click on the row goes. Without a pane, to the one that had the keys there.
    pub fn goes(&self) -> (On<TabId>, Option<On<PaneId>>) {
        let pane = (!self.is_whole()).then(|| self.machine.on(self.main().id));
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
    for group in teams.rows(block) {
        if is_there(group.machine) {
            if focus.is_some_and(|focus| group.has(focus)) {
                at = rows.len();
            }
            rows.push(group.goes());
            for mate in &group.mates {
                let id = group.machine.on(mate.id);
                if Some(id) == focus {
                    at = rows.len();
                }
                rows.push((group.machine.on(group.tab.id), Some(id)));
            }
        }
        for agent in group.agents {
            // To show a hidden one would change the tab.
            let Some(tab) = agent.tab.filter(|_| is_there(agent.machine)) else {
                continue;
            };
            if focus.is_some_and(|focus| agent.has(focus)) {
                at = rows.len();
            }
            let tab = agent.machine.on(tab.id);
            rows.push((tab, Some(agent.id())));
            for mate in &agent.mates {
                let id = agent.machine.on(mate.id);
                if Some(id) == focus {
                    at = rows.len();
                }
                rows.push((tab, Some(id)));
            }
        }
    }
    let next = (at as isize + by).checked_rem_euclid(rows.len() as isize)?;
    rows.get(next as usize).copied()
}

/// The helpers of this pane, or of one that shares its row, that are done, with what they did, in the order of the
/// sidebar.
pub fn done<'a>(teams: &Teams<'a>, blocks: &[Block<'a>], lead: On<PaneId>) -> Vec<Agent<'a>> {
    let mut groups = (blocks.iter()).flat_map(|block| teams.rows(&block.members));
    let group = groups.find(|group| group.has(lead));
    group.map_or(Vec::new(), |group| teams.done(&group))
}

/// The agent whose row this pane has, when that is not the row of its tab.
pub fn row_of(machines: &[Machine], pane: On<PaneId>) -> Option<On<PaneId>> {
    let teams = Teams::new(machines);
    let blocks = blocks(machines);
    let mut groups = blocks.iter().flat_map(|block| teams.rows(&block.members));
    groups.find_map(|group| {
        let is_it = |mate: &&Pane| group.machine.on(mate.id) == pane;
        if group.mates.iter().any(is_it) || group.row == Of::Agent && group.has(pane) {
            return Some(pane);
        }
        group.agents.iter().find_map(|seat| {
            let mut mates = seat.mates.iter().map(|mate| seat.machine.on(mate.id));
            let mate = mates.find(|mate| *mate == pane);
            mate.or_else(|| seat.has(pane).then(|| seat.id()))
        })
    })
}
