//! The sidebar: the machine, its projects, and their tabs. What it shows comes from the state of the
//! server. What is folded belongs to the window. Sizes and spaces are those of `docs/design/app.css`.

use std::borrow::Cow;
use std::collections::HashSet;
use std::process::Command;

use kea_client::{Need, PaneStatus, ProgramStatus, ProjectId, Tab, TabId};
use kea_term::Rgb;
use rune::{
    Current, Cycle, El, Icon, ScrollSpec, TextStyle, Tx, col, el, icon, memo, row, spacer, text,
};

use crate::draw::rgb;
use crate::layout::{self, LINE, Rect, TITLE, has, place};
use crate::link::Work;
use crate::theme::Theme;
use crate::window::{TERMINAL, Window, title};

/// With the line at its right edge.
pub const WIDTH: f32 = 240.0;
const MACHINE_ROW: f32 = 30.0;
/// The room above and below the rows of a machine, with the line at the end.
const ABOVE: f32 = 6.0;
const BELOW: f32 = 8.0 + LINE;
/// Below everything, for a sidebar that scrolls.
const END: f32 = 16.0;

/// The sign of an agent that works is bright for half of this time, and then dim. It looks twice in
/// each round, in the middle of both, so it costs two small frames.
const BEAT: Cycle = Cycle {
    period: 1.2,
    phase: 0.25,
    stops: &[(0.0, 1.0), (0.5, 1.0), (0.5, 0.45), (1.0, 0.45)],
    still: 1.0,
    fps: 1.0 / 0.6,
};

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
                is_current: project.tabs.iter().any(|tab| Some(tab.id) == shown),
                status: most(work, &project.tabs).map(|agent| agent.reported.status),
            });
            continue;
        }
        rows.push(Row {
            is: Is::Open(project.id),
            name,
            is_current: false,
            status: None,
        });
        rows.extend(project.tabs.iter().map(|tab| {
            let agent = most(work, std::slice::from_ref(tab));
            Row {
                is: Is::Tab(tab.id),
                name: self::name(tab, agent),
                is_current: Some(tab.id) == shown,
                status: agent.map(|agent| agent.reported.status),
            }
        }));
    }
    rows
}

/// Its own name, or what runs in it.
fn name<'a>(tab: &'a Tab, agent: Option<&'a PaneStatus>) -> Cow<'a, str> {
    let app = agent.and_then(|agent| agent.reported.app.as_deref());
    if let Some(name) = tab.name.as_deref().or(app) {
        return name.into();
    }
    let focus = tab.focus.unwrap_or_else(|| layout::first(&tab.layout));
    let panes = place(&tab.layout, Rect::default()).panes;
    let pane = panes.iter().find(|(pane, _)| pane.id == focus);
    pane.map_or(Cow::default(), |(pane, _)| title(&pane.content).into())
}

/// The agent in these tabs that matters most to a person.
fn most<'a>(work: &'a Work, tabs: &[Tab]) -> Option<&'a PaneStatus> {
    let agents = work.statuses.iter();
    let agents = agents.filter(|agent| tabs.iter().any(|tab| has(&tab.layout, agent.pane)));
    agents.min_by_key(|agent| match agent.reported.status {
        ProgramStatus::Blocked { .. } => 0,
        ProgramStatus::Error => 1,
        ProgramStatus::Working => 2,
        ProgramStatus::Done => 3,
        ProgramStatus::Idle => 4,
    })
}

/// In the words of the design, for a screen reader.
fn word(status: ProgramStatus) -> &'static str {
    match status {
        ProgramStatus::Blocked { kind } => match kind {
            Some(Need::Permission) => "Asks permission",
            Some(Need::Question) => "Has a question",
            Some(Need::Auth) => "Needs a sign-in",
            None => "Needs you",
        },
        ProgramStatus::Error => "Failed",
        ProgramStatus::Working => "Working",
        ProgramStatus::Done => "Done",
        ProgramStatus::Idle => "Idle",
    }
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
    /// Of the window.
    pub height: f32,
}

impl Sidebar<'_> {
    /// It is built again only when it changes, so that it costs a key nothing.
    pub fn view(&self, theme: &Theme) -> El {
        let rows = self.rows.iter();
        let rows = rows.map(|row| (row.is, &row.name, row.is_current, row.status.map(word)));
        let rows: Vec<_> = rows.collect();
        let version = (
            self.machine,
            rows,
            self.folded.machine,
            self.has_top,
            self.fits(),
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
            .child(chevron(is_open, theme).group_opacity(if is_open { 0.0 } else { 1.0 }, 1.0))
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
                (None, _) | (_, Is::Tab(_)) => None,
                (Some(Is::Tab(_)), _) => Some((7.0, 6.0)),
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
            lines.push(row.view(theme));
        }
        lines
    }
}

impl Is {
    fn height(self) -> f32 {
        match self {
            Is::Open(_) | Is::Folded(_) => 28.0,
            Is::Tab(_) => 30.0,
        }
    }
}

impl Row<'_> {
    fn view(&self, theme: &Theme) -> El {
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
        let project = |line: El, id: ProjectId, is_open| {
            let color = match self.is_current {
                true => theme.ink,
                false => theme.quiet,
            };
            let name = named(&self.name, theme.font, color).group_color(rgb(theme.ink));
            line.key(format!("project-{}", id.0))
                .expanded(is_open)
                .pl(14.0)
                .pr(34.0)
                .gap(5.0)
                .on_press(move |s: &mut Window| s.folded.turn(id))
                .child(chevron(is_open, theme))
                .child(name)
        };
        match self.is {
            Is::Open(id) => project(line, id, true),
            Is::Folded(id) => project(line, id, false)
                .child(spacer())
                .children(self.status.map(|_| self.sign(theme))),
            Is::Tab(id) => {
                let (font, line) = match self.is_current {
                    true => (theme.medium, line.current(Current::Page)),
                    false => (theme.font, line.hover_fill(rgb(theme.selected).alpha(0.5))),
                };
                line.key(format!("tab-{}", id.0))
                    .pl(33.0)
                    .pr(12.0)
                    .gap(8.0)
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.open(id, tx.clock()))
                    .child(self.sign(theme))
                    .child(named(&self.name, font, theme.ink))
            }
        }
    }

    /// A terminal, and what its agent does: a dot, or it blinks.
    fn sign(&self, theme: &Theme) -> El {
        let (dot, is_bright) = match self.status {
            Some(ProgramStatus::Blocked { .. }) => (Some(theme.needs_you), true),
            Some(ProgramStatus::Error) => (Some(theme.failed), true),
            Some(ProgramStatus::Working) => (None, true),
            Some(ProgramStatus::Done) => (Some(theme.done), false),
            Some(ProgramStatus::Idle) | None => (None, false),
        };
        let color = match is_bright || self.is_current {
            true => theme.ink,
            false => theme.quiet,
        };
        let sign = icon(&TERMINAL, 16.0).color(rgb(color));
        let sign = match self.status {
            Some(ProgramStatus::Working) => sign.cycle(BEAT),
            _ => sign,
        };
        let behind = match self.is_current {
            true => theme.selected,
            false => theme.surface,
        };
        let round = |x, y, size: f32, color| {
            let round = el().absolute(x, y).size(size, size).radius(size / 2.0);
            round.fill(rgb(color))
        };
        el().size(20.0, 20.0)
            .center()
            .child(sign)
            .children(dot.into_iter().flat_map(|color| {
                // The outer one cuts the sign off around the dot.
                [
                    round(12.0, -3.0, 12.0, behind),
                    round(14.0, -1.0, 8.0, color),
                ]
            }))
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
    use crate::window::tests::{project, tab};
    use kea_client::PaneId;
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
                // Of a hidden pane.
                status(9, json!({ "state": "blocked" })),
            ],
        };
        let mut folded = Folded::default();
        let open = [
            "v shop",
            "- Checkout Asks permission",
            "- pi* Working",
            "- sh",
        ];
        let others = ["v bar", "- sh", "v new"];
        assert_eq!(said(&work, 11, &folded), [&open[..], &others].concat());
        folded.turn(ProjectId(1));
        let shut = ["> shop* Asks permission"];
        assert_eq!(said(&work, 11, &folded), [&shut[..], &others].concat());
        // The person answered.
        work.statuses.remove(1);
        assert_eq!(said(&work, 20, &folded)[0], "> shop Failed");
        folded.turn(ProjectId(1));
        assert_eq!(said(&work, 20, &folded)[1], "- Checkout Failed");
        folded.turn_machine();
        assert_eq!(said(&work, 20, &folded), [""; 0]);
    }
}
