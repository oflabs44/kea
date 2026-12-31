//! The card beside the sidebar that says more about the row under the mouse, or with the keys. A row says little, and
//! the card the rest: only what Kea knows, and nothing that a program or a server must be asked for.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use kea_client::{
    Content, Life, Owner, Pane, PaneId, ProgramStatus, Project, ProjectId, TabId, Text,
};
use rune::{El, Icon, Tx, col, el, icon, row, text};

use crate::agent::{self, Sign, word};
use crate::draw::{floating, rgb};
use crate::footer;
use crate::layout;
use crate::machine::{HERE, Machine, On};
use crate::sidebar::{self, Block, Is, Owned, Row, Waiting, blocks};
use crate::team::{self, Teams};
use crate::theme::Theme;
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
/// Below the title: what it is about. More of it is cut.
const SUBTITLE_LINES: usize = 2;
const LINES: usize = 4;
/// More than a README for notes has in front of its goal.
const MOST_READ: u64 = 16 * 1024;
const KEY: &str = "about";

static FOLDER: Icon = Icon::svg(
    "about-folder",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.75 3.25h4.5l1.5 2h6.5v7.5H1.75z"/></svg>"#,
);
static BRANCH: Icon = Icon::svg(
    "about-branch",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M4.5 5v6M11.5 6.5c0 3-4 2.5-7 4.5"/><circle cx="4.5" cy="3.5" r="1.5" fill="currentColor"/><circle cx="4.5" cy="12.5" r="1.5" fill="currentColor"/><circle cx="11.5" cy="5" r="1.5" fill="currentColor"/></svg>"#,
);
/// Who it works for.
static FOR: Icon = Icon::svg(
    "about-for",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M12.5 13V9.5a3 3 0 0 0-3-3h-6M6.5 3.5l-3 3 3 3"/></svg>"#,
);
/// What a computer in front hides of the one behind it: its shape, and a small gap around it.
static MACHINE_GAP: Icon = Icon::svg(
    "about-machine-gap",
    r#"<svg viewBox="0 0 16 16"><path fill="currentColor" stroke="currentColor" stroke-width="4" d="M1.75 2.25h12.5v6.5l-2 2H1.75zM5 13.75h6"/></svg>"#,
);
/// The same for a Mac.
static MAC_GAP: Icon = Icon::svg(
    "about-mac-gap",
    r#"<svg viewBox="0 0 16 16"><path fill="currentColor" stroke="currentColor" stroke-width="4" d="M3 3.25h10v5.5l-1.5 1.5H3zM1 12.75h14"/></svg>"#,
);
/// The column of the signs before the facts.
const COLUMN: f32 = 20.0;
/// How far the computer behind stands to the right of the one in front. The column of its card is so much wider.
const PAIR_STEP: f32 = 7.0;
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

/// Whether a terminal or an editor of it has its program, in a tab or hidden. An agent is in a terminal.
fn has_programs(project: &Project) -> bool {
    project.panes().any(|pane| {
        let state = match &pane.content {
            Content::Terminal(terminal) => terminal.state,
            Content::Editor(editor) => editor.state,
            Content::Empty | Content::View(_) | Content::Unknown(_) => return false,
        };
        match state {
            Life::Starting
            | Life::Running { .. }
            | Life::Restarting { .. }
            | Life::StartingAgain => true,
            Life::Ended(_) | Life::Ending | Life::Lost => false,
        }
    })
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

/// One fact of the card: its sign, and its words.
struct Line {
    sign: El,
    says: String,
}

/// All that a card says, from the top.
struct Says {
    title: String,
    /// What it is about.
    subtitle: Option<String>,
    /// What it does or needs, who, and where.
    lines: Vec<Line>,
    /// Two computers, one partly over the other, need more room than one sign.
    has_pair: bool,
}

fn line(sign: &'static Icon, says: impl Into<String>, theme: &Theme) -> Line {
    Line {
        sign: icon(sign, layout::icon::SMALL).color(rgb(theme.quiet)),
        says: says.into(),
    }
}

/// Two signs, one partly over the other. The front one starts where a sign alone does.
fn pair(front: &'static Icon, back: &'static Icon, theme: &Theme) -> El {
    let gap = match std::ptr::eq(front, &sidebar::MACHINE) {
        true => &MACHINE_GAP,
        false => &MAC_GAP,
    };
    let height = theme.font.line_height;
    let size = layout::icon::SMALL;
    let at = |sign, step: f32, color| {
        let sign = icon(sign, size).color(rgb(color));
        let left = (COLUMN - size) / 2.0 + step;
        sign.pin(Some(left), Some((height - size) / 2.0), None, None)
    };
    el().size(COLUMN, height)
        .child(at(back, PAIR_STEP, theme.quiet))
        .child(at(gap, 0.0, theme.floats))
        .child(at(front, 0.0, theme.quiet))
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
        let says = self.says(about, row, file, home, theme)?;
        let gap = sidebar::SIDE + BESIDE;
        let width = WIDTH.min(self.width - sidebar::WIDTH - BESIDE - 8.0);
        let body = theme.font;
        let title = text(says.title).font(theme.medium).color(rgb(theme.ink));
        let title = title.wrap().max_lines(TITLE_LINES);
        let subtitle = says.subtitle.map(|subtitle| {
            let subtitle = text(subtitle).font(body).color(rgb(theme.quiet));
            subtitle.wrap().max_lines(SUBTITLE_LINES).w_full()
        });
        // What it is about belongs to the title, so it is nearer to it than the facts.
        let head = col().w_full().gap(2.0).child(title).children(subtitle);
        let card = col()
            .key(KEY)
            .role("tooltip")
            .w(width)
            .px(14.0)
            .py(12.0)
            .gap(8.0)
            .child(head);
        let wider = if says.has_pair { PAIR_STEP } else { 0.0 };
        let facts = says.lines.into_iter().map(|line| {
            let says = text(line.says).font(body).color(rgb(theme.quiet));
            let says = says.wrap().max_lines(LINES).min_w(0.0);
            let place = el().size(COLUMN, body.line_height).center();
            row_of(place.child(line.sign).mr(wider), says.grow(1.0))
        });
        let has_facts = facts.len() > 0;
        let facts = has_facts.then(|| col().w_full().gap(4.0).children(facts));
        let card = card.children(facts);
        let card = floating(card, theme);
        Some(
            card.anchored(about.key(), rune::Side::Right, rune::Align::Start, gap)
                .anchored_flip(false),
        )
    }

    fn says(
        &self,
        about: About,
        row: &Row,
        file: Option<&str>,
        home: impl Fn(crate::machine::At) -> Option<PathBuf>,
        theme: &Theme,
    ) -> Option<Says> {
        match about {
            About::Project(id) => self.project(id, file, home, theme),
            About::Tab(_) | About::Agent(_) => self.pane(about, row, file, home, theme),
        }
    }

    fn project(
        &self,
        id: On<ProjectId>,
        goal: Option<&str>,
        home: impl Fn(crate::machine::At) -> Option<PathBuf>,
        theme: &Theme,
    ) -> Option<Says> {
        let blocks = blocks(self.machines);
        let block = blocks.iter().find(|block| block.has(id))?;
        let teams = Teams::new(self.machines);
        let (mut working, mut needs) = (0, 0);
        let mut computers = Vec::new();
        let mut folders = Vec::new();
        let kept = sidebar::Kept::of(&block.members[0].2.place);
        // A local project is on its own computer, also when nothing runs there.
        let is_home = |nth: usize| {
            nth == 0 && kept == sidebar::Kept::Local && matches!(block.owner, Owned::Here)
        };
        for (nth, &(at, _, project)) in block.members.iter().enumerate() {
            let is_named = computers.iter().any(|&one: &crate::machine::At| {
                self.machines[one.0].name == self.machines[at.0].name
            });
            if !is_named && (is_home(nth) || has_programs(project)) {
                computers.push(at);
            }
            let home = home(at);
            for folder in &project.folders {
                let folder = footer::in_home(&path(folder).to_string_lossy(), home.as_deref());
                folders.push(line(&FOLDER, folder, theme));
            }
            for pane in project.panes() {
                match teams.status(at.on(pane.id)) {
                    Some(ProgramStatus::Working) => working += 1,
                    Some(ProgramStatus::Blocked { .. }) => needs += 1,
                    _ => {}
                }
            }
        }
        let mut lines = Vec::new();
        if needs > 0 {
            let status = ProgramStatus::Blocked { kind: None };
            lines.extend(sidebar::state(status, theme).map(|sign| Line {
                sign,
                says: needs_you(needs),
            }));
        }
        if working > 0 {
            lines.extend(
                sidebar::state(ProgramStatus::Working, theme).map(|sign| Line {
                    sign,
                    says: format!("{working} working"),
                }),
            );
        }
        // Those of an orchestrator first, the one of this window before the others, so that its sign is in front.
        let leads = team::leads(&block.members).map(|pane| &self.machines[pane.machine.0].name);
        let leads: Vec<_> = leads.collect();
        computers.sort_by_key(|at| {
            let name = &self.machines[at.0].name;
            let lead = leads.iter().position(|lead| *lead == name);
            (lead.unwrap_or(leads.len()), name)
        });
        let names: Vec<_> = (computers.iter())
            .map(|at| &self.machines[at.0].name[..])
            .collect();
        // Two signs also for more: the names say the rest.
        let sign = match computers[..] {
            [] => None,
            [at] => Some(line(sidebar::sign_of_machine(at), "", theme).sign),
            [front, back, ..] => Some(pair(
                sidebar::sign_of_machine(front),
                sidebar::sign_of_machine(back),
                theme,
            )),
        };
        lines.extend(sign.map(|sign| Line {
            sign,
            says: names.join(", "),
        }));
        lines.append(&mut folders);
        Some(Says {
            title: name_of(block.members[0].2).to_owned(),
            subtitle: goal.map(str::to_owned),
            lines,
            has_pair: computers.len() > 1,
        })
    }

    fn pane(
        &self,
        about: About,
        row: &Row,
        branch: Option<&str>,
        home: impl Fn(crate::machine::At) -> Option<PathBuf>,
        theme: &Theme,
    ) -> Option<Says> {
        let teams = Teams::new(self.machines);
        let (at, pane) = main_pane(&teams, self.machines, about)?;
        let id = at.on(pane.id);
        let reported = teams.reported(id).map(|agent| &agent.reported);
        let title = row.name.to_string();
        // Its task, or else what the pane says of itself: its name, or the file of an editor.
        let own = match &pane.content {
            Content::Editor(_) => Some(agent::title(pane, None)),
            _ => pane.name.as_ref().map(|name| name.as_str().to_owned()),
        };
        let subtitle = teams.task(id).map(str::to_owned).or(own);
        let subtitle = subtitle.filter(|subtitle| *subtitle != title);
        let mut lines = Vec::new();
        // A row that only rests can be of one that is done, with nothing new for the person. The words still say so.
        let said = match row.status {
            Some(ProgramStatus::Idle) => teams.status(id),
            status => status,
        };
        if let Some(status) = said {
            let since = reported.and_then(|reported| reported.since);
            // One that only rests has no dot, and its ring is quiet.
            let sign = row.status.unwrap_or(status);
            let sign = sidebar::state(sign, theme).unwrap_or_else(|| {
                let ring = el().size(8.0, 8.0).radius(4.0);
                ring.border(1.5, rgb(theme.quiet))
            });
            lines.push(Line {
                sign,
                says: state(status, since, self.time, teams.wanted(id)),
            });
        }
        // The model that the agent uses. Without one, the row's logo says already which agent it is: only one with the
        // sign of any agent says its name.
        let sign = Sign::of(&pane.content, reported);
        let kind = reported.and_then(|reported| reported.app.as_deref());
        let kind = kind.filter(|_| sign == Sign::Agent).map(agent::name);
        let kind = kind.filter(|kind| *kind != title);
        let model = reported.and_then(|reported| reported.model.as_deref());
        lines.extend(model.or(kind).map(|says| Line {
            sign: sign.view(None, false, theme),
            says: says.to_owned(),
        }));
        // Of a tab: for which agent it is.
        let whose = row.beside.as_deref();
        let whose = whose.filter(|_| matches!(about, About::Tab(_)));
        lines.extend(whose.map(|whose| line(&FOR, whose, theme)));
        // The other panes of its tab. One that waits or failed says so, with the sign of its state.
        lines.extend(row.with.iter().map(|one| {
            let urgent = one.urgent();
            let state = urgent.and_then(|status| Some((status, sidebar::state(status, theme)?)));
            let (sign, says) = match state {
                Some((status, sign)) => (sign, format!("{}: {}", agent::word(status), one.name)),
                None => (one.sign.view(None, false, theme), one.name.clone()),
            };
            Line { sign, says }
        }));
        let machine = &self.machines[at.0];
        lines.push(line(sidebar::sign_of_machine(at), &machine.name[..], theme));
        // Why its machine is quiet.
        let trouble = row.under.as_ref().and_then(sidebar::Place::help);
        lines.extend(trouble.map(|says| line(sidebar::sign_of_machine(at), says, theme)));
        let folder = path(&pane.folder);
        let folder = footer::in_home(&folder.to_string_lossy(), home(at).as_deref());
        lines.push(line(&FOLDER, folder, theme));
        lines.extend(branch.map(|branch| line(&BRANCH, branch, theme)));
        Some(Says {
            title,
            subtitle,
            lines,
            has_pair: false,
        })
    }
}

fn needs_you(count: usize) -> String {
    match count {
        1 => "1 needs you".to_owned(),
        count => format!("{count} need you"),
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
    use crate::bottom::Bottom;
    use crate::link::Work;
    use crate::machine::At;
    use crate::sidebar::tests::{status, task, works};
    use crate::window::tests::{machine, project, tab};
    use kea_client::Layout;
    use serde_json::json;
    use std::collections::HashSet;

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
    fn each_fact_of_an_agent_is_a_line_below_its_name_and_its_task() {
        let mut helper = tab(2, &[2]);
        helper.name = Some("prices".to_owned());
        let mut shop = project(1, "shop", vec![tab(1, &[1]), helper]);
        shop.orchestrator = Some(PaneId(1));
        // The row has the logo of Pi, so the card does not name it.
        let pi = |pane, state| status(pane, json!({"state": state, "app": "pi", "since": 0}));
        let mut shows = task(1, 1, works(2));
        shows.title = "Show prices with tax".to_owned();
        let work = Work {
            projects: vec![shop],
            statuses: vec![pi(1, "idle"), pi(2, "working")],
            tasks: vec![shows],
            ..Work::default()
        };
        let machines = [machine("pc", work)];
        let listed = sidebar::listed(
            &machines,
            None,
            &Bottom::default(),
            &HashSet::new(),
            true,
            0,
        );
        let card = Card {
            machines: &machines,
            rows: &listed.rows,
            time: 14 * 60,
            width: 1000.0,
        };
        let row = (listed.rows.iter())
            .find(|row| row.name == "prices")
            .unwrap();
        let about = About::of(row.is).unwrap();
        let says = card.says(about, row, Some("main"), |_| None, &Theme::default());
        let says = says.unwrap();
        assert_eq!(says.title, "prices");
        assert_eq!(says.subtitle.as_deref(), Some("Show prices with tax"));
        let lines: Vec<_> = says.lines.iter().map(|line| &line.says[..]).collect();
        assert_eq!(lines, ["Working, 14 min", "pc", "/", "main"]);
    }

    #[test]
    fn the_card_of_a_project_names_the_computers_where_something_of_it_runs() {
        let named = |here: &Project, there: &Project| {
            let work = |project: &Project| Work {
                projects: vec![project.clone()],
                ..Work::default()
            };
            let machines = [machine("pc", work(here)), machine("mac", work(there))];
            let listed = sidebar::listed(
                &machines,
                None,
                &Bottom::default(),
                &HashSet::new(),
                true,
                0,
            );
            let card = Card {
                machines: &machines,
                rows: &listed.rows,
                time: 0,
                width: 1000.0,
            };
            let row = &listed.rows[0];
            let about = About::of(row.is).unwrap();
            let says = card.says(about, row, None, |_| None, &Theme::default());
            let lines = says.unwrap().lines.into_iter().map(|line| line.says);
            lines.collect::<Vec<_>>()
        };
        let of_account = |tabs| {
            let mut shop = project(1, "shop", tabs);
            shop.place = kea_client::Place::Cloud { id: "a".into() };
            shop
        };
        let empty = of_account(Vec::new());
        let runs = of_account(vec![tab(1, &[1])]);
        let mut hides = of_account(Vec::new());
        hides.hidden = crate::window::tests::hidden(&[2]);
        let mut ended = runs.clone();
        let Layout::Pane(pane) = &mut ended.tabs[0].layout else {
            unreachable!()
        };
        let Content::Terminal(terminal) = &mut pane.content else {
            unreachable!()
        };
        terminal.state = Life::Ended(kea_client::Exit::Code(0));
        assert_eq!(named(&empty, &runs), ["mac"]);
        assert_eq!(named(&runs, &hides), ["mac, pc"]);
        // The one of the orchestrator comes first.
        let mut leads = runs.clone();
        leads.orchestrator = Some(PaneId(1));
        assert_eq!(named(&leads, &hides), ["pc, mac"]);
        assert!(named(&empty, &ended).is_empty());
        // A local one says its computer, also with nothing that runs.
        let local = project(1, "shop", Vec::new());
        assert_eq!(named(&local, &empty)[0], "pc");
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
