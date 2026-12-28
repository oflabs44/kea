//! The sidebar: the projects of all machines, their tabs, and how many panes are hidden. What it shows comes from
//! the state of each server. What a machine had when its connection ended stays, dimmed, and the machine has a row
//! at the end that says so. What is folded belongs to the window. Sizes and spaces are those of `docs/design/app.css`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::process::Command;

use kea_client::{
    Guest, Owner, Pane, PaneId, PaneStatus, ProgramStatus, Project, ProjectId, Question,
    QuestionId, Tab, TabId,
};
use kea_term::Rgb;
use rune::text::measure;
use rune::{
    Current, Cursor, Easing, El, Icon, LoopSpec, ScrollSpec, TextStyle, Tx, col, el, icon, memo,
    row, spacer, text,
};

use crate::agent::{self, Files, Sign, word};
use crate::command::Action;
use crate::draw::rgb;
use crate::footer::short;
use crate::layout::{EDGE, LINE, OVER, ROW, Rect, SIGN, STEP, TITLE, place};
use crate::link::{Server, Work};
use crate::machine::{At, HERE, Machine, On, works};
use crate::order::Did;
use crate::page;
use crate::panel::{Choice, Lists};
use crate::tasks;
use crate::team::{self, Teams, shown};
use crate::theme::Theme;
use crate::window::{Which, Window};

/// With the line at its right edge.
pub const WIDTH: f32 = 240.0;
/// The room below a line. It is inside the row that follows, so that the ground of each row touches its lines.
pub const ABOVE: f32 = 6.0;
/// Below everything, for a sidebar that scrolls.
const END: f32 = 16.0;
/// The pages have rows at the bottom, in this order.
const PAGES: [Which; 2] = [Which::Tasks, Which::Settings];

static FOLDED: Icon = Icon::svg(
    "folded",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m6 4 4 4-4 4"/></svg>"#,
);
pub static OPEN: Icon = Icon::svg(
    "open",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m12 6-4 4-4-4"/></svg>"#,
);
/// The client does not know the system of another machine, so each one has this sign.
static MACHINE: Icon = Icon::svg(
    "machine",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.75 2.25h12.5v6.5l-2 2H1.75zM5 13.75h6"/></svg>"#,
);
/// The same with a line through it: not connected. The screen is open beside the line, so that both are clear at 12
/// points.
static MACHINE_AWAY: Icon = Icon::svg(
    "machine-away",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.75 2.25h7M12.25 2.25h2v6.5l-2 2H8.5M5 10.75H1.75v-8.5M5 13.75h6M13.75 1 2.25 14.5"/></svg>"#,
);
#[cfg(target_os = "macos")]
static MAC: Icon = Icon::svg(
    "mac",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M3 3.25h10v5.5l-1.5 1.5H3zM1 12.75h14"/></svg>"#,
);

/// Of the orchestrator of a project, behind its name: from one to its helpers, as the lines below it go.
static LEADS: Icon = Icon::svg(
    "leads",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M5.25 1.75h5.5v4.5h-5.5zM8 6.25V10M2.25 14.5V10h11.5v4.5"/></svg>"#,
);
/// How wide it is.
const MARK: f32 = 12.0;

/// Each level begins below the words of the one before it, so all signs and words stand on four lines.
const LEVEL: f32 = SIGN + STEP;
/// Left of the name of a project.
const PROJECT: f32 = EDGE + LEVEL;
/// Left of the box of the sign of a tab, the box, and the space after it.
const TAB: f32 = PROJECT - OVER;
const BOX: f32 = SIGN + 2.0 * OVER;
const GAP: f32 = STEP - OVER;
/// Left of the box of an agent below its orchestrator.
const AGENT: f32 = TAB + LEVEL;
/// The line from an orchestrator to its agents: below the middle of its sign.
const BRANCH: f32 = TAB + BOX / 2.0 - LINE;
/// The part of it that goes to an agent begins beside it: two that lie on each other would be darker.
const ACROSS: f32 = AGENT - BRANCH - LINE;
/// Where the sign of a tab ends in its row, and the middle of a row.
const BELOW: f32 = MIDDLE + SIGN / 2.0 + 1.0;
const MIDDLE: f32 = ROW / 2.0;
/// What a second line adds to a row, and where it begins: right below the name.
const SECOND: f32 = 16.0;
const UNDER: f32 = ROW - 7.0;
/// What stands beside a name has at least so much room, or it is not there.
const LEAST: f32 = 24.0;

/// How wide the band of light is, with its soft sides.
const BAND: f32 = 40.0;
/// How long the band needs to cross a name, and then the rest, in milliseconds.
const CROSS: u32 = 1800;
const REST: u32 = 1400;
/// Frames in a second. With one for each refresh of the screen, a key waits for the next refresh.
const RATE: f32 = 30.0;

/// How the name of an agent that works looks: dimmed, and a soft band of light crosses it, then rests.
/// Oladayo chose it, because a sign that blinks is too much with many agents.
#[derive(Clone, Copy)]
pub enum Shimmer {
    /// The person wants less motion.
    Still,
    /// A band that starts now waits so many seconds, to be in step with the others.
    Moves { wait: f64 },
}

impl Shimmer {
    /// `now`: the time of the clock, in milliseconds.
    pub fn new(is_still: bool, now: i64) -> Self {
        let period = i64::from(CROSS + REST);
        match is_still {
            true => Self::Still,
            false => Self::Moves {
                wait: (-now).rem_euclid(period) as f64 / 1000.0,
            },
        }
    }

    /// `room`: how wide the name can be. A longer one is cut.
    pub fn over(self, name: &str, font: TextStyle, color: Rgb, room: f32) -> El {
        let (width, height) = measure(name, &[], font, None);
        let width = width.ceil().min(room.max(0.0));
        let written = |alpha| {
            let name = text(name.to_owned()).font(font);
            name.color(rgb(color).alpha(alpha)).w(width).truncate()
        };
        let Self::Moves { wait } = self else {
            // Dimmed and still, it would look like an agent that does nothing.
            return written(1.0);
        };
        let dim = written(0.6);
        // A window slides over the name, and the bright name in it slides back by as much, so it stays
        // in its place. Rune moves such a pair without drawing the rest of the window again, and draws
        // nothing while the curve is flat.
        const MOVE_THEN_REST: Easing = Easing::Piecewise(&[
            [0.0, 0.0],
            [CROSS as f32 / (CROSS + REST) as f32, 1.0],
            [1.0, 1.0],
        ]);
        let slide = |from: f32, to: f32| {
            let period = f64::from(CROSS + REST) / 1000.0;
            let slide = LoopSpec::slide(period, [from / BAND, 0.0], [to / BAND, 0.0]);
            LoopSpec {
                delay: wait,
                ..slide.easing(MOVE_THEN_REST).fps(RATE)
            }
        };
        let part = || el().absolute(0.0, 0.0).size(BAND, height);
        let bright = written(1.0).absolute(0.0, 0.0);
        let bright = part().looping(slide(BAND, -width)).child(bright);
        let band = part()
            .clip_fade(BAND / 2.0, 0.0, BAND / 2.0, 0.0)
            .looping(slide(-BAND, width))
            .a11y_hidden()
            .child(bright);
        el().size(width, height).child(dim).child(band)
    }
}

/// The parts that a person folded. They last as long as the window.
#[derive(Default)]
pub struct Folded {
    projects: HashSet<On<ProjectId>>,
    /// The tabs of orchestrators.
    teams: HashSet<On<TabId>>,
}

impl Folded {
    pub fn turn(&mut self, project: On<ProjectId>) {
        if !self.projects.remove(&project) {
            self.projects.insert(project);
        }
    }

    fn turn_team(&mut self, tab: On<TabId>) {
        if !self.teams.remove(&tab) {
            self.teams.insert(tab);
        }
    }

    /// With the key: the agents around the shown pane, or else the project. `project`: the head of its block.
    pub fn turn_here(&mut self, project: On<ProjectId>, team: Option<On<TabId>>) {
        match team {
            Some(tab) if !self.projects.contains(&project) => self.turn_team(tab),
            _ => self.turn(project),
        }
    }
}

/// A line of the sidebar.
#[derive(Debug, PartialEq)]
pub struct Row<'a> {
    pub is: Is,
    pub name: Cow<'a, str>,
    /// Of a tab only.
    pub sign: Option<Sign>,
    /// The tab that the window shows, or the folded project that has it.
    pub is_current: bool,
    /// Of the agent in it that matters most. An open project has none, because its tabs say it.
    pub status: Option<ProgramStatus>,
    /// The orchestrator of its project is in it. Only a tab or an agent says it.
    pub leads: bool,
    /// Of all panes in it. An open project has none, as above.
    pub files: Files,
    /// Quiet, beside the name: what an agent does, or what one sees of the agents of an orchestrator.
    pub beside: Option<String>,
    /// What stands there when that has no room.
    pub short: Option<String>,
    /// A second line, with the sign of a machine: where it is, when that is not the machine of the person.
    pub under: Option<Place<'a>>,
    /// Its machine is not connected, and the row is as it was last: so nothing jumps.
    pub is_old: bool,
}

/// A machine, as a row names it.
#[derive(Debug, Clone, PartialEq, Hash)]
pub struct Place<'a> {
    /// `None`: this window does not have it.
    at: Option<At>,
    name: Cow<'a, str>,
    trouble: Option<Trouble>,
}

/// What is wrong with the connection to a machine. Its sign is crossed out. The words are for a screen reader and the
/// pointer.
#[derive(Debug, Clone, PartialEq, Hash)]
struct Trouble {
    /// Such as "not connected".
    said: String,
    reason: Option<String>,
}

impl Trouble {
    /// `is_slow` and `time`: as for [`listed`].
    fn of(server: &Server, is_slow: bool, time: u64) -> Option<Trouble> {
        let says = server.trouble()?;
        if *server == Server::Connecting && !is_slow {
            return None;
        }
        let mut rest = says.chars();
        let first = rest.next().into_iter().flat_map(char::to_lowercase);
        Some(Trouble {
            said: first.chain(rest.clone()).collect(),
            reason: server.reason(time),
        })
    }
}

impl Place<'_> {
    /// Its name, and what is wrong, such as "pc, not connected".
    fn said(&self) -> String {
        match &self.trouble {
            Some(trouble) => format!("{}, {}", self.name, trouble.said),
            None => self.name.to_string(),
        }
    }

    /// For the pointer.
    fn help(&self) -> Option<String> {
        let trouble = self.trouble.as_ref()?;
        let says = trouble.reason.clone().unwrap_or_else(|| self.said());
        Some(match self.connects() {
            Some(_) => format!("{says}\nClick the name of the machine to try now."),
            None => says,
        })
    }

    /// The machine that a click connects with.
    fn connects(&self) -> Option<At> {
        self.at.filter(|at| *at != HERE && self.trouble.is_some())
    }

    /// One click ends the pause before the next try.
    fn pressed(&self, line: El) -> El {
        let Some(at) = self.connects() else {
            return line;
        };
        line.role("button")
            .cursor(Cursor::Pointer)
            .press_on_down()
            .on_press(move |s: &mut Window, tx: &mut Tx| {
                s.does(Did::Chose(Choice::Connect(at)), tx);
            })
    }

    fn sign(&self) -> &'static Icon {
        match self.trouble {
            Some(_) => &MACHINE_AWAY,
            None => &MACHINE,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Is {
    Open(On<ProjectId>),
    Folded(On<ProjectId>),
    /// With the pane that a click goes to, when others of the tab have a row of their own.
    Tab(On<TabId>, Option<On<PaneId>>, Team),
    /// Below its orchestrator, with a line to it.
    Agent {
        at: Waiting,
        is_last: bool,
    },
    /// How many panes of the project no tab shows. What runs in them goes on.
    Hidden(On<ProjectId>),
}

impl Is {
    fn machine(self) -> At {
        match self {
            Is::Open(id) | Is::Folded(id) | Is::Hidden(id) => id.machine,
            Is::Tab(id, ..) => id.machine,
            Is::Agent { at, .. } => match at {
                Waiting::Shown(_, pane) | Waiting::Hidden(pane) => pane.machine,
            },
        }
    }
}

/// Those who work for a pane of a tab.
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Team {
    None,
    Open,
    Folded,
}

pub type Member<'a> = (At, &'a Work, &'a Project);

/// A project and what stands below it: itself first, then the places for its guests on other machines. One that is not
/// local is the same project on each of them, so all of these are in one block.
pub struct Block<'a> {
    pub members: Vec<Member<'a>>,
    pub owner: Owned<'a>,
}

/// Whether the project that a block is of is in it.
#[derive(Clone, Copy)]
pub enum Owned<'a> {
    Here,
    /// All members are its guests. Its machine is not connected, or the window does not have it.
    Away(&'a Guest),
    /// The same, but its machine is there and has no such project any more.
    Removed(&'a Guest, At),
}

impl Block<'_> {
    /// Which project its row is of. That one folds the block.
    pub fn head(&self) -> On<ProjectId> {
        let (at, _, project) = self.members[0];
        at.on(project.id)
    }

    /// What its row turns: the head, or the member that it was folded with, before its owner was there.
    pub fn turns(&self, folded: &Folded) -> On<ProjectId> {
        let mut all = self.members.iter().map(|(at, _, one)| at.on(one.id));
        let is_folded = all.find(|one| folded.projects.contains(one));
        is_folded.unwrap_or_else(|| self.head())
    }

    pub fn has(&self, project: On<ProjectId>) -> bool {
        (self.members.iter()).any(|(at, _, one)| at.on(one.id) == project)
    }
}

/// In the order of the sidebar: the projects of this machine, then those of the others, and last the guests of
/// projects that no connected machine has.
pub fn blocks(machines: &[Machine]) -> Vec<Block<'_>> {
    let all = machines.iter().enumerate().flat_map(|(at, machine)| {
        let work = machine.server.last().into_iter();
        work.flat_map(move |work| {
            let projects = work.projects.iter();
            projects.map(move |project| (At(at), &**work, project))
        })
    });
    let (own, guests): (Vec<_>, Vec<_>) =
        all.partition(|(.., project)| project.owner == Owner::Here {});
    let block = |owner| {
        move |one| Block {
            members: vec![one],
            owner,
        }
    };
    let mut blocks: Vec<Block> = Vec::new();
    for one in own {
        let id = one.2.place.id();
        let mut same = blocks.iter_mut();
        match same.find(|block| id.is_some() && block.members[0].2.place.id() == id) {
            Some(block) => block.members.push(one),
            None => blocks.push(block(Owned::Here)(one)),
        }
    }
    for guest in guests {
        let Owner::Guest { guest_of } = &guest.2.owner else {
            continue;
        };
        let is_of = |block: &&mut Block| match block.owner {
            Owned::Here => block.members.iter().any(|(_, work, project)| {
                work.machine.as_ref() == Some(&guest_of.machine)
                    && project.id == guest_of.project.id
            }),
            Owned::Away(other) | Owned::Removed(other, _) => {
                (&other.machine, other.project.id) == (&guest_of.machine, guest_of.project.id)
            }
        };
        if let Some(block) = blocks.iter_mut().find(is_of) {
            block.members.push(guest);
            continue;
        }
        let there =
            works(machines).find(|(.., work)| work.machine.as_ref() == Some(&guest_of.machine));
        blocks.push(block(match there {
            Some((at, ..)) => Owned::Removed(guest_of, at),
            None => Owned::Away(guest_of),
        })(guest));
    }
    blocks
}

/// The rows of all machines. `focus`: the pane that has the keys. `place`: how a row names a machine.
fn rows<'a>(
    machines: &'a [Machine],
    focus: Option<On<PaneId>>,
    folded: &Folded,
    place: impl Fn(At) -> Place<'a>,
) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    let is_old = |at: At| machines[at.0].server.now().is_none();
    let teams = Teams::new(machines);
    for block in blocks(machines) {
        let (first, _, project) = block.members[0];
        let id = block.turns(folded);
        // Of no machine.
        let is_everywhere = !project.place.is_local();
        // The project itself, or what a guest says of the one that is not there.
        let (name, under) = match block.owner {
            // One of this machine needs no name.
            Owned::Here => {
                let has_name = first != HERE && !is_everywhere;
                (&project.name, has_name.then(|| place(first)))
            }
            Owned::Away(guest) => {
                let is_it =
                    |machine: &Machine| machine.hosts.iter().any(|host| host == short(&guest.host));
                let known = machines.iter().position(is_it);
                // One that is there is another Kea with the same name.
                let known = known.filter(|at| machines[*at].server.trouble().is_some());
                let unknown = || Place {
                    at: None,
                    name: Cow::from(&guest.host),
                    trouble: Some(Trouble {
                        said: "not connected".to_owned(),
                        reason: Some(format!("This window does not know {}.", guest.host)),
                    }),
                };
                let under = known.map_or_else(unknown, |at| place(At(at)));
                (&guest.project.name, Some(under))
            }
            Owned::Removed(guest, at) => {
                let place = place(at);
                let name = format!("{}, removed", place.name).into();
                (&guest.project.name, Some(Place { name, ..place }))
            }
        };
        let head = Row {
            under,
            is_old: match block.owner {
                Owned::Here if is_everywhere => block.members.iter().all(|(at, ..)| is_old(*at)),
                Owned::Here => is_old(first),
                Owned::Away(_) | Owned::Removed(..) => false,
            },
            ..Row::new(Is::Open(id), name.into())
        };
        if folded.projects.contains(&id) {
            let mut status = Vec::new();
            let mut all = Vec::new();
            let mut is_current = false;
            for &(at, _, project) in &block.members {
                let hidden = project.hidden.iter().map(|hidden| &hidden.pane);
                let panes: Vec<_> = project.tabs.iter().flat_map(shown).chain(hidden).collect();
                let ids = || panes.iter().map(|pane| at.on(pane.id));
                is_current |= ids().any(|pane| Some(pane) == focus);
                // One that worked when the connection ended says nothing beside those that are there.
                let known = urgent(&teams, ids());
                status.extend(known.filter(|s| *s != ProgramStatus::Working || !is_old(at)));
                all.extend(panes);
            }
            rows.push(Row {
                is: Is::Folded(id),
                is_current,
                status: status.into_iter().min_by_key(|status| rank(*status)),
                files: files(&all),
                ..head
            });
            continue;
        }
        rows.push(head);
        let owner = match block.owner {
            // Each row says where it runs, unless there is only one machine.
            Owned::Here if is_everywhere && machines.len() > 1 => None,
            Owned::Here => Some(first),
            Owned::Away(_) | Owned::Removed(..) => None,
        };
        for member in &block.members {
            let start = rows.len();
            tabs_of(
                &teams,
                &block.members,
                *member,
                focus,
                folded,
                is_old,
                &mut rows,
            );
            for row in &mut rows[start..] {
                let at = row.is.machine();
                // A project says it at its head. A guest says it at each row, also one of this machine: the head has
                // another one.
                row.under = (Some(at) != owner).then(|| place(at));
                row.is_old = is_old(at);
            }
        }
    }
    rows
}

/// The tabs of one project of this block, with those below them, and its hidden panes.
fn tabs_of<'a>(
    teams: &Teams<'a>,
    block: &[Member<'a>],
    member: Member<'a>,
    focus: Option<On<PaneId>>,
    folded: &Folded,
    is_old: impl Fn(At) -> bool,
    rows: &mut Vec<Row<'a>>,
) {
    let (machine, work, project) = member;
    let leads = |pane: On<PaneId>| {
        let mut block = block.iter();
        block.any(|(at, _, one)| one.orchestrator.map(|lead| at.on(lead)) == Some(pane))
    };
    let id = machine.on(project.id);
    for group in teams.groups(block, member) {
        let tab = machine.on(group.tab.id);
        let team = match group.agents[..] {
            [] => Team::None,
            _ if folded.teams.contains(&tab) => Team::Folded,
            _ => Team::Open,
        };
        let agents = || group.agents.iter().map(|agent| agent.id());
        let waits = agents().filter_map(|agent| teams.status(agent));
        let waits = waits.filter(|status| matches!(status, ProgramStatus::Blocked { .. }));
        let waits = match waits.count() {
            0 => None,
            1 => Some("1 waits".to_owned()),
            count => Some(format!("{count} wait")),
        };
        let (beside, short) = match (team, waits) {
            // Its orchestrator is in another project, or hidden.
            (Team::None, _) => {
                let lead = group
                    .panes
                    .iter()
                    .find_map(|pane| teams.lead(machine.on(pane.id)));
                (lead.map(|lead| format!("for {lead}")), None)
            }
            (Team::Open, waits) => (waits, None),
            (Team::Folded, waits) => {
                let count = group.agents.len();
                let all = format!("{count} {}", if count == 1 { "agent" } else { "agents" });
                match waits {
                    // The dot says that somebody waits.
                    Some(waits) => (Some(format!("{all}, {waits}")), Some(all)),
                    None => (Some(all), None),
                }
            }
        };
        let mut panes = group.panes.clone();
        let agent = most(work, &panes);
        let sign = Sign::of(&group.main().content, agent.map(|agent| &agent.reported));
        let name = self::name(group.tab, group.main(), &panes, agent);
        let mut ids: Vec<_> = panes.iter().map(|pane| machine.on(pane.id)).collect();
        let has_lead = ids.iter().any(|pane| leads(*pane));
        let mut is_current = ids.iter().any(|pane| Some(*pane) == focus);
        if team == Team::Folded {
            panes.extend(group.agents.iter().map(|agent| agent.pane));
            // As in a folded project: nobody knows if one of a machine that is away still works.
            let is_known = |agent: &On<PaneId>| {
                agent.machine == machine
                    || !is_old(agent.machine)
                    || teams.status(*agent) != Some(ProgramStatus::Working)
            };
            ids.extend(agents());
            is_current = ids.iter().any(|pane| Some(*pane) == focus);
            ids.retain(is_known);
        }
        let (_, goes) = group.goes();
        rows.push(Row {
            sign: Some(sign),
            is_current,
            status: urgent(teams, ids),
            leads: has_lead,
            files: files(&panes),
            beside,
            short,
            ..Row::new(Is::Tab(tab, goes, team), name)
        });
        if team == Team::Folded {
            continue;
        }
        let last = group.agents.len().saturating_sub(1);
        rows.extend(group.agents.iter().enumerate().map(|(nth, agent)| {
            let (id, pane, is_last) = (agent.id(), agent.pane, nth == last);
            let at = agent.place();
            let reported = teams.reported(id).map(|agent| &agent.reported);
            Row {
                sign: Some(Sign::of(&pane.content, reported)),
                is_current: Some(id) == focus,
                status: teams.status(id),
                leads: leads(id),
                files: files(&[pane]),
                beside: teams.says(id).map(str::to_owned),
                ..Row::new(Is::Agent { at, is_last }, teams.name(*agent).into())
            }
        }));
    }
    if !project.hidden.is_empty() {
        // One that has a row below its orchestrator says its state there.
        let is_here = |pane: &&Pane| !teams.is_below(block, machine.on(pane.id));
        let hidden = project.hidden.iter().map(|hidden| &hidden.pane);
        let rest: Vec<_> = hidden.filter(is_here).collect();
        let name = format!("{} hidden", project.hidden.len());
        rows.push(Row {
            status: urgent(teams, rest.iter().map(|pane| machine.on(pane.id))),
            files: files(&rest),
            ..Row::new(Is::Hidden(id), name.into())
        });
    }
}

impl<'a> Row<'a> {
    fn new(is: Is, name: Cow<'a, str>) -> Row<'a> {
        Row {
            is,
            name,
            sign: None,
            is_current: false,
            status: None,
            leads: false,
            files: Files::None,
            beside: None,
            short: None,
            under: None,
            is_old: false,
        }
    }
}

fn files(panes: &[&Pane]) -> Files {
    Files::of(panes.iter().map(|pane| &pane.content))
}

/// Its own name, or that of the pane with this agent, or what runs in it. `main`: see [`crate::team::Group::main`].
fn name<'a>(
    tab: &'a Tab,
    main: &Pane,
    panes: &[&'a Pane],
    agent: Option<&'a PaneStatus>,
) -> Cow<'a, str> {
    let app = agent.and_then(|agent| agent.reported.app.as_deref());
    let app = app.map(agent::name);
    let of_agent = panes
        .iter()
        .find(|pane| agent.is_some_and(|agent| agent.pane == pane.id));
    let of_agent = of_agent.and_then(|pane| Some(pane.name.as_ref()?.as_str()));
    match tab.name.as_deref().or(of_agent).or(app) {
        Some(name) => name.into(),
        None => agent::title(main, None).into(),
    }
}

/// What matters most to a person comes first.
fn rank(status: ProgramStatus) -> u8 {
    match status {
        ProgramStatus::Blocked { .. } => 0,
        ProgramStatus::Error => 1,
        ProgramStatus::Working => 2,
        ProgramStatus::Done => 3,
        ProgramStatus::Idle => 4,
    }
}

fn urgent(teams: &Teams, panes: impl IntoIterator<Item = On<PaneId>>) -> Option<ProgramStatus> {
    let all = panes.into_iter().filter_map(|pane| teams.status(pane));
    all.min_by_key(|status| rank(*status))
}

/// The agent in these panes that matters most to a person.
fn most<'a>(work: &'a Work, panes: &[&Pane]) -> Option<&'a PaneStatus> {
    let agents = work.statuses.iter();
    let agents = agents.filter(|agent| panes.iter().any(|pane| pane.id == agent.pane));
    agents.min_by_key(|agent| rank(agent.reported.status))
}

/// The place of a pane, such as one whose agent waits for the person.
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Waiting {
    Shown(On<TabId>, On<PaneId>),
    Hidden(On<PaneId>),
}

/// Where a pane is.
pub fn find(machines: &[Machine], id: On<PaneId>) -> Option<(Waiting, &kea_client::Pane)> {
    let (.., work) = works(machines).find(|(at, ..)| *at == id.machine)?;
    work.projects.iter().find_map(|project| {
        let mut panes = project.tabs.iter().flat_map(|tab| {
            let panes = place(&tab.layout, Rect::default()).panes.into_iter();
            panes.map(|(pane, _)| (Waiting::Shown(id.machine.on(tab.id), id), pane))
        });
        let mut hidden = project.hidden.iter().map(|hidden| &hidden.pane);
        let shown = panes.find(|(_, pane)| pane.id == id.id);
        shown.or_else(|| Some((Waiting::Hidden(id), hidden.find(|pane| pane.id == id.id)?)))
    })
}

/// The next one after this pane, in the order of the sidebar, also in what is folded. After the last one
/// comes the first. With its question, if it asks one. `left`: the person went away from this
/// one, so it is not the next one.
pub fn next_waiting(
    machines: &[Machine],
    after: Option<On<PaneId>>,
    left: Option<On<QuestionId>>,
) -> Option<(Waiting, Option<On<Question>>)> {
    let mut all = Vec::new();
    let teams = Teams::new(machines);
    let mut add = |pane: On<PaneId>, to| {
        if machines[pane.machine.0].server.now().is_none() {
            return;
        }
        let status = teams.status(pane);
        let waits = matches!(status, Some(ProgramStatus::Blocked { .. }));
        all.push((pane, to, waits));
    };
    for Block { members, .. } in blocks(machines) {
        for member in &members {
            let (at, _, project) = *member;
            for group in teams.groups(&members, *member) {
                let tab = at.on(group.tab.id);
                for pane in &group.panes {
                    add(at.on(pane.id), Waiting::Shown(tab, at.on(pane.id)));
                }
                for agent in &group.agents {
                    add(agent.id(), agent.place());
                }
            }
            let hidden = project.hidden.iter().map(|hidden| at.on(hidden.pane.id));
            for pane in hidden.filter(|pane| !teams.is_below(&members, *pane)) {
                add(pane, Waiting::Hidden(pane));
            }
        }
    }
    let start = all.iter().position(|(pane, ..)| Some(*pane) == after);
    all.rotate_left(start.map_or(0, |at| at + 1));
    let own = after.and_then(|pane| question(machines, pane));
    let own = own.map(|asked| asked.machine.on(asked.id.id));
    if own.is_some() && own != left {
        // Where the person is already.
        all.rotate_right(1);
    }
    let (pane, to, _) = all.into_iter().find(|(.., waits)| *waits)?;
    Some((to, question(machines, pane)))
}

/// The question that this pane asks first.
pub fn question(machines: &[Machine], pane: On<PaneId>) -> Option<On<Question>> {
    let work = machines[pane.machine.0].server.now()?;
    let asked = work.questions.iter().find(|asked| asked.pane == pane.id)?;
    Some(pane.machine.on(*asked))
}

/// The name that the machine has in its network, without the network.
pub fn machine() -> String {
    let name = Command::new("uname").arg("-n").output();
    let name = name.map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
    let name = name.unwrap_or_default();
    match short(name.trim()) {
        "" => "This machine".to_owned(),
        name => name.to_owned(),
    }
}

/// What the sidebar lists.
pub struct Listed<'a> {
    pub rows: Vec<Row<'a>>,
    /// The machines that are not connected and that no row names.
    pub away: Vec<Place<'a>>,
}

/// `focus`: the pane that has the keys. `is_slow`: one that still connects says so. `time`: as
/// [`crate::footer::time`].
pub fn listed<'a>(
    machines: &'a [Machine],
    focus: Option<On<PaneId>>,
    folded: &Folded,
    is_slow: bool,
    time: u64,
) -> Listed<'a> {
    let place = |at: At| {
        let machine = &machines[at.0];
        Place {
            at: Some(at),
            name: Cow::from(&machine.name),
            trouble: Trouble::of(&machine.server, is_slow, time),
        }
    };
    let rows = rows(machines, focus, folded, place);
    let is_named = |away: &Place| {
        let mut names = rows.iter().filter_map(|row| row.under.as_ref());
        names.any(|name| name.at == away.at)
    };
    let away = (0..machines.len()).map(|at| place(At(at)));
    let away = away.filter(|place| place.trouble.is_some() && !is_named(place));
    let away = away.collect();
    Listed { rows, away }
}

/// What it draws, apart from the theme.
pub struct Sidebar<'a> {
    pub listed: Listed<'a>,
    /// The page that shows. The rows of all pages are always there.
    pub page: Option<Which>,
    /// So many tasks wait for the person.
    pub needs_you: usize,
    /// The window has no bar of the system: its buttons are here, and one can drag it here.
    pub has_top: bool,
    /// The keys for a new project. Empty: it has none.
    pub new_project: String,
    /// The room that it has.
    pub height: f32,
    pub shimmer: Shimmer,
}

impl Sidebar<'_> {
    /// It is built again only when it changes, so that it costs a key nothing.
    pub fn view(&self, theme: &Theme) -> El {
        let rows = self.listed.rows.iter().map(|row| {
            let status = row.status.map(word);
            (
                (row.is, &row.name, row.sign, row.is_current, row.leads),
                (status, row.files, &row.beside, &row.under, row.is_old),
            )
        });
        let rows: Vec<_> = rows.collect();
        let TextStyle { size, family, .. } = theme.font;
        let version = (
            (rows, &self.listed.away),
            (self.page, self.needs_you),
            (size.to_bits(), family),
            &theme.colours,
            (self.has_top, &self.new_project),
            self.spare().to_bits(),
            // Not the time in it: a band that moves goes on by itself.
            std::mem::discriminant(&self.shimmer),
        );
        memo("sidebar", version, || self.build(theme))
    }

    fn build(&self, theme: &Theme) -> El {
        let line = rgb(theme.line);
        // Its line is level with the one under the titles of the panes.
        let top = row()
            .w_full()
            .h(TITLE)
            .pb(LINE)
            .pl(EDGE)
            // The plus ends at the edge, and not its box.
            .pr(EDGE - 6.0)
            .items_center()
            .border_sides([0.0, 0.0, LINE, 0.0], line);
        let top = match self.has_top {
            // The buttons of the window are there.
            true => top.window_drag(),
            false => top.child(named("Projects", theme.font, theme.quiet)),
        };
        let top = top.child(spacer()).child(self.plus(theme));
        let spare = self.spare();
        // A few points between the last line and the pages would look like a mistake. So the pages take them.
        let is_full = (0.0..END).contains(&spare);
        let between = || el().w_full().h(LINE).fill(rgb(theme.line).alpha(0.55));
        let mut lines = Vec::new();
        for (is_divided, nth, row) in self.divided() {
            lines.extend(is_divided.then(between));
            let above = if is_divided || nth == 0 { ABOVE } else { 0.0 };
            lines.push(row.view(above, theme, self.shimmer));
        }
        if !self.listed.away.is_empty() {
            lines.extend((!self.listed.rows.is_empty()).then(between));
            let away = self.listed.away.iter().enumerate();
            lines.extend(
                away.map(|(nth, away)| away.view(if nth == 0 { ABOVE } else { 0.0 }, theme)),
            );
        }
        let rest = col().w_full().grow(1.0).min_h(0.0).key("projects");
        let rest = rest.children(lines);
        // With an area that scrolls, Rune draws the whole window again for each key.
        let rest = match spare >= 0.0 {
            true => rest,
            false => rest.child(el().h(END)).scroll(ScrollSpec::default()),
        };
        let more = if is_full { spare } else { 0.0 };
        let mut heights = [ROW + (more / 2.0).ceil(), ROW + (more / 2.0).floor()].into_iter();
        let pages = PAGES.map(|page| {
            let needs_you = match page {
                Which::Tasks => self.needs_you,
                Which::Settings => 0,
            };
            let row = page_row(page, self.page == Some(page), needs_you, theme);
            row.h(heights.next().unwrap_or(ROW))
        });
        // They do not scroll with the projects.
        let pages = col()
            .w_full()
            .border_sides([LINE, 0.0, 0.0, 0.0], line)
            .children(pages);
        col()
            .w(WIDTH)
            .h_full()
            .role("navigation")
            .label("Projects")
            .border_sides([0.0, LINE, 0.0, 0.0], line)
            .pr(LINE)
            .child(top)
            .child(rest)
            .child(pages)
    }

    fn plus(&self, theme: &Theme) -> El {
        let help = match &self.new_project[..] {
            "" => "New project".to_owned(),
            keys => format!("New project, {keys}"),
        };
        let sign = icon(&agent::PLUS, 16.0).color(rgb(theme.quiet));
        el().key("new-project-plus")
            .role("button")
            .label("New project")
            .help(help)
            .cursor(Cursor::Pointer)
            .size(24.0, 24.0)
            .center()
            .hover_group()
            .hover_fill(rgb(theme.selected))
            .on_press(|s: &mut Window, tx: &mut Tx| {
                s.does(Did::Chose(Choice::Act(Action::NewProject)), tx);
            })
            .child(sign.group_color(rgb(theme.ink)))
    }

    /// Each row, whether the quiet line between two projects is before it, and its place in the list.
    fn divided(&self) -> impl Iterator<Item = (bool, usize, &Row<'_>)> {
        let rows = self.listed.rows.iter().enumerate();
        rows.map(|(nth, row)| {
            let is_head = matches!(row.is, Is::Open(_) | Is::Folded(_));
            (is_head && nth > 0, nth, row)
        })
    }

    /// What all rows leave of the height. Below 0, they scroll.
    fn spare(&self) -> f32 {
        let rows = self.divided().map(|(is_divided, nth, row)| {
            let line = if is_divided { LINE } else { 0.0 };
            let above = if is_divided || nth == 0 { ABOVE } else { 0.0 };
            line + above + row.height()
        });
        let away = match self.listed.away.len() {
            0 => 0.0,
            count => ABOVE + count as f32 * ROW,
        };
        let is_divided = !self.listed.away.is_empty() && !self.listed.rows.is_empty();
        let away = away + if is_divided { LINE } else { 0.0 };
        let pages = LINE + PAGES.len() as f32 * ROW;
        self.height - (TITLE + rows.sum::<f32>() + away + pages)
    }
}

/// The small sign of a machine and what one says of it.
pub fn on_machine(sign: &'static Icon, says: &str, theme: &Theme) -> El {
    row()
        .items_center()
        .gap(GAP)
        .child(icon(sign, 12.0).color(rgb(theme.quiet)))
        .child(named(says, theme.small, theme.quiet))
}

/// The sign of a machine. The client does not know the system of another one.
pub fn sign_of_machine(at: At) -> &'static Icon {
    match at {
        #[cfg(target_os = "macos")]
        HERE => &MAC,
        _ => &MACHINE,
    }
}

impl Place<'_> {
    /// As a row of its own. `above`: as for a row.
    fn view(&self, above: f32, theme: &Theme) -> El {
        let line = row()
            .key(format!("machine-{}", self.at.unwrap_or(HERE).0))
            .label(self.said())
            .help(self.help().unwrap_or_default())
            .w_full()
            .h(above + ROW)
            .pt(above)
            .items_center()
            .gap(STEP)
            .pl(EDGE)
            .pr(EDGE)
            .child(icon(self.sign(), 16.0).color(rgb(theme.quiet)))
            .child(named(&self.name, theme.font, theme.quiet));
        self.pressed(line)
    }
}

fn page_row(page: Which, is_shown: bool, needs_you: usize, theme: &Theme) -> El {
    let (name, action) = match page {
        Which::Settings => (page::NAME, Action::Settings),
        Which::Tasks => (tasks::NAME, Action::Tasks),
    };
    let label = match needs_you {
        0 => name.to_owned(),
        count => format!("{name}: {count} for you"),
    };
    let line = row()
        .key(format!("page-{name}"))
        .role("button")
        .label(label)
        .w_full()
        .h(ROW)
        // Level with the machines: it has all of them.
        .pl(EDGE - OVER)
        .pr(EDGE)
        .gap(GAP)
        .items_center()
        .hover_group()
        .press_on_down()
        .on_press(move |s: &mut Window, tx: &mut Tx| s.does(Did::Chose(Choice::Act(action)), tx));
    let (line, font, color) = match is_shown {
        true => (line.fill(rgb(theme.selected)), theme.medium, theme.ink),
        false => {
            let line = line.hover_fill(rgb(theme.selected).alpha(0.5));
            (line, theme.font, theme.quiet)
        }
    };
    let name = named(name, font, theme.ink);
    let count = (needs_you > 0).then(|| {
        let count = text(needs_you.to_string()).font(theme.font);
        let dot = el().size(agent::DOT, agent::DOT).radius(agent::DOT / 2.0);
        let both = row().gap(GAP).items_center();
        both.child(count.color(rgb(theme.quiet)))
            .child(dot.fill(rgb(theme.needs_you)))
    });
    line.child(sign_of_page(page, color))
        .child(name)
        .child(spacer())
        .children(count)
}

/// As wide as the sign of a tab.
pub fn sign_of_page(page: Which, color: Rgb) -> El {
    let sign = match page {
        Which::Settings => &page::SIGN,
        Which::Tasks => &tasks::SIGN,
    };
    let sign = icon(sign, 16.0).color(rgb(color));
    el().size(BOX, BOX).center().child(sign)
}

impl Row<'_> {
    fn height(&self) -> f32 {
        ROW + if self.under.is_some() { SECOND } else { 0.0 }
    }

    /// Left of its name.
    fn before(&self) -> f32 {
        match self.is {
            Is::Agent { .. } => AGENT + BOX + GAP,
            Is::Tab(..) | Is::Hidden(_) => TAB + BOX + GAP,
            Is::Open(_) | Is::Folded(_) => PROJECT,
        }
    }

    /// `above`: more room, inside of it. Only a project follows a line.
    fn view(&self, above: f32, theme: &Theme, shimmer: Shimmer) -> El {
        let mut label = self.name.to_string();
        let place = self.under.as_ref().map(Place::said);
        for more in [
            self.leads.then_some("orchestrator"),
            self.status.map(word),
            self.beside.as_deref(),
            place.as_deref(),
        ] {
            label.extend(more.map(|more| format!(", {more}")));
        }
        let second = self.height() - ROW;
        let line = row()
            .label(label + self.files.word())
            .w_full()
            .h(above + self.height())
            .pt(above)
            .pb(second)
            .opacity(if self.is_old { 0.5 } else { 1.0 })
            .items_center()
            .hover_group()
            .press_on_down();
        let line = match self.is_current {
            true => line.fill(rgb(theme.selected)),
            false => line,
        };
        // The lines to the agents. They are not dimmed with the row, because one line goes through rows of several
        // machines.
        let mut tree = Vec::new();
        let line = match self.is {
            Is::Open(id) | Is::Folded(id) => {
                let is_open = matches!(self.is, Is::Open(_));
                line.key(format!("project-{}-{}", id.machine.0, id.id.0))
                    .expanded(is_open)
                    .pl(EDGE)
                    .gap(STEP)
                    .on_press(move |s: &mut Window| s.folded.turn(id))
                    .child(chevron(is_open, theme))
            }
            Is::Tab(id, pane, team) => {
                let turn = (team != Team::None).then(|| {
                    // At the place of the one of a project, and as high as the row.
                    let turn = el().absolute(0.0, 0.0).size(TAB, ROW);
                    turn.key(format!("team-{}-{}", id.machine.0, id.id.0))
                        .label("Its agents")
                        .expanded(team == Team::Open)
                        .press_on_down()
                        .on_press(move |s: &mut Window| s.folded.turn_team(id))
                        .child(
                            chevron(team == Team::Open, theme).absolute(EDGE, (ROW - SIGN) / 2.0),
                        )
                });
                if team == Team::Open {
                    let down = (LINE, ROW + second - BELOW);
                    tree.push(branch(theme, (BRANCH, BELOW), down));
                }
                self.active(line, theme)
                    .key(tab_key(id))
                    .pl(TAB)
                    .gap(GAP)
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.click(id, pane, tx))
                    .children(self.sign(theme))
                    .children(turn)
            }
            Is::Agent { at, is_last } => {
                let end = if is_last { MIDDLE + LINE } else { ROW + second };
                let line = self.active(line, theme).pl(AGENT).gap(GAP);
                let line = match at {
                    Waiting::Shown(tab, pane) => line
                        .key(agent_key(pane))
                        .on_press(move |s: &mut Window, tx: &mut Tx| s.click(tab, Some(pane), tx)),
                    Waiting::Hidden(pane) => {
                        line.key(agent_key(pane))
                            .on_press(move |s: &mut Window, tx: &mut Tx| {
                                s.does(Did::Chose(Choice::BringBack(pane)), tx)
                            })
                    }
                };
                tree.push(branch(theme, (BRANCH, 0.0), (LINE, end)));
                tree.push(branch(theme, (AGENT - ACROSS, MIDDLE), (ACROSS, LINE)));
                line.children(self.sign(theme))
            }
            Is::Hidden(id) => line
                .key(format!("hidden-{}-{}", id.machine.0, id.id.0))
                .pl(TAB + BOX + GAP)
                .hover_fill(rgb(theme.selected).alpha(0.5))
                .on_press(move |s: &mut Window| s.find(Lists::Hidden(id))),
        };
        let dot = self.status.and_then(|status| agent::dot(status, theme));
        // Without the gap of the row between them.
        let name = row().grow(1.0).min_w(0.0).items_center();
        let (written, room) = self.name(theme, shimmer);
        let room = room - dot.as_ref().map_or(0.0, |_| agent::DOT + STEP) - STEP;
        let fits = |text: &&String| measure(text, &[], theme.font, None).0.ceil() <= room;
        let whole = self.beside.as_ref().filter(fits);
        let cut = self.short.as_ref().or(self.beside.as_ref());
        let beside = whole.or(cut).filter(|_| room >= LEAST);
        let beside = beside.map(|beside| {
            let beside = named(beside, theme.font, theme.quiet);
            el().ml(STEP).max_w(room).child(beside)
        });
        // Where it is, when that is not the machine of the person. Its sign stands below the name.
        let under = self.under.as_ref().map(|under| {
            let room = WIDTH - LINE - self.before() - EDGE;
            let line = on_machine(under.sign(), &under.name, theme)
                .absolute(self.before(), above + UNDER)
                .h(SECOND)
                .max_w(room);
            under.pressed(line)
        });
        let line = line.pr(EDGE).child(
            name.child(written)
                .children(self.mark(theme))
                .children(self.files.view(theme))
                .children(beside),
        );
        // A mark has no soft end, as a name that is cut has.
        let line = line.children(dot.map(|dot| dot.ml(if self.leads { STEP } else { 0.0 })));
        let line = match self.under.as_ref().and_then(Place::help) {
            Some(help) => line.help(help),
            None => line,
        };
        match self.is_old {
            // The name of its machine stays easy to read.
            true => el().w_full().child(line).children(tree).children(under),
            false => line.children(tree).children(under),
        }
    }

    fn sign(&self, theme: &Theme) -> Option<El> {
        self.sign
            .map(|sign| sign.view(self.status, self.is_current, theme))
    }

    /// Quiet, and no dot: a dot says how an agent does.
    fn mark(&self, theme: &Theme) -> Option<El> {
        let sign = || icon(&LEADS, MARK).color(rgb(theme.quiet));
        // As high as the row, for the pointer.
        let mark = || el().h(ROW).pl(STEP).center().child(sign());
        self.leads
            .then(|| mark().key("leads").help("The orchestrator of this project"))
    }

    /// Of a tab or an agent.
    fn active(&self, line: El, theme: &Theme) -> El {
        match self.is_current {
            true => line.current(Current::Page),
            false => line.hover_fill(rgb(theme.selected).alpha(0.5)),
        }
    }

    /// And the room that is left after it.
    fn name(&self, theme: &Theme, shimmer: Shimmer) -> (El, f32) {
        let before = self.before();
        let (font, color) = match self.is {
            Is::Agent { .. } | Is::Tab(..) if self.is_current => (theme.medium, theme.ink),
            Is::Agent { .. } | Is::Tab(..) => (theme.font, theme.ink),
            Is::Hidden(_) => (theme.font, theme.quiet),
            Is::Open(_) | Is::Folded(_) if self.is_current => (theme.font, theme.ink),
            Is::Open(_) | Is::Folded(_) => (theme.font, theme.quiet),
        };
        let mark = if self.leads { STEP + MARK } else { 0.0 };
        let room = WIDTH - LINE - before - EDGE - self.files.width() - mark;
        let rest = room - measure(&self.name, &[], font, None).0.ceil();
        let name = match self.status {
            // Of a machine that is away, nobody knows if it still works.
            Some(ProgramStatus::Working) if !self.is_old => {
                shimmer.over(&self.name, font, theme.ink, room)
            }
            _ => named(&self.name, font, color).group_color(rgb(theme.ink)),
        };
        (name, rest)
    }
}

/// A part of the line from an orchestrator to its agents. The colour of the other lines is lost on a chosen row.
fn branch(theme: &Theme, (x, y): (f32, f32), (w, h): (f32, f32)) -> El {
    el().absolute(x, y)
        .size(w, h)
        .fill(rgb(theme.quiet).alpha(0.6))
}

/// Of the row that this pane of a tab has: its own one, or that of the tab.
pub fn key(machines: &[Machine], tab: On<TabId>, pane: Option<On<PaneId>>) -> String {
    let has_row = |pane: &On<PaneId>| team::has_row(machines, *pane);
    pane.filter(has_row).map_or(tab_key(tab), agent_key)
}

fn tab_key(tab: On<TabId>) -> String {
    format!("tab-{}-{}", tab.machine.0, tab.id.0)
}

fn agent_key(pane: On<PaneId>) -> String {
    format!("agent-{}-{}", pane.machine.0, pane.id.0)
}

fn named(name: &str, font: TextStyle, color: Rgb) -> El {
    let name = text(name.to_owned()).font(font).color(rgb(color));
    name.min_w(0.0).truncate()
}

pub fn chevron(is_open: bool, theme: &Theme) -> El {
    let sign = if is_open { &OPEN } else { &FOLDED };
    icon(sign, 16.0).color(rgb(theme.quiet))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::tests::{hidden, machine, project, tab};
    use kea_client::Task;
    use serde_json::json;

    fn status(pane: u64, status: serde_json::Value) -> PaneStatus {
        let mut status = status;
        status["pane"] = json!(PaneId(pane));
        serde_json::from_value(status).unwrap()
    }

    /// The rows as short texts: what it is, its name, `*` when it is the current one, and its state.
    fn said(work: &Work, focus: u64, folded: &Folded) -> Vec<String> {
        let machines = [machine("mac", work.clone())];
        said_of(&machines, HERE.on(PaneId(focus)), folded)
    }

    /// The same for several machines: `@` and where it is, and `~` when it is dimmed.
    fn said_of(machines: &[Machine], focus: On<PaneId>, folded: &Folded) -> Vec<String> {
        let listed = listed(machines, Some(focus), folded, true, 0);
        let rows = listed.rows.into_iter();
        let said = rows.map(|row| {
            let is = match row.is {
                Is::Open(_) => "v",
                Is::Folded(_) => ">",
                Is::Tab(..) => "-",
                Is::Agent { is_last, .. } => {
                    if is_last {
                        "└"
                    } else {
                        "├"
                    }
                }
                Is::Hidden(_) => "+",
            };
            let current = if row.is_current { "*" } else { "" };
            let state = row
                .status
                .map_or(String::new(), |status| format!(" {}", word(status)));
            let beside = row
                .beside
                .map_or(String::new(), |beside| format!(" ({beside})"));
            let leads = if row.leads { " [leads]" } else { "" };
            let under = row.under.as_ref();
            let under = under.map_or(String::new(), |under| format!(" @ {}", seen(under)));
            let old = if row.is_old { " ~" } else { "" };
            format!(
                "{is} {}{current}{leads}{state}{beside}{under}{old}",
                row.name
            )
            .trim_end()
            .to_owned()
        });
        said.collect()
    }

    #[test]
    fn a_tab_shows_the_agent_that_matters_most_and_a_folded_project_too() {
        let mut shop = project(
            1,
            "shop",
            vec![tab(10, &[1, 2, 3]), tab(11, &[4]), tab(12, &[5])],
        );
        shop.tabs[0].name = Some("Checkout".to_owned());
        shop.hidden = hidden(&[8, 9]);
        let mut work = Work {
            projects: vec![
                shop,
                project(2, "bar", vec![tab(20, &[6])]),
                project(3, "new", vec![]),
            ],
            statuses: vec![
                status(1, json!({ "state": "done" })),
                status(2, json!({ "state": "blocked", "kind": "permission" })),
                status(3, json!({ "state": "error" })),
                status(4, json!({ "state": "working", "app": "pi" })),
                status(9, json!({ "state": "done" })),
            ],
            ..Work::default()
        };
        let mut folded = Folded::default();
        let open = [
            "v shop",
            "- Checkout Asks permission",
            "- Pi* Working",
            "- sh",
            "+ 2 hidden Done",
        ];
        let others = ["v bar", "- sh", "v new"];
        assert_eq!(said(&work, 4, &folded), [&open[..], &others].concat());
        folded.turn(HERE.on(ProjectId(1)));
        let shut = ["> shop* Asks permission"];
        assert_eq!(said(&work, 4, &folded), [&shut[..], &others].concat());
        // The person answered.
        work.statuses.remove(1);
        assert_eq!(said(&work, 6, &folded)[0], "> shop Failed");
        // It needs the person, and no tab shows it.
        work.statuses.push(status(8, json!({ "state": "blocked" })));
        assert_eq!(said(&work, 6, &folded)[0], "> shop Needs you");
        folded.turn(HERE.on(ProjectId(1)));
        assert_eq!(said(&work, 6, &folded)[1], "- Checkout Failed");
        assert_eq!(said(&work, 6, &folded)[4], "+ 2 hidden Needs you");
    }

    /// `from`: the pane that gave it, or 0 for the person.
    fn task(id: u64, from: u64, state: serde_json::Value) -> Task {
        let mut task = state;
        for (name, value) in [("id", id), ("project", 1), ("since", 0)] {
            task[name] = json!(value);
        }
        task["title"] = json!(format!("task {id}"));
        if from != 0 {
            task["from"] = json!(from);
        }
        serde_json::from_value(task).unwrap()
    }

    fn works(pane: u64) -> serde_json::Value {
        json!({ "state": "working", "pane": pane })
    }

    #[test]
    fn an_agent_stands_once_and_below_the_one_that_gave_its_newest_task() {
        let tabs = vec![
            tab(10, &[1, 2]),
            tab(11, &[3]),
            tab(12, &[4]),
            tab(13, &[5]),
        ];
        let mut shop = project(1, "shop", tabs);
        shop.hidden = hidden(&[8]);
        let merge = json!({ "for": "person", "title": "Merge it" });
        let mut work = Work {
            projects: vec![shop, project(2, "bar", vec![tab(20, &[6])])],
            tasks: vec![
                task(1, 5, works(3)),
                task(2, 1, json!({ "state": "done", "pane": 2 })),
                task(3, 1, json!({ "state": "waits", "pane": 3, "on": merge })),
                // Newer, but done.
                task(4, 5, json!({ "state": "done", "pane": 3 })),
                // An agent of an agent, and one that closes a circle.
                task(5, 3, works(4)),
                task(6, 4, works(1)),
                task(7, 1, works(6)),
                task(8, 1, works(8)),
                task(9, 0, works(5)),
            ],
            ..Work::default()
        };
        let mut folded = Folded::default();
        let open = [
            "v shop",
            "- sh* (1 waits)",
            "├ sh (done)",
            "├ sh Needs you (Merge it)",
            "├ sh (task 5)",
            "└ sh (task 8)",
            "- sh",
            "+ 1 hidden",
            "v bar",
            "- sh (for sh)",
        ];
        assert_eq!(said(&work, 1, &folded), open);
        // The key folds the agents and opens them again. In a folded project, it opens that first.
        let shop = HERE.on(ProjectId(1));
        let team = team::of(&[machine("mac", work.clone())], HERE.on(PaneId(4)));
        assert_eq!(team, Some(HERE.on(TabId(10))));
        folded.turn_here(shop, team);
        let shut = "- sh* Needs you (4 agents, 1 waits)";
        assert_eq!(said(&work, 4, &folded)[1..3], [shut, "- sh"]);
        folded.turn_here(shop, team);
        assert_eq!(said(&work, 1, &folded), open);
        folded.turn(shop);
        assert_eq!(said(&work, 4, &folded)[0], "> shop* Needs you");
        folded.turn_here(shop, team);
        assert_eq!(said(&work, 1, &folded), open);
        // Its tab is closed. One has an older task of a pane that is there, and the others stand by themselves.
        work.projects[0].tabs.remove(0);
        let alone = [
            "v shop",
            "- sh",
            "├ sh (task 1)",
            "└ sh* (task 5)",
            "+ 1 hidden",
            "v bar",
            "- sh",
        ];
        assert_eq!(said(&work, 4, &folded), alone);
    }

    #[test]
    fn the_mark_is_at_the_row_that_the_orchestrator_has() {
        // 1 is a split beside its helper 2, and 3 has a tab of its own.
        let mut shop = project(1, "shop", vec![tab(10, &[1, 2]), tab(11, &[3])]);
        shop.hidden = hidden(&[4]);
        let mut work = Work {
            projects: vec![shop],
            tasks: vec![task(1, 1, works(2))],
            ..Work::default()
        };
        let mut seen = |pane| {
            work.projects[0].orchestrator = Some(PaneId(pane));
            let rows = said(&work, 9, &Folded::default());
            rows.iter().position(|row| row.contains("[leads]"))
        };
        assert_eq!(
            [1, 2, 3, 4].map(&mut seen),
            [Some(1), Some(2), Some(3), None]
        );
    }

    #[test]
    fn the_keys_go_through_the_agents_as_one_sees_them() {
        // 2 is a split beside its orchestrator 1, and 4 is another one, after a tab that is no agent.
        let tabs = vec![tab(10, &[1, 2]), tab(11, &[3]), tab(12, &[4])];
        let work = Work {
            projects: vec![project(1, "shop", tabs)],
            statuses: [3, 4]
                .map(|pane| status(pane, json!({ "state": "blocked" })))
                .into(),
            tasks: vec![task(1, 1, works(2)), task(2, 1, works(4))],
            ..Work::default()
        };
        let machines = [machine("mac", work)];
        let step = |from, by| {
            let block = &blocks(&machines)[0].members;
            let to = team::step(&machines, block, Some(HERE.on(PaneId(from))), by);
            to.map(|(tab, pane)| (tab.id.0, pane.map(|pane| pane.id.0)))
        };
        let seen = [
            (1, (10, Some(1))),
            (2, (10, Some(2))),
            (4, (12, Some(4))),
            (3, (11, None)),
        ];
        for (at, (pane, place)) in seen.into_iter().enumerate() {
            let next = seen[(at + 1) % seen.len()].1;
            assert_eq!(step(pane, 1), Some(next), "after {pane}");
            assert_eq!(step(seen[(at + 1) % seen.len()].0, -1), Some(place));
        }
        let next = next_waiting(&machines, Some(HERE.on(PaneId(1))), None);
        let fourth = Waiting::Shown(HERE.on(TabId(12)), HERE.on(PaneId(4)));
        assert_eq!(next.map(|(to, _)| to), Some(fourth));
    }

    #[test]
    fn the_next_waiting_agent_goes_down_the_sidebar_and_round_again() {
        let mut shop = project(1, "shop", vec![tab(10, &[1, 2]), tab(11, &[3])]);
        shop.hidden = hidden(&[4]);
        let mut work = Work {
            projects: vec![shop, project(2, "bar", vec![tab(20, &[5])])],
            statuses: vec![status(1, json!({ "state": "working" }))],
            ..Work::default()
        };
        let on = |at: usize, pane| At(at).on(PaneId(pane));
        let shown = |at: usize, tab, pane| Waiting::Shown(At(at).on(TabId(tab)), on(at, pane));
        let next_waiting =
            |machines: &[Machine], after| next_waiting(machines, after, None).map(|(to, _)| to);
        let one = |work: &Work| [machine("mac", work.clone())];
        assert_eq!(next_waiting(&one(&work), Some(on(0, 1))), None);
        // Not in the order in which they began to wait.
        for pane in [5, 2, 4] {
            work.statuses
                .push(status(pane, json!({ "state": "blocked" })));
        }
        let (second, last) = (shown(0, 10, 2), shown(0, 20, 5));
        for (after, expected) in [
            (1, second),
            (2, Waiting::Hidden(on(0, 4))),
            (3, Waiting::Hidden(on(0, 4))),
            (4, last),
            (5, second),
        ] {
            let next = next_waiting(&one(&work), Some(on(0, after)));
            assert_eq!(next, Some(expected), "after {after}");
        }
        assert_eq!(next_waiting(&one(&work), None), Some(second));
        // The same panes on two machines: it goes on to the next machine, and not to a lost one.
        let mut both = [machine("mac", work.clone()), machine("pc", work)];
        assert_eq!(next_waiting(&both, Some(on(0, 5))), Some(shown(1, 10, 2)));
        assert_eq!(next_waiting(&both, Some(on(1, 5))), Some(second));
        both[1].server = lost(&both[1]);
        assert_eq!(next_waiting(&both, Some(on(0, 5))), Some(second));
    }

    #[test]
    fn a_question_opens_where_the_person_is_and_not_the_one_that_they_left() {
        let asks = |id: u64, pane: u64| Question {
            id: QuestionId(id),
            pane: PaneId(pane),
            typed: false,
        };
        let blocked = |pane| status(pane, json!({ "state": "blocked", "kind": "question" }));
        let work = Work {
            projects: vec![project(1, "shop", vec![tab(10, &[1, 2, 3])])],
            statuses: vec![blocked(1), blocked(2)],
            questions: vec![asks(7, 2), asks(8, 1), asks(9, 1)],
            ..Work::default()
        };
        let machines = [machine("mac", work)];
        let on = |pane| HERE.on(PaneId(pane));
        let left = |id| Some(HERE.on(QuestionId(id)));
        let next = |after, left| {
            let (to, asks) = super::next_waiting(&machines, Some(on(after)), left).unwrap();
            let pane = match to {
                Waiting::Shown(_, pane) => pane.id.0,
                Waiting::Hidden(pane) => pane.id.0,
            };
            (pane, asks.unwrap().id.id.0)
        };
        // The first question of its own pane, then that of another one.
        assert_eq!(next(1, None), (1, 8));
        assert_eq!(next(1, left(8)), (2, 7));
        assert_eq!(next(2, left(7)), (1, 8));
        assert_eq!(next(3, None), (1, 8));
    }

    fn lost(machine: &Machine) -> Server {
        Server::Away {
            since: 1000,
            why: "no route".to_owned(),
            work: machine.server.now().cloned(),
            is_hurried: false,
        }
    }

    #[test]
    fn a_lost_machine_keeps_its_rows_as_they_were_and_says_why() {
        let work = |name| Work {
            projects: vec![project(1, name, vec![tab(10, &[1])])],
            ..Work::default()
        };
        let mut machines = [machine("mac", work("shop")), machine("pc", work("bar"))];
        let mut folded = Folded::default();
        // Only the project of the other machine, which has the same number.
        folded.turn(At(1).on(ProjectId(1)));
        let focus = Some(HERE.on(PaneId(1)));
        let said = |machines: &[Machine]| {
            let listed = listed(machines, focus, &folded, false, 1130);
            let rows = listed.rows.iter();
            let rows: Vec<_> = rows
                .map(|row| {
                    (
                        row.is,
                        row.is_current,
                        row.under.as_ref().map(seen),
                        row.is_old,
                    )
                })
                .collect();
            let away = listed.away.into_iter();
            let away: Vec<_> = away.map(|one| (one.said(), seen(&one))).collect();
            let mut help = listed.rows.iter().filter_map(|row| row.under.as_ref());
            (rows, away, help.find_map(Place::help))
        };
        let tab = Is::Tab(HERE.on(TabId(10)), None, Team::None);
        let there = Is::Folded(At(1).on(ProjectId(1)));
        // Nothing jumps.
        let all = |under: &str, is_old| {
            [
                (Is::Open(HERE.on(ProjectId(1))), false, None, false),
                (tab, true, None, false),
                (there, false, Some(under.to_owned()), is_old),
            ]
        };
        let (rows, away, help) = said(&machines);
        assert_eq!(rows, all("pc", false));
        assert_eq!((away, help), (Vec::new(), None));
        machines[1].server = lost(&machines[1]);
        let (rows, away, help) = said(&machines);
        // The sign says it, and the words are for the pointer.
        assert_eq!(rows, all("(crossed) pc", true));
        assert_eq!(away, []);
        let help = help.unwrap();
        assert!(
            help.contains("2 min") && help.contains("no route"),
            "{help}"
        );
        // No row names it, so it has one of its own.
        machines[1].server = Server::Away {
            since: 1000,
            why: "no route".to_owned(),
            work: None,
            is_hurried: false,
        };
        let (rows, away, _) = said(&machines);
        assert_eq!(rows, all("pc", true)[..2]);
        let own = ("pc, not connected".to_owned(), "(crossed) pc".to_owned());
        assert_eq!(away, [own]);
    }

    /// A machine as one sees it.
    fn seen(place: &Place) -> String {
        match place.trouble {
            Some(_) => format!("(crossed) {}", place.name),
            None => place.name.to_string(),
        }
    }

    /// Each row as `name @ machine`, with what stands below the tabs of the project.
    fn places(machines: &[Machine]) -> Vec<String> {
        let listed = listed(machines, None, &Folded::default(), true, 0);
        let rows = listed.rows.into_iter();
        rows.map(|row| match row.under {
            Some(under) => format!("{} @ {}", row.name, seen(&under)),
            None => row.name.into_owned(),
        })
        .collect()
    }

    fn owned(machine_id: char, mut work: Work) -> Work {
        work.machine = Some(String::from(machine_id).repeat(32).try_into().unwrap());
        work
    }

    /// The first pane of `pc`, as a server on another machine names it.
    fn from_pc() -> serde_json::Value {
        json!({ "machine": "a".repeat(32), "host": "pc-host", "pane": 1 })
    }

    /// The owner `pc` with an orchestrator, a helper, and a tab for nobody, and what it has on `mac`: a helper and a
    /// tab for nobody. The numbers of the panes are the same on both.
    fn far_team() -> [Work; 2] {
        let named = |tabs: [(u64, &str); 3]| {
            let tabs = tabs.into_iter().filter(|(_, name)| !name.is_empty());
            let tabs = tabs.map(|(id, name)| {
                let mut tab = tab(id * 10, &[id]);
                tab.name = Some(name.to_owned());
                tab
            });
            project(1, "shop", tabs.collect())
        };
        let mut shop = named([(1, "lead"), (2, "prices"), (3, "server")]);
        shop.orchestrator = Some(PaneId(1));
        let mut guest = named([(1, "logs"), (2, "build"), (0, "")]);
        guest.owner = serde_json::from_value(json!({ "guest_of": {
            "machine": "a".repeat(32), "host": "pc-host", "project": { "id": 1, "name": "shop" }
        }}))
        .unwrap();
        let merge = json!({ "for": "person", "title": "Merge it" });
        let far = json!({ "state": "waits", "pane": 2, "on": merge, "from_there": from_pc() });
        let pc = Work {
            projects: vec![shop],
            tasks: vec![task(7, 1, works(2))],
            ..Work::default()
        };
        let mac = Work {
            projects: vec![guest],
            tasks: vec![task(3, 0, far)],
            ..Work::default()
        };
        [owned('a', pc), owned('b', mac)]
    }

    #[test]
    fn a_helper_on_another_machine_stands_below_its_orchestrator() {
        let [pc, mac] = far_team();
        let open = Folded::default();
        // The person sits at the one or at the other.
        for pc_at in [At(0), At(1)] {
            let mac_at = At(1 - pc_at.0);
            let window = |pc: &Work, mac: &Work| {
                let mut machines = vec![machine("pc", pc.clone()), machine("mac", mac.clone())];
                machines.rotate_left(pc_at.0);
                machines
            };
            let machines = window(&pc, &mac);
            let head = ["v shop", "v shop @ pc"][pc_at.0];
            let lead = pc_at.on(PaneId(1));
            let build = mac_at.on(PaneId(2));
            let seen = [
                head,
                "- lead* [leads] (1 waits)",
                "├ prices (task 7)",
                "└ build Needs you (Merge it) @ mac",
                "- server",
                "- logs @ mac",
            ];
            assert_eq!(said_of(&machines, lead, &open), seen);

            // The keys go the same way.
            let blocks = blocks(&machines);
            let mut at = lead;
            let steps = [0; 5].map(|_| {
                let to = team::step(&machines, &blocks[0].members, Some(at), 1).unwrap();
                at = to.1.unwrap_or(to.0.machine.on(PaneId(to.0.id.0 / 10)));
                at
            });
            let on = |at: At, pane| at.on(PaneId(pane));
            let order = [
                on(pc_at, 2),
                build,
                on(pc_at, 3),
                on(mac_at, 1),
                on(pc_at, 1),
            ];
            assert_eq!(steps, order);
            let next = next_waiting(&machines, Some(lead), None).map(|(to, _)| to);
            let tab = mac_at.on(TabId(20));
            assert_eq!(next, Some(Waiting::Shown(tab, build)));
            assert_eq!(key(&machines, tab, Some(build)), agent_key(build));

            // Folded with the key in the helper.
            let team = team::of(&machines, build);
            assert_eq!(team, Some(pc_at.on(TabId(10))));
            let mut folded = Folded::default();
            folded.turn_here(blocks[0].head(), team);
            let shut = [
                head,
                "- lead* [leads] Needs you (2 agents, 1 waits)",
                "- server",
                "- logs @ mac",
            ];
            assert_eq!(said_of(&machines, build, &folded), shut);

            let mut machines = window(&pc, &mac);
            // Without the connection to the one or the other, nothing jumps. The keys go to what is there.
            let after = |machines: &[Machine], from| {
                let block = &super::blocks(machines)[0].members;
                team::step(machines, block, Some(from), 1).map(|(tab, _)| tab)
            };
            machines[pc_at.0].server = lost(&machines[pc_at.0]);
            let head_away = ["v shop ~", "v shop @ (crossed) pc ~"][pc_at.0];
            let away = [
                head_away,
                "- lead [leads] (1 waits) ~",
                "├ prices (task 7) ~",
                "└ build* Needs you (Merge it) @ mac",
                "- server ~",
                "- logs @ mac",
            ];
            assert_eq!(said_of(&machines, build, &open), away);
            assert_eq!(after(&machines, build), Some(mac_at.on(TabId(10))));
            assert_eq!(after(&machines, on(mac_at, 1)), Some(tab));
            let next = next_waiting(&machines, Some(on(mac_at, 1)), None).map(|(to, _)| to);
            assert_eq!(next, Some(Waiting::Shown(tab, build)));
            let mut machines = window(&pc, &mac);
            machines[mac_at.0].server = lost(&machines[mac_at.0]);
            let mut away = seen;
            away[3] = "└ build Needs you (Merge it) @ (crossed) mac ~";
            away[5] = "- logs @ (crossed) mac ~";
            assert_eq!(said_of(&machines, lead, &open), away);
            assert_eq!(after(&machines, on(pc_at, 2)), Some(pc_at.on(TabId(30))));
            assert_eq!(next_waiting(&machines, Some(lead), None), None);
            // Folded, its orchestrator does not look as if somebody worked.
            let mut busy = mac.clone();
            busy.tasks[0] = task(
                4,
                0,
                json!({ "state": "working", "pane": 2, "from_there": from_pc() }),
            );
            busy.statuses = vec![status(2, json!({ "state": "working" }))];
            let mut machines = window(&pc, &busy);
            let row = |machines: &[Machine]| said_of(machines, lead, &folded)[1].clone();
            assert_eq!(row(&machines), "- lead* [leads] Working (2 agents)");
            machines[mac_at.0].server = lost(&machines[mac_at.0]);
            assert_eq!(row(&machines), "- lead* [leads] (2 agents)");

            // The connection to each one goes and comes back: the order is the same all the time.
            let names = |machines: &[Machine]| {
                let rows = listed(machines, None, &open, true, 0).rows;
                rows.iter()
                    .map(|row| row.name.to_string())
                    .collect::<Vec<_>>()
            };
            let mut machines = window(&pc, &mac);
            let order = names(&machines);
            for at in [0, 1] {
                let there = lost(&machines[at]);
                let before = std::mem::replace(&mut machines[at].server, there);
                assert_eq!(names(&machines), order);
                machines[at].server = before;
                assert_eq!(names(&machines), order);
            }
            // The window never knew the machine of its orchestrator.
            machines[pc_at.0].server = Server::Connecting;
            assert_eq!(names(&machines), ["shop", "logs", "build"]);

            // The project of its orchestrator is gone: it stands where the guests stand.
            let mut gone = pc.clone();
            gone.projects.clear();
            let rows = said_of(&window(&gone, &mac), lead, &open);
            let alone = ["v shop @ pc, removed", "- logs @ mac", "- build @ mac"];
            assert_eq!(rows, alone);

            // It asks its orchestrator back, in a task with a lower number: that one stays the head.
            let mut asked = pc.clone();
            let from = json!({ "machine": "b".repeat(32), "host": "mac-host", "pane": 2 });
            let back = json!({ "state": "working", "pane": 1, "from_there": from });
            asked.tasks.insert(0, task(2, 0, back));
            assert_eq!(said_of(&window(&asked, &mac), lead, &open), seen);
        }
    }

    #[test]
    fn what_a_project_has_on_another_machine_stands_below_it() {
        let named = |id, name: &str, tabs: Vec<(u64, &str)>| {
            let tabs = tabs.into_iter().map(|(id, name)| {
                let mut tab = tab(id, &[id]);
                tab.name = Some(name.to_owned());
                tab
            });
            project(id, name, tabs.collect())
        };
        let mut guest = named(1, "shop", vec![(20, "tests")]);
        guest.owner = serde_json::from_value(json!({ "guest_of": {
            "machine": "a".repeat(32), "host": "mac-host", "project": { "id": 1, "name": "shop" }
        }}))
        .unwrap();
        let mine = |projects| Work {
            projects,
            ..Work::default()
        };
        let mac = owned('a', mine(vec![named(1, "shop", vec![(10, "lead")])]));
        let pc = owned(
            'b',
            mine(vec![guest.clone(), named(2, "site", vec![(30, "server")])]),
        );
        let mut machines = [machine("mac", mac.clone()), machine("pc", pc)];
        assert_eq!(
            places(&machines),
            ["shop", "lead", "tests @ pc", "site @ pc", "server"]
        );
        // The key folds the project of its owner, also in a tab of the guest.
        let block = |project| {
            let blocks = blocks(&machines).into_iter();
            blocks
                .map(|block| (block.has(project), block.head()))
                .find(|(has, _)| *has)
        };
        let shop = HERE.on(ProjectId(1));
        assert_eq!(block(At(1).on(ProjectId(1))), Some((true, shop)));
        // Folded, it says that its guest works, as long as anybody knows it.
        let mut folded = Folded::default();
        folded.turn(shop);
        let says = |machines: &[Machine]| listed(machines, None, &folded, true, 0).rows[0].status;
        let mut work = Work::clone(machines[1].server.last().unwrap());
        work.statuses = vec![status(20, json!({ "state": "working" }))];
        let mut both = [machine("mac", mac.clone()), machine("pc", work)];
        assert_eq!(says(&both), Some(ProgramStatus::Working));
        both[1].server = lost(&both[1]);
        assert_eq!(says(&both), None);
        // The person sits at the other machine: each guest still says where it is.
        machines.reverse();
        assert_eq!(
            places(&machines),
            ["site", "server", "shop @ mac", "lead", "tests @ pc"]
        );
        // The owner is not there, and then it is there without the project.
        let first = ["site", "server"];
        machines[1].server = Server::Connecting;
        let away = ["shop @ (crossed) mac-host", "tests @ pc"];
        assert_eq!(places(&machines), [first, away].concat());
        // This is one of the machines of the window, which was never there. It has a name there.
        machines[1].hosts.push("mac-host".to_owned());
        let away = ["shop @ (crossed) mac", "tests @ pc"];
        assert_eq!(places(&machines), [first, away].concat());
        machines[1] = machine("mac", owned('a', Work::default()));
        let removed = ["shop @ mac, removed", "tests @ pc"];
        assert_eq!(places(&machines), [first, removed].concat());
        // What was folded without its owner stays so when that comes.
        let mut folded = Folded::default();
        folded.turn(At(0).on(ProjectId(1)));
        machines[1] = machine("mac", mac.clone());
        let count = |folded: &Folded| listed(&machines, None, folded, true, 0).rows.len();
        assert_eq!(count(&folded), 3);
        let blocks = blocks(&machines);
        let shop = blocks.iter().find(|block| block.members.len() == 2);
        let turns = shop.unwrap().turns(&folded);
        folded.turn(turns);
        assert_eq!(count(&folded), 5);
        // With one machine alone, no name of a machine is anywhere.
        let alone = [machine("mac", mac)];
        assert_eq!(places(&alone), ["shop", "lead"]);
    }

    #[test]
    fn a_project_that_is_not_local_stands_once_and_its_rows_say_where_they_run() {
        let shop = |id, pane| {
            let mut shop = project(id, "shop", vec![tab(pane, &[pane])]);
            shop.place = kea_client::Place::Cloud { id: "a".into() };
            shop
        };
        let work = |projects| Work {
            projects,
            ..Work::default()
        };
        let mac = work(vec![project(1, "own", vec![]), shop(2, 10)]);
        let pc = work(vec![shop(1, 20), project(2, "own", vec![])]);
        let machines = [
            machine("mac", owned('a', mac)),
            machine("pc", owned('b', pc)),
        ];
        let seen = places(&machines);
        assert_eq!(seen.len(), 5, "{seen:?}");
        assert_eq!(
            [&*seen[0], &*seen[1], &*seen[4]],
            ["own", "shop", "own @ pc"]
        );
        assert!(
            seen[2].ends_with(" @ mac") && seen[3].ends_with(" @ pc"),
            "{seen:?}"
        );
        // The same task is in both, and has one row on its page: that of the first one that is connected.
        let with = |machine: char, number: u64, state: serde_json::Value| {
            let task = task(number, 10, state);
            let mut work =
                Work::clone(machines[usize::from(machine == 'b')].server.last().unwrap());
            work.tasks = vec![Task {
                project: ProjectId(if machine == 'a' { 2 } else { 1 }),
                ..task
            }];
            work
        };
        let mac = with('a', 5, json!({ "state": "next" }));
        let pc = with('b', 9, json!({ "state": "next" }));
        let mut both = [machine("mac", mac), machine("pc", pc)];
        let rows = |all: &[Machine]| {
            let groups = crate::tasks::groups(all, None);
            let own = groups.iter().flat_map(|(.., own)| own);
            own.map(|(id, _)| id.id).collect::<Vec<_>>()
        };
        assert_eq!(rows(&both), [5]);
        both[0].server = lost(&both[0]);
        assert_eq!(rows(&both), [9]);
        let [mac, _] = machines;
        assert!(places(&[mac]).iter().all(|row| !row.contains('@')));
    }

    #[test]
    fn a_helper_on_another_machine_stands_below_its_lead_in_one_project() {
        let [mut pc, mut mac] = far_team();
        for work in [&mut pc, &mut mac] {
            work.projects[0].place = kea_client::Place::Cloud { id: "a".into() };
            work.projects[0].owner = Owner::Here {};
        }
        // Each computer has both tasks, as its server writes them.
        let on_mac = json!({ "machine": "b".repeat(32), "host": "mac-host", "pane": 2 });
        let merge = json!({ "for": "person", "title": "Merge it" });
        let waits = json!({ "state": "waits", "pane": 2, "on": merge, "does_there": on_mac });
        pc.tasks.push(task(3, 1, waits));
        let on_pc = json!({ "machine": "a".repeat(32), "host": "pc-host", "pane": 2 });
        let works =
            json!({ "state": "working", "pane": 2, "does_there": on_pc, "from_there": from_pc() });
        mac.tasks.push(task(7, 0, works));
        for pc_at in [At(0), At(1)] {
            let mut machines = vec![machine("pc", pc.clone()), machine("mac", mac.clone())];
            machines.rotate_left(pc_at.0);
            // What this computer has comes first, also below the lead.
            let rows = match pc_at {
                HERE => [
                    "v shop",
                    "- lead* [leads] (1 waits) @ pc",
                    "├ prices (task 7) @ pc",
                    "└ build Needs you (Merge it) @ mac",
                    "- server @ pc",
                    "- logs @ mac",
                ],
                _ => [
                    "v shop",
                    "- logs @ mac",
                    "- lead* [leads] (1 waits) @ pc",
                    "├ build Needs you (Merge it) @ mac",
                    "└ prices (task 7) @ pc",
                    "- server @ pc",
                ],
            };
            let seen = said_of(&machines, pc_at.on(PaneId(1)), &Folded::default());
            assert_eq!(seen, rows);
        }
    }
}
