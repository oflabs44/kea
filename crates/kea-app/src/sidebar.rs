//! The sidebar: the machine, its projects, their tabs, and how many panes are hidden. What it shows comes from the state of the
//! server. What is folded belongs to the window. Sizes and spaces are those of `docs/design/app.css`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::process::Command;

use kea_client::{HiddenPane, Layout, PaneId, PaneStatus, ProgramStatus, ProjectId, Tab, TabId};
use kea_term::Rgb;
use rune::text::measure;
use rune::{
    Current, Easing, El, Icon, LoopSpec, ScrollSpec, TextStyle, Tx, col, el, icon, memo, row,
    spacer, text,
};

use crate::agent::{self, Sign, word};
use crate::draw::rgb;
use crate::layout::{self, LINE, Rect, TITLE, has, place};
use crate::link::Work;
use crate::panel::Lists;
use crate::theme::Theme;
use crate::window::Window;

/// With the line at its right edge.
pub const WIDTH: f32 = 240.0;
const MACHINE_ROW: f32 = 30.0;
/// The room above and below the rows of a machine, with the line at the end.
const ABOVE: f32 = 6.0;
const BELOW: f32 = 8.0 + LINE;
/// Below everything, for a sidebar that scrolls.
const END: f32 = 16.0;

static FOLDED: Icon = Icon::svg(
    "folded",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m6 4 4 4-4 4"/></svg>"#,
);
static OPEN: Icon = Icon::svg(
    "open",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m12 6-4 4-4-4"/></svg>"#,
);
#[cfg(not(target_os = "macos"))]
static MACHINE: Icon = Icon::svg(
    "machine",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.75 2.25h12.5v6.5l-2 2H1.75zM5 13.75h6"/></svg>"#,
);
#[cfg(target_os = "macos")]
static MACHINE: Icon = Icon::svg(
    "machine",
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
    machine: bool,
    projects: HashSet<ProjectId>,
}

impl Folded {
    fn turn_machine(&mut self) {
        self.machine = !self.machine;
    }

    pub fn turn(&mut self, project: ProjectId) {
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
}

#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Is {
    Open(ProjectId),
    Folded(ProjectId),
    Tab(TabId),
    /// How many panes of the project no tab shows. What runs in them goes on.
    Hidden(ProjectId),
}

/// `shown`: the tab in the window.
pub fn rows<'a>(work: &'a Work, shown: Option<TabId>, folded: &Folded) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    if folded.machine {
        return rows;
    }
    for project in &work.projects {
        let name = Cow::from(&project.name);
        if folded.projects.contains(&project.id) {
            rows.push(Row {
                is: Is::Folded(project.id),
                name,
                sign: None,
                is_current: project.tabs.iter().any(|tab| Some(tab.id) == shown),
                status: most(
                    work,
                    project.tabs.iter().map(|tab| &tab.layout),
                    &project.hidden,
                )
                .map(|agent| agent.reported.status),
            });
            continue;
        }
        rows.push(Row {
            is: Is::Open(project.id),
            name,
            sign: None,
            is_current: false,
            status: None,
        });
        rows.extend(project.tabs.iter().map(|tab| {
            let agent = most(work, [&tab.layout], &[]);
            Row {
                is: Is::Tab(tab.id),
                name: self::name(tab, agent),
                sign: Some(Sign::of(agent.map(|agent| &agent.reported))),
                is_current: Some(tab.id) == shown,
                status: agent.map(|agent| agent.reported.status),
            }
        }));
        if !project.hidden.is_empty() {
            let agent = most(work, [], &project.hidden);
            rows.push(Row {
                is: Is::Hidden(project.id),
                name: format!("{} hidden", project.hidden.len()).into(),
                sign: None,
                is_current: false,
                status: agent.map(|agent| agent.reported.status),
            });
        }
    }
    rows
}

/// Its own name, or what runs in it.
pub fn name<'a>(tab: &'a Tab, agent: Option<&'a PaneStatus>) -> Cow<'a, str> {
    let app = agent.and_then(|agent| agent.reported.app.as_deref());
    let app = app.map(agent::name);
    if let Some(name) = tab.name.as_deref().or(app) {
        return name.into();
    }
    let focus = tab.focus.unwrap_or_else(|| layout::first(&tab.layout));
    let panes = place(&tab.layout, Rect::default()).panes;
    let pane = panes.iter().find(|(pane, _)| pane.id == focus);
    pane.map_or(Cow::default(), |(pane, _)| {
        agent::title(&pane.content, None).into()
    })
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

/// A pane whose agent waits for the person.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Waiting {
    Shown(TabId, PaneId),
    Hidden(PaneId),
}

/// The next one after this pane, in the order of the sidebar, also in what is folded. After the last one
/// comes the first.
pub fn next_waiting(work: &Work, after: Option<PaneId>) -> Option<Waiting> {
    let mut all = Vec::new();
    for project in &work.projects {
        for tab in &project.tabs {
            let panes = place(&tab.layout, Rect::default()).panes.into_iter();
            all.extend(panes.map(|(pane, _)| (pane.id, Waiting::Shown(tab.id, pane.id))));
        }
        let hidden = project.hidden.iter().map(|hidden| hidden.pane.id);
        all.extend(hidden.map(|pane| (pane, Waiting::Hidden(pane))));
    }
    let start = all.iter().position(|(pane, _)| Some(*pane) == after);
    all.rotate_left(start.map_or(0, |at| at + 1));
    let waits = |pane| {
        let mut agents = work.statuses.iter();
        agents.any(|agent| {
            agent.pane == pane && matches!(agent.reported.status, ProgramStatus::Blocked { .. })
        })
    };
    let next = all.into_iter().find(|(pane, _)| waits(*pane));
    next.map(|(_, waiting)| waiting)
}

/// The name that the machine has in its network, without the network.
pub fn machine() -> String {
    let name = Command::new("uname").arg("-n").output();
    let name = name.map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
    let name = name.unwrap_or_default();
    match name.trim().split('.').next() {
        None | Some("") => "This machine".to_owned(),
        Some(name) => name.to_owned(),
    }
}

/// What it draws, apart from the theme.
pub struct Sidebar<'a> {
    pub machine: &'a str,
    pub rows: Vec<Row<'a>>,
    pub folded: &'a Folded,
    /// The window has no bar of the system: its buttons are here, and one can drag it here.
    pub has_top: bool,
    /// The room that it has.
    pub height: f32,
    pub shimmer: Shimmer,
}

impl Sidebar<'_> {
    /// It is built again only when it changes, so that it costs a key nothing.
    pub fn view(&self, theme: &Theme) -> El {
        let rows = self.rows.iter();
        let rows = rows.map(|row| {
            let status = row.status.map(word);
            (row.is, &row.name, row.sign, row.is_current, status)
        });
        let rows: Vec<_> = rows.collect();
        let version = (
            self.machine,
            rows,
            self.folded.machine,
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
        let (top, machine) = match self.has_top {
            true => (top.window_drag(), Some(self.machine(theme).h(MACHINE_ROW))),
            // Without buttons, the machine takes their place.
            false => (top.child(self.machine(theme).h(TITLE - LINE)), None),
        };
        let is_empty = machine.is_none() && self.rows.is_empty();
        let section = col()
            .w_full()
            .pt(ABOVE)
            .pb(BELOW)
            .border_sides([0.0, 0.0, LINE, 0.0], line)
            .children(machine)
            .children(self.lines(theme));
        let rest = col().w_full().grow(1.0).min_h(0.0).key("projects");
        // With an area that scrolls, Rune draws the whole window again for each key.
        let rest = match self.fits() {
            true => rest,
            false => rest.scroll(ScrollSpec::default()),
        };
        let rest = rest
            .children((!is_empty).then_some(section))
            .child(el().h(END));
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

    fn machine(&self, theme: &Theme) -> El {
        let is_open = !self.folded.machine;
        row()
            .key("machine")
            .label(self.machine)
            .expanded(is_open)
            .w_full()
            .items_center()
            .gap(9.0)
            .pl(14.0)
            .pr(12.0)
            .hover_group()
            .press_on_down()
            .on_press(|s: &mut Window| s.folded.turn_machine())
            .child(icon(&MACHINE, 16.0).color(rgb(theme.ink)))
            .child(named(self.machine, theme.strong, theme.ink))
            .child(spacer())
            // Under the mouse, or when there is more to see.
            .child(
                chevron(is_open, theme)
                    .group_color(rgb(theme.ink))
                    .group_opacity(if is_open { 0.0 } else { 1.0 }, 1.0),
            )
    }

    /// Whether all rows have a place in the window.
    fn fits(&self) -> bool {
        let machine = if self.has_top { MACHINE_ROW } else { 0.0 };
        let rows = self.spaced().map(|(space, row)| {
            let space = space.map_or(0.0, |(above, below)| above + LINE + below);
            space + row.is.height()
        });
        TITLE + ABOVE + machine + rows.sum::<f32>() + BELOW <= self.height
    }

    /// Each row, and the space above and below the quiet line before it: one is between two projects.
    fn spaced(&self) -> impl Iterator<Item = (Option<(f32, f32)>, &Row<'_>)> {
        let before = self.rows.iter().map(|row| Some(row.is));
        let before = std::iter::once(None).chain(before);
        self.rows.iter().zip(before).map(|(row, before)| {
            let space = match (before, row.is) {
                (None, _) | (_, Is::Tab(_) | Is::Hidden(_)) => None,
                (Some(Is::Tab(_) | Is::Hidden(_)), _) => Some((7.0, 6.0)),
                (Some(Is::Open(_) | Is::Folded(_)), _) => Some((5.0, 5.0)),
            };
            (space, row)
        })
    }

    fn lines(&self, theme: &Theme) -> Vec<El> {
        let mut lines = Vec::new();
        for (space, row) in self.spaced() {
            lines.extend(space.map(|(above, below)| {
                let line = el().w_full().h(LINE).fill(rgb(theme.line).alpha(0.55));
                line.mt(above).mb(below)
            }));
            lines.push(row.view(theme, self.shimmer));
        }
        lines
    }
}

impl Is {
    fn height(self) -> f32 {
        match self {
            Is::Open(_) | Is::Folded(_) => 28.0,
            Is::Tab(_) | Is::Hidden(_) => 30.0,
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
            .label(label)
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
                line.key(format!("project-{}", id.0))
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
                line.key(format!("tab-{}", id.0))
                    .pl(TAB)
                    .gap(GAP)
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.open(id, tx.clock()))
                    .children(
                        self.sign
                            .map(|sign| sign.view(self.status, self.is_current, theme)),
                    )
            }
            Is::Hidden(id) => line
                .key(format!("hidden-{}", id.0))
                .pl(TAB + SIGN + GAP)
                .hover_fill(rgb(theme.selected).alpha(0.5))
                .on_press(move |s: &mut Window| s.find(Lists::Hidden(id))),
        };
        let dot = self.status.and_then(|status| agent::dot(status, theme));
        line.pr(AFTER)
            .child(self.name(theme, shimmer).grow(1.0))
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
            let room = WIDTH - LINE - before - AFTER;
            return shimmer.over(&self.name, font, theme.ink, room);
        }
        named(&self.name, font, color).group_color(rgb(theme.ink))
    }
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
    use crate::window::tests::{hidden, project, tab};
    use serde_json::json;

    fn status(pane: u64, status: serde_json::Value) -> PaneStatus {
        let mut status = status;
        status["pane"] = json!(PaneId(pane));
        serde_json::from_value(status).unwrap()
    }

    /// The rows as short texts: what it is, its name, `*` when it is the current one, and its state.
    fn said(work: &Work, shown: u64, folded: &Folded) -> Vec<String> {
        let rows = rows(work, Some(TabId(shown)), folded).into_iter();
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
        folded.turn(ProjectId(1));
        let shut = ["> shop* Asks permission"];
        assert_eq!(said(&work, 11, &folded), [&shut[..], &others].concat());
        // The person answered.
        work.statuses.remove(1);
        assert_eq!(said(&work, 20, &folded)[0], "> shop Failed");
        // It needs the person, and no tab shows it.
        work.statuses.push(status(8, json!({ "state": "blocked" })));
        assert_eq!(said(&work, 20, &folded)[0], "> shop Needs you");
        folded.turn(ProjectId(1));
        assert_eq!(said(&work, 20, &folded)[1], "- Checkout Failed");
        assert_eq!(said(&work, 20, &folded)[4], "+ 2 hidden Needs you");
        folded.turn_machine();
        assert_eq!(said(&work, 20, &folded), [""; 0]);
    }

    #[test]
    fn the_next_waiting_agent_goes_down_the_sidebar_and_round_again() {
        let mut shop = project(1, "shop", vec![tab(10, &[1, 2]), tab(11, &[3])]);
        shop.hidden = hidden(&[4]);
        let mut work = Work {
            projects: vec![shop, project(2, "bar", vec![tab(20, &[5])])],
            statuses: vec![status(1, json!({ "state": "working" }))],
        };
        let next = |work: &Work, after| next_waiting(work, Some(PaneId(after)));
        assert_eq!(next(&work, 1), None);
        // Not in the order in which they began to wait.
        for pane in [5, 2, 4] {
            work.statuses
                .push(status(pane, json!({ "state": "blocked" })));
        }
        let second = Waiting::Shown(TabId(10), PaneId(2));
        let last = Waiting::Shown(TabId(20), PaneId(5));
        for (after, expected) in [
            (1, second),
            (2, Waiting::Hidden(PaneId(4))),
            (3, Waiting::Hidden(PaneId(4))),
            (4, last),
            (5, second),
        ] {
            assert_eq!(next(&work, after), Some(expected), "after {after}");
        }
        assert_eq!(next_waiting(&work, None), Some(second));
    }
}
