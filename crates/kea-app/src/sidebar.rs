//! The sidebar: the machines, their projects and tabs, and how many panes are hidden. What it shows comes from
//! the state of each server. A machine that is not connected has only its own row, which says so: what was there
//! before can be wrong now. What is folded belongs to the window. Sizes and spaces are those of `docs/design/app.css`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::process::Command;

use kea_client::{
    HiddenPane, Layout, PaneId, PaneStatus, ProgramStatus, ProjectId, Question, QuestionId, Tab,
    TabId,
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
use crate::layout::{self, LINE, Rect, TITLE, has, place};
use crate::link::{Server, Work};
use crate::machine::{At, HERE, Machine, On, works};
use crate::order::Did;
use crate::page;
use crate::panel::{Choice, Lists};
use crate::theme::Theme;
use crate::window::Window;

/// With the line at its right edge.
pub const WIDTH: f32 = 240.0;
const MACHINE_ROW: f32 = 30.0;
/// The room above the rows of a machine. The last one touches the line, so that its ground does too when it is chosen.
const ABOVE: f32 = 6.0;
/// Below everything, for a sidebar that scrolls.
const END: f32 = 16.0;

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

/// Left of the name of a tab: the space, its sign, and the space after it.
const TAB: f32 = 33.0;
const SIGN: f32 = 20.0;
const GAP: f32 = 8.0;
/// Left of the name of a project: the space, its chevron, and the space after it.
const PROJECT: f32 = 14.0 + 16.0 + 5.0;
/// The space at the right end of a row.
const AFTER: f32 = 14.0;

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
}

#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Is {
    Open(On<ProjectId>),
    Folded(On<ProjectId>),
    Tab(On<TabId>),
    /// How many panes of the project no tab shows. What runs in them goes on.
    Hidden(On<ProjectId>),
}

/// What is on one machine. `shown`: the tab in the window.
fn rows<'a>(
    machine: At,
    work: &'a Work,
    shown: Option<On<TabId>>,
    folded: &Folded,
) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    if folded.machines.contains(&machine) {
        return rows;
    }
    for project in &work.projects {
        let name = Cow::from(&project.name);
        let id = machine.on(project.id);
        if folded.projects.contains(&id) {
            rows.push(Row {
                is: Is::Folded(id),
                name,
                sign: None,
                is_current: project
                    .tabs
                    .iter()
                    .any(|tab| Some(machine.on(tab.id)) == shown),
                status: most(
                    work,
                    project.tabs.iter().map(|tab| &tab.layout),
                    &project.hidden,
                )
                .map(|agent| agent.reported.status),
                files: files(project.tabs.iter().map(|tab| &tab.layout), &project.hidden),
            });
            continue;
        }
        rows.push(Row {
            is: Is::Open(id),
            name,
            sign: None,
            is_current: false,
            status: None,
            files: Files::None,
        });
        rows.extend(project.tabs.iter().map(|tab| {
            let agent = most(work, [&tab.layout], &[]);
            Row {
                is: Is::Tab(machine.on(tab.id)),
                name: self::name(tab, agent),
                sign: active(tab)
                    .map(|pane| Sign::of(&pane.content, agent.map(|agent| &agent.reported))),
                is_current: Some(machine.on(tab.id)) == shown,
                status: agent.map(|agent| agent.reported.status),
                files: files([&tab.layout], &[]),
            }
        }));
        if !project.hidden.is_empty() {
            let agent = most(work, [], &project.hidden);
            rows.push(Row {
                is: Is::Hidden(id),
                name: format!("{} hidden", project.hidden.len()).into(),
                sign: None,
                is_current: false,
                status: agent.map(|agent| agent.reported.status),
                files: files([], &project.hidden),
            });
        }
    }
    rows
}

fn files<'a>(tabs: impl IntoIterator<Item = &'a Layout>, hidden: &'a [HiddenPane]) -> Files {
    let tabs = tabs
        .into_iter()
        .flat_map(|layout| place(layout, Rect::default()).panes);
    let hidden = hidden.iter().map(|hidden| &hidden.pane);
    Files::of(
        tabs.map(|(pane, _)| pane)
            .chain(hidden)
            .map(|pane| &pane.content),
    )
}

/// Its own name, or that of the pane with this agent, or what runs in it.
pub fn name<'a>(tab: &'a Tab, agent: Option<&'a PaneStatus>) -> Cow<'a, str> {
    let app = agent.and_then(|agent| agent.reported.app.as_deref());
    let app = app.map(agent::name);
    let panes = place(&tab.layout, Rect::default()).panes;
    let of_agent = panes
        .iter()
        .find(|(pane, _)| agent.is_some_and(|agent| agent.pane == pane.id));
    let of_agent = of_agent.and_then(|(pane, _)| Some(pane.name.as_ref()?.as_str()));
    if let Some(name) = tab.name.as_deref().or(of_agent).or(app) {
        return name.into();
    }
    active(tab).map_or(Cow::default(), |pane| agent::title(pane, None).into())
}

/// The pane that has the keys in this tab.
fn active(tab: &Tab) -> Option<&kea_client::Pane> {
    let focus = tab.focus.unwrap_or_else(|| layout::first(&tab.layout));
    let panes = place(&tab.layout, Rect::default()).panes;
    let pane = panes.iter().find(|(pane, _)| pane.id == focus);
    pane.map(|(pane, _)| *pane)
}

/// The agent in these tabs and hidden panes that matters most to a person.
pub fn most<'a, 'b>(
    work: &'a Work,
    tabs: impl IntoIterator<Item = &'b Layout> + Clone,
    hidden: &[HiddenPane],
) -> Option<&'a PaneStatus> {
    let agents = work.statuses.iter().filter(|agent| {
        let mut tabs = tabs.clone().into_iter();
        tabs.any(|tab| has(tab, agent.pane)) || hidden.iter().any(|h| h.pane.id == agent.pane)
    });
    agents.min_by_key(|agent| match agent.reported.status {
        ProgramStatus::Blocked { .. } => 0,
        ProgramStatus::Error => 1,
        ProgramStatus::Working => 2,
        ProgramStatus::Done => 3,
        ProgramStatus::Idle => 4,
    })
}

/// The place of a pane, such as one whose agent waits for the person.
#[derive(Debug, Clone, Copy, PartialEq)]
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
    let works: Vec<_> = works(machines).collect();
    let projects = works
        .iter()
        .flat_map(|(at, _, work)| work.projects.iter().map(|p| (*at, p)));
    for (at, project) in projects {
        for tab in &project.tabs {
            let panes = place(&tab.layout, Rect::default()).panes.into_iter();
            all.extend(panes.map(|(pane, _)| {
                let pane = at.on(pane.id);
                (pane, Waiting::Shown(at.on(tab.id), pane))
            }));
        }
        let hidden = project.hidden.iter().map(|hidden| at.on(hidden.pane.id));
        all.extend(hidden.map(|pane| (pane, Waiting::Hidden(pane))));
    }
    let start = all.iter().position(|(pane, _)| Some(*pane) == after);
    all.rotate_left(start.map_or(0, |at| at + 1));
    let waits = |pane: On<PaneId>| {
        let work = works.iter().find(|(at, ..)| *at == pane.machine);
        let mut agents = work.into_iter().flat_map(|(.., work)| &work.statuses);
        agents.any(|agent| {
            agent.pane == pane.id && matches!(agent.reported.status, ProgramStatus::Blocked { .. })
        })
    };
    let own = after.and_then(|pane| question(machines, pane));
    let own = own.map(|asked| asked.machine.on(asked.id.id));
    if own.is_some() && own != left {
        // Where the person is already.
        all.rotate_right(1);
    }
    let (pane, to) = all.into_iter().find(|(pane, _)| waits(*pane))?;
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

/// `shown`: the tab in the window. `is_slow`: one that still connects says so. `time`: as
/// [`crate::footer::time`].
pub fn sections<'a>(
    machines: &'a [Machine],
    shown: Option<On<TabId>>,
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
            rows: work.map_or(Vec::new(), |work| rows(at, work, shown, folded)),
            is_old: server.now().is_none(),
        }
    });
    machines.collect()
}

/// What it draws, apart from the theme.
pub struct Sidebar<'a> {
    pub sections: Vec<Section<'a>>,
    /// Whether the window shows the page with the settings. `None`: it is not open.
    pub page: Option<bool>,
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
            self.page,
            (size.to_bits(), family),
            &theme.colours,
            self.has_top,
            self.fits(),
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
        let sections = self.sections.iter().filter(|section| {
            // Else there would be a line under nothing.
            self.has_own_row(section) || !section.rows.is_empty()
        });
        let sections = sections.map(|section| {
            let machine = self.has_own_row(section);
            let machine = machine.then(|| section.machine(theme).h(MACHINE_ROW));
            col()
                .w_full()
                .pt(ABOVE)
                .pb(LINE)
                .border_sides([0.0, 0.0, LINE, 0.0], line)
                .children(machine)
                .child(
                    col()
                        .w_full()
                        .opacity(if section.is_old { 0.5 } else { 1.0 })
                        .children(section.lines(theme, self.shimmer)),
                )
        });
        let rest = col().w_full().grow(1.0).min_h(0.0).key("projects");
        // With an area that scrolls, Rune draws the whole window again for each key.
        let rest = match self.fits() {
            true => rest,
            false => rest.scroll(ScrollSpec::default()),
        };
        let page = self.page.map(|is_shown| page_row(is_shown, theme));
        let rest = rest.children(sections).children(page).child(el().h(END));
        col()
            .w(WIDTH)
            .h_full()
            .role("navigation")
            .label("Projects")
            .border_sides([0.0, LINE, 0.0, 0.0], line)
            .pr(LINE)
            .child(top)
            .child(rest)
    }

    /// The first machine can be at the top.
    fn has_own_row(&self, section: &Section) -> bool {
        self.has_top || section.at != HERE
    }

    /// Whether all rows have a place in the window.
    fn fits(&self) -> bool {
        let sections = self.sections.iter().map(|section| {
            let machine = match self.has_own_row(section) {
                true => MACHINE_ROW,
                false => 0.0,
            };
            let rows = section.spaced().map(|(space, row)| {
                let space = space.map_or(0.0, |(above, below)| above + LINE + below);
                space + row.is.height()
            });
            ABOVE + machine + rows.sum::<f32>() + LINE
        });
        let page = self.page.map_or(0.0, |_| Is::TAB + LINE);
        TITLE + sections.sum::<f32>() + page <= self.height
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
            .gap(9.0)
            .pl(14.0)
            .pr(12.0)
            .hover_group()
            .press_on_down()
            .on_press(move |s: &mut Window| s.folded.turn_machine(at))
            .child(icon(sign, 16.0).color(rgb(color)))
            .child(named(self.name, theme.strong, color))
            .child(spacer())
            .child(end)
    }

    /// Each row, and the space above and below the quiet line before it: one is between two projects.
    fn spaced(&self) -> impl Iterator<Item = (Option<(f32, f32)>, &Row<'_>)> {
        let before = self.rows.iter().map(|row| Some(row.is));
        let before = std::iter::once(None).chain(before);
        self.rows.iter().zip(before).map(|(row, before)| {
            let space = match (before, row.is) {
                (None, _) | (_, Is::Tab(_) | Is::Hidden(_)) => None,
                (Some(Is::Tab(_) | Is::Hidden(_)), _) => Some((0.0, 6.0)),
                (Some(Is::Open(_) | Is::Folded(_)), _) => Some((5.0, 5.0)),
            };
            (space, row)
        })
    }

    fn lines(&self, theme: &Theme, shimmer: Shimmer) -> Vec<El> {
        let mut lines = Vec::new();
        for (space, row) in self.spaced() {
            lines.extend(space.map(|(above, below)| {
                let line = el().w_full().h(LINE).fill(rgb(theme.line).alpha(0.55));
                line.mt(above).mb(below)
            }));
            lines.push(row.view(theme, shimmer));
        }
        lines
    }
}

/// The page belongs to the window, so it is in no project.
fn page_row(is_shown: bool, theme: &Theme) -> El {
    let line = row()
        .key("page")
        .label(page::NAME)
        .w_full()
        .h(Is::TAB)
        .pl(TAB)
        .gap(GAP)
        .items_center()
        .hover_group()
        .press_on_down()
        .on_press(|s: &mut Window, tx: &mut Tx| {
            s.does(Did::Chose(Choice::Act(Action::Settings)), tx)
        });
    let (line, font, color) = match is_shown {
        true => (line.fill(rgb(theme.selected)), theme.medium, theme.ink),
        false => (line, theme.font, theme.quiet),
    };
    let name = named(page::NAME, font, theme.ink);
    let line = line.child(sign_of_page(color)).child(name);
    let part = col().w_full().pb(LINE).child(line);
    part.border_sides([0.0, 0.0, LINE, 0.0], rgb(theme.line))
}

/// As wide as the sign of a tab.
pub fn sign_of_page(color: Rgb) -> El {
    let sign = icon(&page::SIGN, 16.0).color(rgb(color));
    el().size(SIGN, SIGN).center().child(sign)
}

impl Is {
    const TAB: f32 = 30.0;

    fn height(self) -> f32 {
        match self {
            Is::Open(_) | Is::Folded(_) => 28.0,
            Is::Tab(_) | Is::Hidden(_) => Is::TAB,
        }
    }
}

impl Row<'_> {
    fn view(&self, theme: &Theme, shimmer: Shimmer) -> El {
        let label = match self.status {
            Some(status) => format!("{}, {}", self.name, word(status)),
            None => self.name.to_string(),
        };
        let line = row()
            .label(label + self.files.word())
            .w_full()
            .h(self.is.height())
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
                    .pl(14.0)
                    .gap(5.0)
                    .on_press(move |s: &mut Window| s.folded.turn(id))
                    .child(chevron(is_open, theme))
            }
            Is::Tab(id) => {
                let line = match self.is_current {
                    true => line.current(Current::Page),
                    false => line.hover_fill(rgb(theme.selected).alpha(0.5)),
                };
                line.key(tab_key(id))
                    .pl(TAB)
                    .gap(GAP)
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.click(id, None, tx))
                    .children(
                        self.sign
                            .map(|sign| sign.view(self.status, self.is_current, theme)),
                    )
            }
            Is::Hidden(id) => line
                .key(format!("hidden-{}-{}", id.machine.0, id.id.0))
                .pl(TAB + SIGN + GAP)
                .hover_fill(rgb(theme.selected).alpha(0.5))
                .on_press(move |s: &mut Window| s.find(Lists::Hidden(id))),
        };
        let dot = self.status.and_then(|status| agent::dot(status, theme));
        // Without the gap of the row between them.
        let name = row().grow(1.0).min_w(0.0).items_center();
        let name = name.child(self.name(theme, shimmer));
        line.pr(AFTER)
            .child(name.children(self.files.view(theme)))
            .children(dot)
    }

    fn name(&self, theme: &Theme, shimmer: Shimmer) -> El {
        let (before, font, color) = match self.is {
            Is::Tab(_) if self.is_current => (TAB + SIGN + GAP, theme.medium, theme.ink),
            Is::Tab(_) => (TAB + SIGN + GAP, theme.font, theme.ink),
            Is::Hidden(_) => (TAB + SIGN + GAP, theme.font, theme.quiet),
            Is::Open(_) | Is::Folded(_) if self.is_current => (PROJECT, theme.font, theme.ink),
            Is::Open(_) | Is::Folded(_) => (PROJECT, theme.font, theme.quiet),
        };
        if self.status == Some(ProgramStatus::Working) {
            let room = WIDTH - LINE - before - AFTER - self.files.width();
            return shimmer.over(&self.name, font, theme.ink, room);
        }
        named(&self.name, font, color).group_color(rgb(theme.ink))
    }
}

/// Of the row of a tab.
pub fn tab_key(tab: On<TabId>) -> String {
    format!("tab-{}-{}", tab.machine.0, tab.id.0)
}

fn named(name: &str, font: TextStyle, color: Rgb) -> El {
    let name = text(name.to_owned()).font(font).color(rgb(color));
    name.min_w(0.0).truncate()
}

fn chevron(is_open: bool, theme: &Theme) -> El {
    let sign = if is_open { &OPEN } else { &FOLDED };
    icon(sign, 16.0).color(rgb(theme.quiet))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::tests::{hidden, machine, project, tab};
    use serde_json::json;

    fn status(pane: u64, status: serde_json::Value) -> PaneStatus {
        let mut status = status;
        status["pane"] = json!(PaneId(pane));
        serde_json::from_value(status).unwrap()
    }

    /// The rows as short texts: what it is, its name, `*` when it is the current one, and its state.
    fn said(work: &Work, shown: u64, folded: &Folded) -> Vec<String> {
        let rows = rows(HERE, work, Some(HERE.on(TabId(shown))), folded).into_iter();
        let said = rows.map(|row| {
            let is = match row.is {
                Is::Open(_) => "v",
                Is::Folded(_) => ">",
                Is::Tab(_) => "-",
                Is::Hidden(_) => "+",
            };
            let current = if row.is_current { "*" } else { "" };
            let state = row.status.map_or("", word);
            format!("{is} {}{current} {state}", row.name)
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
        assert_eq!(said(&work, 11, &folded), [&open[..], &others].concat());
        folded.turn(HERE.on(ProjectId(1)));
        let shut = ["> shop* Asks permission"];
        assert_eq!(said(&work, 11, &folded), [&shut[..], &others].concat());
        // The person answered.
        work.statuses.remove(1);
        assert_eq!(said(&work, 20, &folded)[0], "> shop Failed");
        // It needs the person, and no tab shows it.
        work.statuses.push(status(8, json!({ "state": "blocked" })));
        assert_eq!(said(&work, 20, &folded)[0], "> shop Needs you");
        folded.turn(HERE.on(ProjectId(1)));
        assert_eq!(said(&work, 20, &folded)[1], "- Checkout Failed");
        assert_eq!(said(&work, 20, &folded)[4], "+ 2 hidden Needs you");
        folded.turn_machine(HERE);
        assert_eq!(said(&work, 20, &folded), [""; 0]);
    }

    #[test]
    fn the_next_waiting_agent_goes_down_the_sidebar_and_round_again() {
        let mut shop = project(1, "shop", vec![tab(10, &[1, 2]), tab(11, &[3])]);
        shop.hidden = hidden(&[4]);
        let mut work = Work {
            projects: vec![shop, project(2, "bar", vec![tab(20, &[5])])],
            statuses: vec![status(1, json!({ "state": "working" }))],
            questions: Vec::new(),
            notifications: Vec::new(),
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
            notifications: Vec::new(),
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
        let shown = Some(HERE.on(TabId(10)));
        let said = |machines: &[Machine]| {
            let sections = sections(machines, shown, &folded, false, 1130);
            let said = sections.into_iter().map(|section| {
                let rows = section.rows.iter().map(|row| (row.is, row.is_current));
                (rows.collect::<Vec<_>>(), section.trouble, section.is_old)
            });
            said.collect::<Vec<_>>()
        };
        let here = vec![
            (Is::Open(HERE.on(ProjectId(1))), false),
            (Is::Tab(HERE.on(TabId(10))), true),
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
