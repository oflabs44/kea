//! The sidebar: the machines, their projects and tabs, and how many panes are hidden. What it shows comes from
//! the state of each server. A machine that is not connected has only its own row, which says so: what was there
//! before can be wrong now. What is folded belongs to the window. Sizes and spaces are those of `docs/design/app.css`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::process::Command;

use kea_client::{
    Pane, PaneId, PaneStatus, ProgramStatus, ProjectId, Question, QuestionId, Tab, TabId,
};
use kea_term::Rgb;
use rune::text::measure;
use rune::{
    Current, Easing, El, Icon, LoopSpec, ScrollSpec, TextStyle, Tx, col, el, icon, memo, row,
    spacer, text,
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
#[cfg(target_os = "macos")]
static MAC: Icon = Icon::svg(
    "mac",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M3 3.25h10v5.5l-1.5 1.5H3zM1 12.75h14"/></svg>"#,
);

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
    machines: HashSet<At>,
    projects: HashSet<On<ProjectId>>,
    /// The tabs of orchestrators.
    teams: HashSet<On<TabId>>,
}

impl Folded {
    fn turn_machine(&mut self, machine: At) {
        if !self.machines.remove(&machine) {
            self.machines.insert(machine);
        }
    }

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

    /// With the key: the agents around the shown pane, or else the project.
    pub fn turn_here(&mut self, project: On<ProjectId>, team: Option<TabId>) {
        match team {
            Some(tab) if !self.projects.contains(&project) => {
                self.turn_team(project.machine.on(tab));
            }
            _ => self.turn(project),
        }
    }
}

/// A line under the machine.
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
    /// Of all panes in it. An open project has none, as above.
    pub files: Files,
    /// Quiet, beside the name: what an agent does, or what one sees of the agents of an orchestrator.
    pub beside: Option<String>,
    /// What stands there when that has no room.
    pub short: Option<String>,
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

/// Those who work for a pane of a tab.
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Team {
    None,
    Open,
    Folded,
}

/// What is on one machine. `focus`: the pane that has the keys.
fn rows<'a>(
    machine: At,
    work: &'a Work,
    focus: Option<On<PaneId>>,
    folded: &Folded,
) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    if folded.machines.contains(&machine) {
        return rows;
    }
    let teams = Teams::new(work);
    let has_focus = |pane: &Pane| Some(machine.on(pane.id)) == focus;
    for project in &work.projects {
        let name = Cow::from(&project.name);
        let id = machine.on(project.id);
        let hidden = || project.hidden.iter().map(|hidden| &hidden.pane);
        if folded.projects.contains(&id) {
            let all: Vec<_> = project
                .tabs
                .iter()
                .flat_map(shown)
                .chain(hidden())
                .collect();
            rows.push(Row {
                is_current: all.iter().any(|pane| has_focus(pane)),
                status: urgent(&teams, &all),
                files: files(&all),
                ..Row::new(Is::Folded(id), name)
            });
            continue;
        }
        rows.push(Row::new(Is::Open(id), name));
        for group in teams.groups(project) {
            let tab = machine.on(group.tab.id);
            let team = match group.agents[..] {
                [] => Team::None,
                _ if folded.teams.contains(&tab) => Team::Folded,
                _ => Team::Open,
            };
            let agents: Vec<_> = group.agents.iter().map(|agent| agent.pane).collect();
            let waits = agents.iter().filter_map(|pane| teams.status(pane.id));
            let waits = waits.filter(|status| matches!(status, ProgramStatus::Blocked { .. }));
            let waits = match waits.count() {
                0 => None,
                1 => Some("1 waits".to_owned()),
                count => Some(format!("{count} wait")),
            };
            let (beside, short) = match (team, waits) {
                // Its orchestrator is in another project, or hidden.
                (Team::None, _) => {
                    let lead = group.panes.iter().find_map(|pane| teams.lead(pane.id));
                    (lead.map(|lead| format!("for {lead}")), None)
                }
                (Team::Open, waits) => (waits, None),
                (Team::Folded, waits) => {
                    let count = agents.len();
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
            if team == Team::Folded {
                panes.extend(&agents);
            }
            let (_, goes) = group.goes();
            rows.push(Row {
                sign: Some(sign),
                is_current: panes.iter().any(|pane| has_focus(pane)),
                status: urgent(&teams, &panes),
                files: files(&panes),
                beside,
                short,
                ..Row::new(Is::Tab(tab, goes.map(|pane| machine.on(pane)), team), name)
            });
            if team == Team::Folded {
                continue;
            }
            let last = group.agents.len().saturating_sub(1);
            rows.extend(group.agents.iter().enumerate().map(|(nth, agent)| {
                let (pane, is_last) = (agent.pane, nth == last);
                let at = agent.place(machine);
                let reported = most(work, &[pane]).map(|agent| &agent.reported);
                Row {
                    sign: Some(Sign::of(&pane.content, reported)),
                    is_current: has_focus(pane),
                    status: teams.status(pane.id),
                    files: files(&[pane]),
                    beside: teams.says(pane.id).map(str::to_owned),
                    ..Row::new(Is::Agent { at, is_last }, teams.name(*agent).into())
                }
            }));
        }
        if !project.hidden.is_empty() {
            // One that has a row below its orchestrator says its state there.
            let is_here = |pane: &&Pane| !teams.is_below(project, pane.id);
            let rest: Vec<_> = hidden().filter(is_here).collect();
            let name = format!("{} hidden", project.hidden.len());
            rows.push(Row {
                status: urgent(&teams, &rest),
                files: files(&rest),
                ..Row::new(Is::Hidden(id), name.into())
            });
        }
    }
    rows
}

impl<'a> Row<'a> {
    fn new(is: Is, name: Cow<'a, str>) -> Row<'a> {
        Row {
            is,
            name,
            sign: None,
            is_current: false,
            status: None,
            files: Files::None,
            beside: None,
            short: None,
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

fn urgent(teams: &Teams, panes: &[&Pane]) -> Option<ProgramStatus> {
    let all = panes.iter().filter_map(|pane| teams.status(pane.id));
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
    for (at, _, work) in works(machines) {
        let teams = Teams::new(work);
        let waits = |pane: PaneId| {
            let status = teams.status(pane);
            matches!(status, Some(ProgramStatus::Blocked { .. }))
        };
        let mut add = |pane: PaneId, to| all.push((at.on(pane), to, waits(pane)));
        for project in &work.projects {
            for group in teams.groups(project) {
                let tab = at.on(group.tab.id);
                for pane in &group.panes {
                    add(pane.id, Waiting::Shown(tab, at.on(pane.id)));
                }
                for agent in &group.agents {
                    add(agent.pane.id, agent.place(at));
                }
            }
            let hidden = project.hidden.iter().map(|hidden| hidden.pane.id);
            for pane in hidden.filter(|pane| !teams.is_below(project, *pane)) {
                add(pane, Waiting::Hidden(at.on(pane)));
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

/// A machine and what is on it.
pub struct Section<'a> {
    at: At,
    name: &'a str,
    is_open: bool,
    /// What is wrong with its connection, in two words, and the whole reason.
    trouble: Option<(&'static str, Option<String>)>,
    /// None while nobody knows what is there.
    rows: Vec<Row<'a>>,
    /// The machine is not connected, and the rows are as they were last: so nothing jumps.
    is_old: bool,
}

/// `focus`: the pane that has the keys. `is_slow`: one that still connects says so. `time`: as
/// [`crate::footer::time`].
pub fn sections<'a>(
    machines: &'a [Machine],
    focus: Option<On<PaneId>>,
    folded: &Folded,
    is_slow: bool,
    time: u64,
) -> Vec<Section<'a>> {
    let machines = machines.iter().enumerate().map(|(at, machine)| {
        let (at, server) = (At(at), &machine.server);
        let work = server.last();
        let trouble = server.trouble();
        Section {
            at,
            name: &machine.name,
            is_open: !folded.machines.contains(&at),
            trouble: trouble
                .filter(|_| is_slow || *server != Server::Connecting)
                .map(|trouble| (trouble, server.reason(time))),
            rows: work.map_or(Vec::new(), |work| rows(at, work, focus, folded)),
            is_old: server.now().is_none(),
        }
    });
    machines.collect()
}

/// What it draws, apart from the theme.
pub struct Sidebar<'a> {
    pub sections: Vec<Section<'a>>,
    /// The page that shows. The rows of all pages are always there.
    pub page: Option<Which>,
    /// So many tasks wait for the person.
    pub needs_you: usize,
    /// The window has no bar of the system: its buttons are here, and one can drag it here.
    pub has_top: bool,
    /// The room that it has.
    pub height: f32,
    pub shimmer: Shimmer,
}

impl Sidebar<'_> {
    /// It is built again only when it changes, so that it costs a key nothing.
    pub fn view(&self, theme: &Theme) -> El {
        let sections = self.sections.iter().map(|section| {
            let rows = section.rows.iter().map(|row| {
                let status = row.status.map(word);
                (
                    row.is,
                    &row.name,
                    row.sign,
                    row.is_current,
                    status,
                    row.files,
                    &row.beside,
                )
            });
            let rows: Vec<_> = rows.collect();
            let is_old = section.is_old;
            (
                section.name,
                section.is_open,
                &section.trouble,
                rows,
                is_old,
            )
        });
        let sections: Vec<_> = sections.collect();
        let TextStyle { size, family, .. } = theme.font;
        let version = (
            sections,
            (self.page, self.needs_you),
            (size.to_bits(), family),
            &theme.colours,
            self.has_top,
            self.spare().to_bits(),
            // Not the time in it: a band that moves goes on by itself.
            std::mem::discriminant(&self.shimmer),
        );
        memo("sidebar", version, || self.build(theme))
    }

    fn build(&self, theme: &Theme) -> El {
        let line = rgb(theme.line);
        // Its line is level with the one under the titles of the panes.
        let top = el()
            .w_full()
            .h(TITLE)
            .border_sides([0.0, 0.0, LINE, 0.0], line);
        let top = match self.has_top {
            true => top.window_drag(),
            // Without buttons, the first machine takes their place.
            false => {
                let first = self.sections.first();
                top.children(first.map(|first| first.machine(theme).h(TITLE - LINE)))
            }
        };
        let spare = self.spare();
        // A few points between the last line and the pages would look like a mistake. So the pages take them.
        let is_full = (0.0..END).contains(&spare);
        let last = self.shown().last().map(|last| last.at);
        let sections = self.shown().map(|section| {
            // The line of the pages is there already.
            let end = if is_full && last == Some(section.at) {
                0.0
            } else {
                LINE
            };
            let machine = self.has_own_row(section);
            let machine = machine.then(|| section.machine(theme).h(ROW));
            let is_first = machine.is_none();
            col()
                .w_full()
                .pt(if is_first { 0.0 } else { ABOVE })
                .pb(end)
                .border_sides([0.0, 0.0, end, 0.0], line)
                .children(machine)
                .child(
                    col()
                        .w_full()
                        .opacity(if section.is_old { 0.5 } else { 1.0 })
                        .children(section.lines(is_first, theme, self.shimmer)),
                )
        });
        let rest = col().w_full().grow(1.0).min_h(0.0).key("projects");
        let rest = rest.children(sections);
        // With an area that scrolls, Rune draws the whole window again for each key.
        let rest = match spare >= 0.0 {
            true => rest,
            false => rest.child(el().h(END)).scroll(ScrollSpec::default()),
        };
        let more = if is_full { spare + LINE } else { 0.0 };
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

    /// The first machine can be at the top.
    fn has_own_row(&self, section: &Section) -> bool {
        self.has_top || section.at != HERE
    }

    /// Without the empty ones: else there would be a line under nothing.
    fn shown(&self) -> impl Iterator<Item = &Section<'_>> {
        let is_shown = |section: &&Section| self.has_own_row(section) || !section.rows.is_empty();
        self.sections.iter().filter(is_shown)
    }

    /// What all rows leave of the height. Below 0, they scroll.
    fn spare(&self) -> f32 {
        let sections = self.shown().map(|section| {
            let machine = match self.has_own_row(section) {
                true => ROW,
                false => 0.0,
            };
            let rows = section.divided().map(|(is_divided, _)| match is_divided {
                true => LINE + ABOVE + ROW,
                false => ROW,
            });
            ABOVE + machine + rows.sum::<f32>() + LINE
        });
        let pages = LINE + PAGES.len() as f32 * ROW;
        self.height - (TITLE + sections.sum::<f32>() + pages)
    }
}

impl Section<'_> {
    fn machine(&self, theme: &Theme) -> El {
        let (at, is_open) = (self.at, self.is_open);
        let sign = match at {
            #[cfg(target_os = "macos")]
            HERE => &MAC,
            _ => &MACHINE,
        };
        let is_there = self.trouble.is_none() || !self.rows.is_empty();
        let color = if is_there { theme.ink } else { theme.quiet };
        let line = row().key(format!("machine-{}", at.0));
        let (line, end) = match &self.trouble {
            Some((trouble, reason)) => {
                let label = format!("{}, {trouble}", self.name);
                let trouble = text(*trouble).font(theme.font).color(rgb(theme.quiet));
                let reason = reason.clone().unwrap_or_default();
                (line.label(label).help(reason), trouble)
            }
            // Under the mouse, or when there is more to see.
            None => (
                line.label(self.name),
                chevron(is_open, theme)
                    .group_color(rgb(theme.ink))
                    .group_opacity(if is_open { 0.0 } else { 1.0 }, 1.0),
            ),
        };
        line.expanded(is_open)
            .w_full()
            .items_center()
            .gap(STEP)
            .pl(EDGE)
            // The chevron ends there, and not its box.
            .pr(EDGE - 4.0)
            .hover_group()
            .press_on_down()
            .on_press(move |s: &mut Window| s.folded.turn_machine(at))
            .child(icon(sign, 16.0).color(rgb(color)))
            .child(named(self.name, theme.strong, color))
            .child(spacer())
            .child(end)
    }

    /// Each row, and whether the quiet line between two projects is before it.
    fn divided(&self) -> impl Iterator<Item = (bool, &Row<'_>)> {
        let before = self.rows.iter().map(|row| Some(row.is));
        let before = std::iter::once(None).chain(before);
        self.rows.iter().zip(before).map(|(row, before)| {
            let is_project = matches!(row.is, Is::Open(_) | Is::Folded(_));
            (is_project && before.is_some(), row)
        })
    }

    /// `is_first`: nothing but the line is above them.
    fn lines(&self, is_first: bool, theme: &Theme, shimmer: Shimmer) -> Vec<El> {
        let mut lines = Vec::new();
        for (nth, (is_divided, row)) in self.divided().enumerate() {
            let line = || el().w_full().h(LINE).fill(rgb(theme.line).alpha(0.55));
            lines.extend(is_divided.then(line));
            let follows_line = is_divided || (nth == 0 && is_first);
            lines.push(row.view(if follows_line { ABOVE } else { 0.0 }, theme, shimmer));
        }
        lines
    }
}

/// The page belongs to the window, so it is in no project.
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
    /// `above`: more room, inside of it. Only a project follows a line.
    fn view(&self, above: f32, theme: &Theme, shimmer: Shimmer) -> El {
        let mut label = self.name.to_string();
        for more in [self.status.map(word), self.beside.as_deref()] {
            label.extend(more.map(|more| format!(", {more}")));
        }
        let line = row()
            .label(label + self.files.word())
            .w_full()
            .h(above + ROW)
            .pt(above)
            .items_center()
            .hover_group()
            .press_on_down();
        let line = match self.is_current {
            true => line.fill(rgb(theme.selected)),
            false => line,
        };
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
                let branch = (team == Team::Open)
                    .then(|| branch(theme, (BRANCH, BELOW), (LINE, ROW - BELOW)));
                self.active(line, theme)
                    .key(tab_key(id))
                    .pl(TAB)
                    .gap(GAP)
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.click(id, pane, tx))
                    .children(branch)
                    .children(self.sign(theme))
                    .children(turn)
            }
            Is::Agent { at, is_last } => {
                let end = if is_last { MIDDLE + LINE } else { ROW };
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
                line.child(branch(theme, (BRANCH, 0.0), (LINE, end)))
                    .child(branch(theme, (AGENT - ACROSS, MIDDLE), (ACROSS, LINE)))
                    .children(self.sign(theme))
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
        line.pr(EDGE)
            .child(
                name.child(written)
                    .children(self.files.view(theme))
                    .children(beside),
            )
            .children(dot)
    }

    fn sign(&self, theme: &Theme) -> Option<El> {
        self.sign
            .map(|sign| sign.view(self.status, self.is_current, theme))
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
        let (before, font, color) = match self.is {
            Is::Agent { .. } if self.is_current => (AGENT + BOX + GAP, theme.medium, theme.ink),
            Is::Agent { .. } => (AGENT + BOX + GAP, theme.font, theme.ink),
            Is::Tab(..) if self.is_current => (TAB + BOX + GAP, theme.medium, theme.ink),
            Is::Tab(..) => (TAB + BOX + GAP, theme.font, theme.ink),
            Is::Hidden(_) => (TAB + BOX + GAP, theme.font, theme.quiet),
            Is::Open(_) | Is::Folded(_) if self.is_current => (PROJECT, theme.font, theme.ink),
            Is::Open(_) | Is::Folded(_) => (PROJECT, theme.font, theme.quiet),
        };
        let room = WIDTH - LINE - before - EDGE - self.files.width();
        let rest = room - measure(&self.name, &[], font, None).0.ceil();
        let name = match self.status {
            Some(ProgramStatus::Working) => shimmer.over(&self.name, font, theme.ink, room),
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
    let work = machines[tab.machine.0].server.last();
    let has_row = |pane: &On<PaneId>| work.is_some_and(|work| team::has_row(work, pane.id));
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
        let rows = rows(HERE, work, Some(HERE.on(PaneId(focus))), folded).into_iter();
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
            format!("{is} {}{current}{state}{beside}", row.name)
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
        folded.turn_machine(HERE);
        assert_eq!(said(&work, 6, &folded), [""; 0]);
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
        let team = team::of(&work, &work.projects[0], PaneId(4));
        assert_eq!(team, Some(TabId(10)));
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
        let step = |from, by| {
            let to = team::step(&work, &work.projects[0], Some(PaneId(from)), by);
            to.map(|(tab, pane)| (tab.0, pane.map(|pane| pane.0)))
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
        let machines = [machine("mac", work.clone())];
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
            let sections = sections(machines, focus, &folded, false, 1130);
            let said = sections.into_iter().map(|section| {
                let rows = section.rows.iter().map(|row| (row.is, row.is_current));
                (rows.collect::<Vec<_>>(), section.trouble, section.is_old)
            });
            said.collect::<Vec<_>>()
        };
        let here = vec![
            (Is::Open(HERE.on(ProjectId(1))), false),
            (Is::Tab(HERE.on(TabId(10)), None, Team::None), true),
        ];
        let there = vec![(Is::Folded(At(1).on(ProjectId(1))), false)];
        let before = [(here.clone(), None, false), (there.clone(), None, false)];
        assert_eq!(said(&machines), before);
        machines[1].server = lost(&machines[1]);
        let said = said(&machines);
        assert_eq!(said[0], (here, None, false));
        let (rows, Some((trouble, Some(reason))), true) = &said[1] else {
            panic!("{said:?}")
        };
        // So that nothing jumps.
        assert_eq!(*rows, there);
        assert_eq!(*trouble, "Not connected");
        assert!(
            reason.contains("2 min") && reason.contains("no route"),
            "{reason}"
        );
    }
}
