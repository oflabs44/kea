//! The card beside the sidebar that says more about the row under the mouse, or with the keys. A row says little, and
//! the card the rest: only what Kea knows, and nothing that a program or a server must be asked for.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use kea_client::{Owner, Pane, PaneId, ProgramStatus, Project, ProjectId, TabId, Text};
use rune::{El, Icon, Tx, col, el, icon, row, text};

use crate::agent::{self, Sign, word};
use crate::draw::{floating, rgb};
use crate::footer;
use crate::layout;
use crate::machine::{HERE, Machine, On};
use crate::sidebar::{self, Block, Is, Row, Waiting, blocks};
use crate::team::Teams;
use crate::theme::{Theme, sized};
use crate::window::Window;

/// At most so wide.
const WIDTH: f32 = 320.0;
/// Between the row and the card.
const BESIDE: f32 = 6.0;
/// The mouse rests so long on a row before its card comes, in seconds.
const REST: f64 = 0.4;
/// The card stays so long after the mouse left a row, so that the next row changes it at once.
const LINGER: f64 = 0.08;
const TITLE_LINES: usize = 8;
const LINES: usize = 4;
const GOAL_LINES: usize = 2;
/// More than a README for notes has in front of its goal.
const MOST_READ: u64 = 16 * 1024;
const KEY: &str = "about";

static PROJECT: Icon = Icon::svg(
    "about-project",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M2.75 2.75h4v4h-4zM9.25 2.75h4v4h-4zM2.75 9.25h4v4h-4zM9.25 9.25h4v4h-4z"/></svg>"#,
);
static FOLDER: Icon = Icon::svg(
    "about-folder",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.75 3.25h4.5l1.5 2h6.5v7.5H1.75z"/></svg>"#,
);
static BRANCH: Icon = Icon::svg(
    "about-branch",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M4.5 2v12M4.5 10.5c5 0 7-2 7-5.5V2"/></svg>"#,
);

/// A row that has a card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum About {
    Project(On<ProjectId>),
    Tab(On<TabId>),
    Agent(On<PaneId>),
}

impl About {
    pub fn of(is: Is) -> Option<About> {
        match is {
            Is::Open(id) | Is::Folded(id) | Is::Bare(id) => Some(About::Project(id)),
            Is::Tab { id, .. } => Some(About::Tab(id)),
            Is::Agent { at, .. } => Some(About::Agent(match at {
                Waiting::Shown(_, pane) | Waiting::Hidden(pane) => pane,
            })),
            Is::Done(_) | Is::Hidden(_) => None,
        }
    }

    /// Of its row.
    fn key(self) -> String {
        match self {
            About::Project(id) => format!("project-{}-{}", id.machine.0, id.id.0),
            About::Tab(id) => format!("tab-{}-{}", id.machine.0, id.id.0),
            About::Agent(id) => format!("agent-{}-{}", id.machine.0, id.id.0),
        }
    }
}

/// When the card comes and goes.
#[derive(Debug, Default, PartialEq)]
pub enum Peek {
    #[default]
    Off,
    /// The mouse or the keys are on this row, and no card shows yet.
    Rests { row: About, until: f64 },
    /// `file`: what the card says from a file, which is read once.
    Shows { row: About, file: Option<String> },
    /// They left the row. Its card stays for a moment.
    Leaves {
        row: About,
        file: Option<String>,
        until: f64,
    },
    /// A press, a key, or a scroll took it. It does not come again while they stay on this row.
    Closed(About),
}

impl Peek {
    /// The mouse or the keys came to a row. `read`: see [`Peek::Shows`].
    pub fn enter(&mut self, row: About, now: f64, read: impl FnOnce() -> Option<String>) {
        *self = match std::mem::take(self) {
            // A card is there, so the next one is there at once.
            Peek::Shows { .. } | Peek::Leaves { .. } => Peek::Shows { row, file: read() },
            Peek::Closed(closed) if closed == row => Peek::Closed(closed),
            Peek::Rests { row: old, until } if old == row => Peek::Rests { row, until },
            Peek::Off | Peek::Rests { .. } | Peek::Closed(_) => Peek::Rests {
                row,
                until: now + REST,
            },
        };
    }

    /// They left a row. When they are on another one by now, that one stays.
    pub fn leave(&mut self, row: About, now: f64) {
        *self = match std::mem::take(self) {
            Peek::Shows { row: old, file } if old == row => Peek::Leaves {
                row,
                file,
                until: now + LINGER,
            },
            Peek::Rests { row: old, .. } | Peek::Closed(old) if old == row => Peek::Off,
            other => other,
        };
    }

    pub fn close(&mut self) {
        *self = match std::mem::take(self) {
            Peek::Rests { row, .. } | Peek::Shows { row, .. } | Peek::Closed(row) => {
                Peek::Closed(row)
            }
            Peek::Off | Peek::Leaves { .. } => Peek::Off,
        };
    }

    /// When it changes by itself.
    pub fn next(&self) -> Option<f64> {
        match self {
            Peek::Rests { until, .. } | Peek::Leaves { until, .. } => Some(*until),
            Peek::Off | Peek::Shows { .. } | Peek::Closed(_) => None,
        }
    }

    /// Whether the card came or went. `read`: see [`Peek::Shows`].
    pub fn look(&mut self, now: f64, read: impl FnOnce(About) -> Option<String>) -> bool {
        if self.next().is_none_or(|until| now < until) {
            return false;
        }
        *self = match std::mem::take(self) {
            Peek::Rests { row, .. } => Peek::Shows {
                row,
                file: read(row),
            },
            _ => Peek::Off,
        };
        true
    }

    fn shown(&self) -> Option<(About, Option<&str>)> {
        match self {
            Peek::Shows { row, file } | Peek::Leaves { row, file, .. } => {
                Some((*row, file.as_deref()))
            }
            Peek::Off | Peek::Rests { .. } | Peek::Closed(_) => None,
        }
    }
}

/// The row of the sidebar says when the mouse or the keys come and go, and when it is pressed.
pub fn watches(line: El, row: About) -> El {
    line.on_hover_change(move |s: &mut Window, is_there, tx: &mut Tx| s.peek(row, is_there, tx))
        .on_focus_within_change(move |s: &mut Window, has, tx: &mut Tx| {
            // A click also gives the focus.
            let is_there = has && tx.focus_visible();
            s.peek(row, is_there, tx)
        })
        .on_pressing_change(|s: &mut Window, is_down, _: &mut Tx| {
            if is_down {
                s.peek.close();
            }
        })
}

/// What the card says from a file of this computer: the goal of a project, or the branch of a pane.
pub fn read(machines: &[Machine], row: About) -> Option<String> {
    match row {
        About::Project(id) => {
            let project = project(machines, id).filter(|_| id.machine == HERE)?;
            goal(&path(project.notes_folder.as_ref()?))
        }
        About::Tab(_) | About::Agent(_) => {
            let pane = main_pane(&Teams::new(machines), machines, row)?;
            let folder = path(&pane.1.folder);
            (pane.0 == HERE).then(|| branch(&folder))?
        }
    }
}

fn path(text: &Text) -> PathBuf {
    OsString::from(text.clone()).into()
}

/// A file that is one, and no more of it than [`MOST_READ`]. A pipe would hold the reader for ever.
fn some_of(file: &Path) -> Option<String> {
    fs::metadata(file).ok().filter(fs::Metadata::is_file)?;
    let mut text = Vec::new();
    let file = fs::File::open(file).ok()?;
    file.take(MOST_READ).read_to_end(&mut text).ok()?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// As `kea project show` reads it.
fn goal(folder: &Path) -> Option<String> {
    let text = some_of(&folder.join("README.md"))?;
    let below = text.lines().skip_while(|line| line.trim_end() != "## Goal");
    let goal = below.skip(1);
    let goal = goal.take_while(|line| !line.starts_with("# ") && !line.starts_with("## "));
    let goal = goal.collect::<Vec<_>>().join(" ").trim().to_owned();
    (!goal.is_empty()).then_some(goal)
}

/// The branch that is checked out around this folder, or the start of the commit.
fn branch(folder: &Path) -> Option<String> {
    let git = folder.ancestors().map(|one| one.join(".git"));
    let git = git.into_iter().find(|git| git.exists())?;
    // A worktree has a file that says where its own part is.
    let git = match some_of(&git) {
        Some(link) => git.parent()?.join(link.strip_prefix("gitdir:")?.trim()),
        None => git,
    };
    let head = some_of(&git.join("HEAD"))?;
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(name) => Some(name.to_owned()),
        None => head.get(..8).map(str::to_owned),
    }
}

fn project(machines: &[Machine], id: On<ProjectId>) -> Option<&Project> {
    let work = machines[id.machine.0].server.last()?;
    work.projects.iter().find(|project| project.id == id.id)
}

/// The pane that the row is about, and its machine.
fn main_pane<'a>(
    teams: &Teams<'a>,
    machines: &'a [Machine],
    row: About,
) -> Option<(crate::machine::At, &'a Pane)> {
    let blocks = blocks(machines);
    let members = blocks
        .iter()
        .flat_map(|Block { members, .. }| members.iter().map(move |member| (members, *member)));
    match row {
        About::Project(_) => None,
        About::Agent(id) => {
            let work = machines[id.machine.0].server.last()?;
            let mut panes = work.projects.iter().flat_map(Project::panes);
            Some((id.machine, panes.find(|pane| pane.id == id.id)?))
        }
        About::Tab(id) => {
            let mut groups = members.flat_map(|(all, member)| teams.groups(all, member));
            let group =
                groups.find(|group| group.machine == id.machine && group.tab.id == id.id)?;
            let main = group.main().id;
            let pane = group.panes.iter().find(|pane| pane.id == main)?;
            Some((group.machine, *pane))
        }
    }
}

/// What the card says below its title.
struct Line {
    /// Without one, the words are as wide as the card.
    sign: Option<El>,
    says: String,
    lines: usize,
}

fn line(sign: &'static Icon, says: impl Into<String>, theme: &Theme) -> Line {
    Line {
        sign: Some(icon(sign, layout::icon::SMALL).color(rgb(theme.quiet))),
        says: says.into(),
        lines: LINES,
    }
}

/// How the agent does, and since when.
fn state(status: ProgramStatus, since: Option<u64>, time: u64, wanted: Option<&str>) -> String {
    let waits = matches!(status, ProgramStatus::Blocked { .. });
    let mut says = match wanted.filter(|_| waits) {
        Some(wanted) => format!("Waits for you: {wanted}"),
        None => word(status).to_owned(),
    };
    // Below a minute, "now" says nothing more.
    if let Some(since) = since.filter(|since| time >= since + 60) {
        says = format!("{says}, {}", footer::ago(since, time));
    }
    says
}

/// What a card is made from.
pub struct Card<'a> {
    pub machines: &'a [Machine],
    /// Those of the sidebar.
    pub rows: &'a [Row<'a>],
    pub time: u64,
    /// The room that the window has.
    pub width: f32,
}

impl Card<'_> {
    /// `None`: no card shows, or its row is gone. `home`: of a machine, for a folder in short.
    pub fn view(
        &self,
        peek: &Peek,
        home: impl Fn(crate::machine::At) -> Option<PathBuf>,
        theme: &Theme,
    ) -> Option<El> {
        let (about, file) = peek.shown()?;
        let row = self
            .rows
            .iter()
            .find(|row| About::of(row.is) == Some(about))?;
        let (title, lines) = match about {
            About::Project(id) => self.project(id, file, home, theme),
            About::Tab(_) | About::Agent(_) => self.pane(about, row, file, home, theme)?,
        };
        let gap = sidebar::SIDE + BESIDE;
        let width = WIDTH.min(self.width - sidebar::WIDTH - BESIDE - 8.0);
        let body = sized(theme.font, -1.0);
        let title = text(title).font(theme.medium).color(rgb(theme.ink));
        let card = col()
            .key(KEY)
            .role("tooltip")
            .w(width)
            .px(14.0)
            .py(12.0)
            .gap(6.0)
            .child(title.wrap().max_lines(TITLE_LINES))
            .children(lines.into_iter().map(|line| {
                let says = text(line.says).font(body).color(rgb(theme.quiet));
                let says = says.wrap().max_lines(line.lines).min_w(0.0);
                let Some(sign) = line.sign else {
                    return says.w_full();
                };
                let place = el().size(20.0, body.line_height).center();
                row_of(place.child(sign), says.grow(1.0))
            }));
        let card = floating(card, theme);
        Some(
            card.anchored(about.key(), rune::Side::Right, rune::Align::Start, gap)
                .anchored_flip(false),
        )
    }

    fn project(
        &self,
        id: On<ProjectId>,
        goal: Option<&str>,
        home: impl Fn(crate::machine::At) -> Option<PathBuf>,
        theme: &Theme,
    ) -> (String, Vec<Line>) {
        let blocks = blocks(self.machines);
        let Some(block) = blocks.iter().find(|block| block.has(id)) else {
            return (String::new(), Vec::new());
        };
        let name = name_of(block.members[0].2).to_owned();
        let mut lines = Vec::new();
        if let Some(goal) = goal {
            lines.push(Line {
                sign: None,
                says: goal.to_owned(),
                lines: GOAL_LINES,
            });
        }
        let teams = Teams::new(self.machines);
        let (mut working, mut needs) = (0, 0);
        for &(at, _, project) in &block.members {
            let home = home(at);
            for folder in &project.folders {
                let folder = footer::in_home(&path(folder).to_string_lossy(), home.as_deref());
                lines.push(line(&FOLDER, folder, theme));
            }
            for pane in project.panes() {
                match teams.status(at.on(pane.id)) {
                    Some(ProgramStatus::Working) => working += 1,
                    Some(ProgramStatus::Blocked { .. }) => needs += 1,
                    _ => {}
                }
            }
        }
        let agents = match (working, needs) {
            (0, 0) => None,
            (working, 0) => Some(format!("{working} working")),
            (0, needs) => Some(format!("{needs} for you")),
            (working, needs) => Some(format!("{working} working, {needs} for you")),
        };
        lines.extend(agents.map(|says| Line {
            sign: Some(Sign::Agent.view(None, false, theme)),
            says: format!("Agents: {says}"),
            lines: 1,
        }));
        let mut computers: Vec<&str> = Vec::new();
        for (at, ..) in &block.members {
            let name = &self.machines[at.0].name[..];
            if !computers.contains(&name) {
                computers.push(name);
            }
        }
        let place = match block.members[0].2.place.is_local() {
            true => "local",
            false => "in your account",
        };
        let says = format!("{} · {place}", computers.join(", "));
        let at = block.members[0].0;
        lines.push(line(sidebar::sign_of_machine(at), says, theme));
        (name, lines)
    }

    fn pane(
        &self,
        about: About,
        row: &Row,
        branch: Option<&str>,
        home: impl Fn(crate::machine::At) -> Option<PathBuf>,
        theme: &Theme,
    ) -> Option<(String, Vec<Line>)> {
        let teams = Teams::new(self.machines);
        let (at, pane) = main_pane(&teams, self.machines, about)?;
        let id = at.on(pane.id);
        let reported = teams.reported(id).map(|agent| &agent.reported);
        let task = teams.task(id);
        let title = task.map_or_else(|| row.name.to_string(), str::to_owned);
        let mut lines = Vec::new();
        if let Some(status) = row.status {
            let since = reported.and_then(|reported| reported.since);
            let says = state(status, since, self.time, teams.wanted(id));
            lines.push(Line {
                // One that only rests has no dot, and its ring is quiet.
                sign: Some(sidebar::state(status, theme).unwrap_or_else(|| {
                    let ring = el().size(8.0, 8.0).radius(4.0);
                    ring.border(1.5, rgb(theme.quiet))
                })),
                says,
                lines: LINES,
            });
        }
        // Who it is, with its kind. The name stands above already, when no task is the title.
        let app = reported.and_then(|reported| reported.app.as_deref());
        let kind = app.map(agent::name);
        let name = task
            .map(|_| &row.name[..])
            .filter(|name| Some(*name) != kind);
        // Of a tab: for which agent it is.
        let whose = row.beside.as_deref();
        let whose = whose.filter(|_| matches!(about, About::Tab(_)));
        let who: Vec<_> = name.into_iter().chain(kind).chain(whose).collect();
        if !who.is_empty() {
            lines.push(Line {
                sign: Some(Sign::of(&pane.content, reported).view(None, false, theme)),
                says: who.join(" · "),
                lines: 1,
            });
        }
        let machine = &self.machines[at.0];
        let work = machine.server.last()?;
        let project = work
            .projects
            .iter()
            .find(|project| project.panes().any(|one| one.id == pane.id))?;
        lines.push(line(&PROJECT, name_of(project), theme));
        lines.push(line(sidebar::sign_of_machine(at), &machine.name[..], theme));
        let folder = path(&pane.folder);
        let folder = footer::in_home(&folder.to_string_lossy(), home(at).as_deref());
        lines.push(line(&FOLDER, folder, theme));
        lines.extend(branch.map(|branch| line(&BRANCH, branch, theme)));
        // Why its machine is quiet.
        let trouble = row.under.as_ref().and_then(sidebar::Place::help);
        lines.extend(trouble.map(|says| line(sidebar::sign_of_machine(at), says, theme)));
        Some((title, lines))
    }
}

/// A project that is here for a guest has the name of the one that it is a guest of.
fn name_of(project: &Project) -> &str {
    match &project.owner {
        Owner::Here {} => &project.name,
        Owner::Guest { guest_of } => &guest_of.project.name,
    }
}

fn row_of(sign: El, says: El) -> El {
    row()
        .w_full()
        .items_start()
        .gap(6.0)
        .child(sign)
        .child(says)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::At;

    const ONE: About = About::Tab(On {
        machine: At(0),
        id: TabId(1),
    });
    const TWO: About = About::Tab(On {
        machine: At(0),
        id: TabId(2),
    });

    fn shows(row: About) -> Peek {
        Peek::Shows { row, file: None }
    }

    #[test]
    fn a_card_comes_after_a_rest_changes_at_once_and_goes() {
        let mut peek = Peek::default();
        peek.enter(ONE, 1.0, || None);
        assert!(!peek.look(1.0 + REST - 0.01, |_| None));
        assert!(peek.look(1.0 + REST, |_| None));
        assert_eq!(peek, shows(ONE));
        // The next row, whichever of the two is told first.
        peek.leave(ONE, 2.0);
        peek.enter(TWO, 2.0, || None);
        assert_eq!(peek, shows(TWO));
        peek.enter(ONE, 2.0, || None);
        peek.leave(TWO, 2.0);
        assert_eq!(peek, shows(ONE));
        // The mouse leaves.
        peek.leave(ONE, 3.0);
        assert!(peek.look(3.0 + LINGER, |_| None));
        assert_eq!(peek, Peek::Off);
    }

    #[test]
    fn a_press_or_key_takes_the_card_until_the_next_row() {
        let mut peek = shows(ONE);
        peek.close();
        peek.enter(ONE, 1.0, || None);
        assert_eq!((peek.shown(), peek.next()), (None, None));
        peek.enter(TWO, 1.0, || None);
        assert!(peek.look(1.0 + REST, |_| None));
        assert_eq!(peek, shows(TWO));
    }
}
