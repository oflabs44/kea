//! The sidebar: the projects of all machines, their tabs, and how many panes are hidden. What it shows comes from
//! the state of each server. What a machine had when its connection ended stays, dimmed, and the machine has a row
//! at the end that says so. What is folded and in which order it stands, the server of this machine keeps.

use std::borrow::Cow;
use std::collections::HashSet;
use std::process::Command;

use kea_client::theme::mix;
use kea_client::{
    FooterWord, Guest, Owner, Pane, PaneId, PaneStatus, ProgramStatus, Project, ProjectId,
    ProjectKey, Question, QuestionId, Section, Tab, TabId,
};
use kea_term::Rgb;
use rune::text::measure;
use rune::{
    Current, Cursor, Easing, El, Icon, LoopSpec, PayloadHover, PointerEvent, ScrollSpec, TextStyle,
    Tx, col, el, icon, memo, row, spacer, text, tok,
};

use crate::about::{self, About};
use crate::agent::{self, DOT, Files, Sign, word};
use crate::bottom::Bottom;
use crate::closing::Closes;
use crate::command::Action;
use crate::draw::rgb;
use crate::footer::{self, short};
use crate::ground;
use crate::layout::{self, EDGE, LINE, OVER, ROW, Rect, SIGN, STEP, TITLE, place, round};
use crate::link::{Server, Work};
use crate::machine::{At, HERE, Machine, On, works};
use crate::order::Did;
use crate::panel::{Choice, Lists};
use crate::team::{self, Agent, LEAD, Of, Part, Stands, Teams, shown};
use crate::theme::Theme;
use crate::tools::{self, Names, Tool};
use crate::window::{Window, cross};

pub const WIDTH: f32 = 272.0;
/// The foot, with the buttons of the window.
const FOOT: f32 = 48.0;
/// The line where a project lands.
const MARK: f32 = 2.0;
/// Below everything, for a sidebar that scrolls.
const END: f32 = 16.0;
/// Between the list and the projects at the bottom.
const ABOVE_BOTTOM: f32 = 16.0;
/// Between those that are fixed to the top and the list, with the room above the list.
const BELOW_TOP: f32 = 10.0;
/// Between the last row at the bottom and the line above the foot: as much as is above the icons of the foot.
const ABOVE_FOOT: f32 = (FOOT - tools::SIZE) / 2.0 - BETWEEN;

pub static FOLDED: Icon = Icon::svg(
    "folded",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m6 4 4 4-4 4"/></svg>"#,
);
pub static OPEN: Icon = Icon::svg(
    "open",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m12 6-4 4-4-4"/></svg>"#,
);
/// The client does not know the system of another machine, so each one has this sign.
pub static MACHINE: Icon = Icon::svg(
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

/// The box of a sign, and the space after it.
const BOX: f32 = SIGN + 2.0 * OVER;
const GAP: f32 = STEP - OVER;
/// The room beside the ground of a row, and inside of it.
pub const SIDE: f32 = 8.0;
/// Between two rows. [`APART`] more comes after the rows of an open project, and after the helpers of an orchestrator.
pub const BETWEEN: f32 = 2.0;
pub const APART: f32 = 10.0;
/// How strong the sign of a tab without an agent is.
const QUIET: f32 = 0.55;
/// In the trial with small signs: the place of one, and at most so many.
const SMALL: f32 = 22.0;
const MOST_SIGNS: usize = 3;
/// From the right edge of the row to the last sign, so that it stands below the state.
const SIGNS_RIGHT: f32 = 6.0;
/// In the trial with a stack: how far a card behind is further in, and lower.
const EDGE_IN: f32 = 5.0;
const EDGE_BELOW: f32 = 2.5;
const INSIDE: f32 = 2.0;
/// The size of the sign of a state. Without one, its place stays free, so that the machines stand below each other.
const STATE: f32 = 10.0;
/// So far the cross in its place reaches over each side of it.
const OVER_STATE: f32 = (layout::SMALL_BUTTON - STATE) / 2.0;
/// A row that says its computer has two lines: the first one in its top [`FIRST`], and the computer below the name.
pub const TWO: f32 = 50.0;
pub const FIRST: f32 = 30.0;
pub const SECOND: f32 = 20.0;
/// The band of light over the name of an agent that works: how wide it is with its soft sides, and how far it goes. That
/// is the same for each name, also a short one, so that all of them are one movement.
const BAND: f32 = 40.0;
const SPAN: f32 = WIDTH - 2.0 * SIDE - SIDE - BOX - 2.0 * STEP - STATE - 12.0;
/// How long the band needs for one pass, and then the rest, in milliseconds.
const CROSS: u32 = 2000;
const REST: u32 = 4000;
/// Frames in a second while it passes. In the rest, nothing is drawn.
const RATE: f32 = 24.0;
/// So many helpers that are done have a row each.
const MOST_DONE: usize = 3;
/// The line from an orchestrator to its agents is below the middle of its sign. Their grounds begin right of it, so it
/// never crosses one.
const STEM: f32 = SIDE + BOX / 2.0 - LINE / 2.0;
const INDENT: f32 = SIDE + BOX;
/// Where the line turns to a row: from its left edge to the ground of that row. Its round corner is a picture of
/// that size, with the line across at its bottom.
const TURN: f32 = INDENT - STEM;
static ELBOW: Icon = Icon::svg(
    "elbow",
    r#"<svg viewBox="0 0 10.5 10.5"><path fill="none" stroke="currentColor" stroke-width="1" d="M.5 0V5A5 5 0 0 0 5.5 10H10.5"/></svg>"#,
);

/// How the name of an agent that works looks: as any other at rest, and a soft band of light makes it brighter, then
/// rests.
#[derive(Debug, Clone, Copy, PartialEq)]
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

    /// `room`: how wide the name can be. A longer one goes out softly, as any name.
    fn over(self, name: &str, font: TextStyle, color: Rgb, under_mouse: Rgb, room: f32) -> El {
        let (width, height) = measure(name, &[], font, None);
        let width = width.ceil().min(room.max(0.0));
        let written = |color| named(name, font, color).w(width);
        let Self::Moves { wait } = self else {
            return named(name, font, color).group_color(rgb(under_mouse));
        };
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
        let bright = written(under_mouse).absolute(0.0, 0.0);
        let bright = part().looping(slide(BAND, -SPAN)).child(bright);
        let band = part()
            .clip_fade(BAND / 2.0, 0.0, BAND / 2.0, 0.0)
            .looping(slide(-BAND, SPAN))
            .a11y_hidden()
            .child(bright);
        let base = written(color).group_color(rgb(under_mouse));
        el().size(width, height).child(base).child(band)
    }
}

/// Where a project lands.
#[derive(Debug, Clone, PartialEq, Hash)]
pub enum Landing {
    /// Above the one with this key.
    Before(ProjectKey),
    /// Below this one, the last of its section.
    After(ProjectKey),
    /// At the top of the list, or below the others that are fixed there.
    Into(Section),
}

impl Landing {
    /// `all`: those of the section. `to`: the place between them, from 0 on. `None`: it would stay where it is.
    pub fn new(
        (section, all): (Section, &[ProjectKey]),
        project: &ProjectKey,
        to: usize,
    ) -> Option<Landing> {
        let from = all.iter().position(|key| key == project);
        if from.is_some_and(|from| to == from || to == from + 1) {
            return None;
        }
        Some(match (all.get(to), all.last()) {
            (Some(next), _) => Landing::Before(next.clone()),
            (None, Some(last)) => Landing::After(last.clone()),
            (None, None) => Landing::Into(section),
        })
    }
}

/// What somebody holds a project over.
#[derive(Debug, Clone, PartialEq)]
pub enum HeldOver {
    /// The room above all projects.
    Above,
    Project(ProjectKey),
    /// The room below the last one of the section.
    End(Section),
}

/// Two panes of one tab.
static BESIDE: Icon = Icon::svg(
    "beside",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M1.75 2.75h12.5v10.5H1.75zM8 2.75v10.5"/></svg>"#,
);

static CLOUD: Icon = Icon::svg(
    "cloud",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M4.5 12.75a3 3 0 0 1-.4-5.97 4 4 0 0 1 7.8-.03 3 3 0 0 1-.4 6z"/></svg>"#,
);

/// Where a project is kept. Its row has a sign for it. The card does not say it again.
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Kept {
    Local,
    Account,
}

impl Kept {
    pub fn of(place: &kea_client::Place) -> Kept {
        match place.is_local() {
            true => Kept::Local,
            false => Kept::Account,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Kept::Local => "local",
            Kept::Account => "in your account",
        }
    }
}

/// Trial: how the sidebar shows the panes that share a tab. `KEA_TRIAL` chooses it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trial {
    /// One row for each tab, with the edges of cards behind it. The panes come out under the mouse, and stay out in the
    /// tab that the window shows.
    Stack,
    /// What is no agent is a small sign in the row. Another agent of the tab has a row right below, further in.
    Signs,
    /// All panes stand below the first one, further in, always.
    Outline,
}

pub fn trial() -> Trial {
    static TRIAL: std::sync::LazyLock<Trial> =
        std::sync::LazyLock::new(|| match std::env::var("KEA_TRIAL").as_deref() {
            Ok("stack") => Trial::Stack,
            Ok("outline") => Trial::Outline,
            _ => Trial::Signs,
        });
    *TRIAL
}

/// A pane that shares the row of another one.
#[derive(Debug, Clone, PartialEq)]
pub struct With {
    pub at: Waiting,
    pub sign: Sign,
    pub name: String,
    pub status: Option<ProgramStatus>,
    pub is_current: bool,
}

/// The ground around the rows of the tab that the window shows, when it has several.
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Shared {
    No,
    Yes { is_first: bool, is_last: bool },
}

/// How the line of the tree goes at a row. It goes down from an orchestrator, or another agent that others work for.
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Tree {
    /// Not at all: the row stands by itself, or the line begins below it.
    None,
    /// Down from the row above, and with a round corner to this one.
    On {
        is_last: bool,
        /// With more room above it.
        is_apart: bool,
    },
    /// The row belongs to the one above, in the same tab. `passes`: the line goes by at its left, to later rows.
    Within { is_deep: bool, passes: bool },
}

impl Tree {
    const ON: Tree = Tree::On {
        is_last: false,
        is_apart: false,
    };

    /// Where the ground of the row begins.
    fn indent(self) -> f32 {
        match self {
            Tree::None => 0.0,
            Tree::On { .. } | Tree::Within { is_deep: false, .. } => INDENT,
            Tree::Within { is_deep: true, .. } => 2.0 * INDENT,
        }
    }

    fn above(self) -> f32 {
        match self {
            Tree::On { is_apart: true, .. } => APART,
            Tree::None | Tree::On { .. } | Tree::Within { .. } => 0.0,
        }
    }
}

/// A line of the sidebar.
#[derive(Debug, PartialEq)]
pub struct Row<'a> {
    pub is: Is,
    pub tree: Tree,
    /// Of the row of a project only. Without one, it cannot be moved.
    pub key: Option<ProjectKey>,
    pub section: Section,
    pub name: Cow<'a, str>,
    /// Of a tab only.
    pub sign: Option<Sign>,
    /// The tab that the window shows, or the folded project that has it.
    pub is_current: bool,
    /// Of the row of a project only.
    pub kept: Option<Kept>,
    /// Of the agent in it that matters most. An open project has none, because its tabs say it.
    pub status: Option<ProgramStatus>,
    /// The orchestrator of its project is in it. Only a tab or an agent says it.
    pub leads: bool,
    /// Of all panes in it. An open project has none, as above.
    pub files: Files,
    /// Quiet, beside the name: what an agent does, or what one sees of the agents of an orchestrator.
    pub beside: Option<String>,
    /// Below the name: where it is. Each one of a team says it, and all else when that is not the machine of the
    /// person.
    pub under: Option<Place<'a>>,
    /// In the place of that: the pane whose tab it shares, when it stands apart from that one.
    pub shares: Option<String>,
    /// The other panes that this row stands for.
    pub with: Vec<With>,
    pub ground: Shared,
    /// Its machine is not connected, and the row is as it was last: so nothing jumps.
    pub is_old: bool,
    /// What its cross closes.
    pub closes: Option<Closes>,
    /// Of a project: where its plus opens a tab. `None`: nowhere, as its machine is not connected.
    pub takes_tab: Option<On<ProjectId>>,
    /// Of a project whose owner is away, or has it no more: for the pointer, with the name of that machine.
    pub gone: Option<String>,
}

/// A machine, as a row names it.
#[derive(Debug, Clone, PartialEq, Hash)]
pub struct Place<'a> {
    at: At,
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
        if matches!(server, Server::Connecting(_)) && !is_slow {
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
    pub fn help(&self) -> Option<String> {
        let trouble = self.trouble.as_ref()?;
        let says = trouble.reason.clone().unwrap_or_else(|| self.said());
        Some(match self.connects() {
            Some(_) => format!("{says}\nClick the name of the machine to try now."),
            None => says,
        })
    }

    /// The machine that a click connects with.
    fn connects(&self) -> Option<At> {
        (self.at != HERE && self.trouble.is_some()).then_some(self.at)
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
            None => sign_of_machine(self.at),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Is {
    Open(On<ProjectId>),
    Folded(On<ProjectId>),
    /// A project with no tab and no hidden pane, so there is nothing to fold.
    Bare(On<ProjectId>),
    /// With the pane that a click goes to, when others of the tab have a row of their own.
    Tab {
        id: On<TabId>,
        goes: Option<On<PaneId>>,
        main: On<PaneId>,
    },
    /// One that works for another one, or that shares its tab with one.
    Agent {
        at: Waiting,
    },
    /// How many helpers of this pane are done, when they are too many for a row each. A click lists them.
    Done(On<PaneId>),
    /// How many panes of the project no tab shows. What runs in them goes on.
    Hidden(On<ProjectId>),
}

impl Is {
    fn machine(self) -> At {
        match self {
            Is::Open(id) | Is::Folded(id) | Is::Bare(id) | Is::Hidden(id) => id.machine,
            Is::Tab { id, .. } => id.machine,
            Is::Done(id) => id.machine,
            Is::Agent { at } => match at {
                Waiting::Shown(_, pane) | Waiting::Hidden(pane) => pane.machine,
            },
        }
    }
}

pub type Member<'a> = (At, &'a Work, &'a Project);

/// A project and what stands below it: itself first, then the places for its guests on other machines. One that is not
/// local is the same project on each of them, so all of these are in one block.
pub struct Block<'a> {
    pub members: Vec<Member<'a>>,
    pub owner: Owned<'a>,
    pub stands: Standing,
    /// At the top and in the list. One at the bottom is open only while the window has it open.
    is_folded: bool,
}

/// Where a project stands in the sidebar, from the top on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    Top,
    List,
    /// Fixed to the bottom, and in the list while an agent of it works: see [`Bottom`].
    Up,
    Bottom,
}

impl Standing {
    pub fn section(self) -> Section {
        match self {
            Standing::Top => Section::Top,
            Standing::List | Standing::Up => Section::List,
            Standing::Bottom => Section::Bottom,
        }
    }
}

/// Whether the project that a block is of is in it.
#[derive(Clone, Copy)]
pub enum Owned<'a> {
    Here,
    /// All members are its guests. Its machine is not connected, or the window does not have it.
    Away(&'a Guest),
    /// The same, but its machine is there and has no such project any more.
    Removed(&'a Guest),
}

impl Block<'_> {
    /// Which project its row is of. That one folds the block.
    pub fn head(&self) -> On<ProjectId> {
        let (at, _, project) = self.members[0];
        at.on(project.id)
    }

    /// The one of the project itself, also when only its guests are here.
    pub fn name(&self) -> &str {
        match self.owner {
            Owned::Here => &self.members[0].2.name,
            Owned::Away(guest) | Owned::Removed(guest) => &guest.project.name,
        }
    }

    /// `open`: the one at the bottom that is.
    pub fn is_folded(&self, open: Option<On<ProjectId>>) -> bool {
        match self.stands {
            Standing::Top | Standing::List | Standing::Up => self.is_folded,
            Standing::Bottom => !open.is_some_and(|open| self.has(open)),
        }
    }

    /// `None`: its machine never said which one it is.
    pub fn key(&self) -> Option<ProjectKey> {
        let (_, work, project) = self.members[0];
        Some(project.key(work.machine.as_ref()?))
    }

    pub fn has(&self, project: On<ProjectId>) -> bool {
        (self.members.iter()).any(|(at, _, one)| at.on(one.id) == project)
    }
}

/// In the order of the sidebar: those at the top, and then the list as the person ordered them on this machine. Then
/// come the others: the projects of this machine, those of the other ones, and the guests of projects that no connected
/// machine has. Last are those at the bottom, also when they are up now.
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
            stands: Standing::List,
            is_folded: false,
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
            Owned::Away(other) | Owned::Removed(other) => {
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
            Some(_) => Owned::Removed(guest_of),
            None => Owned::Away(guest_of),
        })(guest));
    }
    if let Some(own) = machines.first().and_then(|own| own.server.last()) {
        let place = |block: &Block| match block.key() {
            Some(key) => key.place([&own.top, &own.order, &own.bottom]),
            None => (Section::List, usize::MAX),
        };
        for block in &mut blocks {
            block.stands = match place(block).0 {
                Section::Top => Standing::Top,
                Section::List => Standing::List,
                Section::Bottom => Standing::Bottom,
            };
            block.is_folded = block.key().is_some_and(|key| own.folded.contains(&key));
        }
        blocks.sort_by_key(place);
    }
    blocks
}

/// The same, as they stand now: those of the bottom that are up come after the list, so no other one changes its place.
pub fn standing<'a>(machines: &'a [Machine], bottom: &Bottom) -> Vec<Block<'a>> {
    let mut blocks = blocks(machines);
    for block in &mut blocks {
        if block.stands == Standing::Bottom {
            block.stands = bottom.stands(block);
        }
    }
    blocks.sort_by_key(|block| block.stands);
    blocks
}

/// The rows of all machines. `focus`: the pane that has the keys. `bottom`: where those at the bottom stand now.
/// `place`: how a row names a machine.
fn rows<'a>(
    machines: &'a [Machine],
    focus: Option<On<PaneId>>,
    bottom: &Bottom,
    seen: &HashSet<On<PaneId>>,
    place: impl Fn(At) -> Place<'a>,
) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    let is_old = |at: At| machines[at.0].server.now().is_none();
    let teams = Teams::new(machines);
    for block in standing(machines, bottom) {
        let (first, _, project) = block.members[0];
        let id = block.head();
        // Of no machine.
        let is_everywhere = !project.place.is_local();
        // The project itself, or what a guest says of the one that is not there. Where it runs, its agents and tabs say.
        let (name, gone) = match block.owner {
            Owned::Here => (&project.name, None),
            Owned::Away(guest) => (&guest.project.name, Some("not connected")),
            Owned::Removed(guest) => (&guest.project.name, Some("removed")),
        };
        let gone = gone.map(str::to_owned);
        let why = match block.owner {
            Owned::Here => None,
            Owned::Away(guest) => {
                let is_it =
                    |machine: &Machine| machine.hosts.iter().any(|host| host == short(&guest.host));
                // One that is there is another Kea with the same name.
                let known = machines.iter().position(is_it);
                let known = known.map(|at| place(At(at)));
                let trouble = known.and_then(|place| Some((place.trouble?, place.name)));
                Some(match trouble {
                    Some((Trouble { said, reason }, name)) => {
                        let says = format!("On {name}, {said}.");
                        reason.map_or(says.clone(), |why| format!("{says}\n{why}"))
                    }
                    None => format!("On {}. This window does not know it.", guest.host),
                })
            }
            Owned::Removed(guest) => Some(format!("Removed on {}.", guest.host)),
        };
        // On this machine, when the project is on several.
        let there = block.members.iter().find(|(at, ..)| !is_old(*at));
        let takes_tab = there.filter(|_| matches!(block.owner, Owned::Here));
        let head = Row {
            key: block.key(),
            section: block.stands.section(),
            takes_tab: takes_tab.map(|(at, _, project)| at.on(project.id)),
            beside: gone.clone(),
            kept: Some(Kept::of(&project.place)),
            gone: why,
            is_old: match block.owner {
                Owned::Here if is_everywhere => block.members.iter().all(|(at, ..)| is_old(*at)),
                Owned::Here => is_old(first),
                Owned::Away(_) | Owned::Removed(_) => false,
            },
            ..Row::new(Is::Open(id), name.into())
        };
        let head = Row {
            // Nobody can close what is not there.
            closes: (head.closes)
                .filter(|_| !head.is_old && !matches!(block.owner, Owned::Away(_))),
            ..head
        };
        let mut below = below(&teams, &block.members, focus, seen, &place);
        for row in &mut below {
            row.section = block.stands.section();
            row.is_old = is_old(row.is.machine());
            row.closes = row.closes.filter(|_| !row.is_old);
        }
        if below.is_empty() {
            rows.push(Row {
                is: Is::Bare(id),
                ..head
            });
            continue;
        }
        if block.is_folded(bottom.open) {
            let mut status = Vec::new();
            let mut working = 0;
            let mut all = Vec::new();
            let mut is_current = false;
            for &(at, _, project) in &block.members {
                let hidden = project.hidden.iter().map(|hidden| &hidden.pane);
                let panes: Vec<_> = project.tabs.iter().flat_map(shown).chain(hidden).collect();
                let ids = || panes.iter().map(|pane| at.on(pane.id));
                is_current |= ids().any(|pane| Some(pane) == focus);
                let known = ids().filter_map(|pane| teams.shows(pane, seen));
                let (work, rest): (Vec<_>, Vec<_>) =
                    known.partition(|status| *status == ProgramStatus::Working);
                working += work.len();
                // Those that work are a number, so only the others have a sign.
                status.extend(rest);
                all.extend(panes);
            }
            let working = (working > 0).then(|| format!("{working} working"));
            rows.push(Row {
                is: Is::Folded(id),
                beside: gone.or(working),
                is_current,
                status: status.into_iter().min_by_key(|status| rank(*status)),
                files: files(&all),
                ..head
            });
            continue;
        }
        rows.push(head);
        rows.append(&mut below);
    }
    rows
}

/// All rows below the name of a project: those of its agents and tabs, and how many panes are hidden.
fn below<'a>(
    teams: &Teams<'a>,
    block: &[Member<'a>],
    focus: Option<On<PaneId>>,
    seen: &HashSet<On<PaneId>>,
    place: &impl Fn(At) -> Place<'a>,
) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    // Where the helpers of each orchestrator end.
    let mut helpers = Vec::new();
    for Part { members, groups } in teams.parts(block) {
        let has_first = (groups.first()).is_some_and(|group| group.stands == Stands::First);
        for group in groups {
            let machine = group.machine;
            let has_team = !group.agents.is_empty();
            // Its orchestrator is in another project, or hidden. The rows below an orchestrator say all of its agents.
            let whole = |panes: &[&'a Pane], mates: &[&'a Pane]| match trial() {
                // A stack hides its other agents, so its row says their state.
                Trial::Stack => [panes, mates].concat(),
                Trial::Signs | Trial::Outline => panes.to_vec(),
            };
            let panes = whole(&group.panes, &group.mates);
            let ids: Vec<_> = panes.iter().map(|pane| machine.on(pane.id)).collect();
            let lead = ids.iter().find_map(|pane| teams.lead(*pane));
            let lead = lead.filter(|_| !has_team);
            let leads = ids.iter().any(|pane| teams.leads(*pane));
            // An orchestrator and each helper always say where they run. What else is on this machine does not.
            let is_team = has_team || leads || lead.is_some();
            let under = |at: At| (at != HERE || is_team).then(|| place(at));
            let agent = most(teams, &ids);
            let (tab, goes) = group.goes();
            let (is, name) = match (group.row, group.agent) {
                (Of::Agent, Some(pane)) => {
                    let tab = Some(group.tab);
                    let agent = Agent { machine, tab, pane };
                    (Is::Agent { at: agent.place() }, teams.name(agent).into())
                }
                (Of::Tab, _) | (_, None) => {
                    let of_tab = teams.tab_name(machine, group.tab, &group.panes);
                    let name = self::name(of_tab, group.main(), &group.panes, agent, leads);
                    let main = machine.on(group.main().id);
                    (
                        Is::Tab {
                            id: tab,
                            goes,
                            main,
                        },
                        name,
                    )
                }
            };
            let row = Row::new(is, name);
            rows.push(Row {
                tree: match group.stands {
                    Stands::Alone | Stands::First => Tree::None,
                    Stands::After => Tree::ON,
                },
                sign: Some(Sign::of(
                    &group.main().content,
                    agent.map(|agent| &agent.reported),
                )),
                is_current: focus.is_some_and(|focus| ids.contains(&focus)),
                leads,
                status: urgent(teams, seen, ids.iter().copied()),
                files: files(&panes),
                beside: lead.map(|lead| format!("for {lead}")),
                under: under(machine).filter(|_| group.beside.is_none()),
                shares: group.beside.and_then(|main| teams.called(main)),
                ..row
            });
            let seat = (machine, Some(group.tab));
            let others = (&group.panes[1..], &group.mates[..]);
            self::others(teams, &mut rows, seat, others, focus, seen);
            // Many that are done share one row. The one that has the keys keeps its own.
            let mut done = teams.done(&group);
            if done.len() <= MOST_DONE {
                done.clear();
            }
            done.retain(|agent| Some(agent.id()) != focus);
            let is_shown = |agent: &&Agent| done.iter().all(|done| done.id() != agent.id());
            for seat in (group.agents.iter()).filter(|seat| is_shown(&&seat.agent)) {
                let agent = &seat.agent;
                let (id, pane) = (agent.id(), agent.pane);
                let own: Vec<_> = std::iter::once(pane)
                    .chain(seat.with.iter().copied())
                    .collect();
                let panes = whole(&own, &seat.mates);
                let ids = || panes.iter().map(|pane| id.machine.on(pane.id));
                let reported = teams.reported(id).map(|agent| &agent.reported);
                rows.push(Row {
                    tree: Tree::ON,
                    sign: Some(Sign::of(&pane.content, reported)),
                    is_current: ids().any(|id| Some(id) == focus),
                    status: urgent(teams, seen, ids()),
                    files: files(&panes),
                    beside: teams.says(id).map(str::to_owned),
                    under: under(id.machine).filter(|_| seat.beside.is_none()),
                    shares: seat.beside.and_then(|main| teams.called(main)),
                    ..Row::new(Is::Agent { at: agent.place() }, teams.name(*agent).into())
                });
                let others = (&seat.with[..], &seat.mates[..]);
                self::others(
                    teams,
                    &mut rows,
                    (id.machine, agent.tab),
                    others,
                    focus,
                    seen,
                );
            }
            if !done.is_empty() {
                let panes: Vec<_> = done.iter().map(|agent| agent.pane).collect();
                let lead = machine.on(group.main().id);
                rows.push(Row {
                    tree: Tree::ON,
                    status: urgent(teams, seen, done.iter().map(|agent| agent.id())),
                    files: files(&panes),
                    ..Row::new(Is::Done(lead), format!("{} done", done.len()).into())
                });
            }
            if group.stands == Stands::First && has_team {
                helpers.push(rows.len());
            }
        }
        for (at, _, project) in members {
            if project.hidden.is_empty() {
                continue;
            }
            // One that has a row below its orchestrator says its state there.
            let is_here = |pane: &&Pane| !teams.is_below(block, at.on(pane.id));
            let hidden = project.hidden.iter().map(|hidden| &hidden.pane);
            let rest: Vec<_> = hidden.filter(is_here).collect();
            let name = format!("{} hidden", project.hidden.len());
            rows.push(Row {
                tree: if has_first { Tree::ON } else { Tree::None },
                status: urgent(teams, seen, rest.iter().map(|pane| at.on(pane.id))),
                files: files(&rest),
                ..Row::new(Is::Hidden(at.on(project.id)), name.into())
            });
        }
    }
    let mut goes_on = false;
    for (nth, row) in rows.iter_mut().enumerate().rev() {
        match &mut row.tree {
            Tree::On { is_last, is_apart } => {
                (*is_last, *is_apart) = (!goes_on, helpers.contains(&nth));
                goes_on = true;
            }
            Tree::Within { passes, .. } => *passes = goes_on,
            Tree::None => goes_on = false,
        }
    }
    // One ground goes around the rows of the tab that the window shows.
    let mut start = 0;
    while start < rows.len() {
        let is_within = |row: &&Row| matches!(row.tree, Tree::Within { .. });
        let count = 1 + rows[start + 1..].iter().take_while(is_within).count();
        let tab = &mut rows[start..start + count];
        if count > 1 && tab.iter().any(|row| row.is_current) {
            for (nth, row) in tab.iter_mut().enumerate() {
                let (is_first, is_last) = (nth == 0, nth + 1 == count);
                row.ground = Shared::Yes { is_first, is_last };
            }
        }
        start += count;
    }
    rows
}

/// The other panes of the row that was pushed last: in it, or in rows of their own right below.
fn others<'a>(
    teams: &Teams<'a>,
    rows: &mut Vec<Row<'a>>,
    (machine, tab): (At, Option<&'a Tab>),
    (with, mates): (&[&'a Pane], &[&'a Pane]),
    focus: Option<On<PaneId>>,
    seen: &HashSet<On<PaneId>>,
) {
    let Some(row) = rows.last_mut() else {
        return;
    };
    let one = |pane: &&'a Pane| {
        let agent = Agent { machine, tab, pane };
        let reported = teams.reported(agent.id()).map(|agent| &agent.reported);
        With {
            at: agent.place(),
            sign: Sign::of(&pane.content, reported),
            // Not the name of the tab.
            name: agent::title(pane, reported),
            status: teams.shows(agent.id(), seen),
            is_current: Some(agent.id()) == focus,
        }
    };
    let (with, mates) = (with.iter().map(one), mates.iter().map(one));
    let below: Vec<_> = match trial() {
        Trial::Stack => {
            row.with = with.chain(mates).collect();
            match row.is_current {
                true => std::mem::take(&mut row.with),
                false => return,
            }
        }
        Trial::Signs => {
            row.with = with.collect();
            mates.collect()
        }
        Trial::Outline => with.chain(mates).collect(),
    };
    // What has a row of its own says its state there.
    if !below.is_empty() && trial() != Trial::Signs {
        row.is_current &= !below.iter().any(|one| one.is_current);
        let own = match row.is {
            Is::Agent {
                at: Waiting::Shown(_, pane) | Waiting::Hidden(pane),
            } => Some(pane),
            Is::Tab { main, .. } => Some(main),
            _ => None,
        };
        row.status = own.and_then(|pane| teams.shows(pane, seen));
    }
    let is_deep = row.tree != Tree::None;
    rows.extend(below.into_iter().map(|one| Row {
        tree: Tree::Within {
            is_deep,
            passes: false,
        },
        sign: Some(one.sign),
        is_current: one.is_current,
        status: one.status,
        ..Row::new(Is::Agent { at: one.at }, one.name.into())
    }));
}

impl<'a> Row<'a> {
    fn new(is: Is, name: Cow<'a, str>) -> Row<'a> {
        Row {
            is,
            tree: Tree::None,
            key: None,
            section: Section::List,
            name,
            sign: None,
            is_current: false,
            status: None,
            leads: false,
            files: Files::None,
            beside: None,
            kept: None,
            under: None,
            shares: None,
            with: Vec::new(),
            ground: Shared::No,
            is_old: false,
            closes: match is {
                Is::Open(id) | Is::Folded(id) | Is::Bare(id) => Some(Closes::Project(id)),
                Is::Tab { id, .. } => Some(Closes::Row(id)),
                Is::Agent { at } => Some(Closes::Agent(match at {
                    Waiting::Shown(_, pane) | Waiting::Hidden(pane) => pane,
                })),
                Is::Done(_) | Is::Hidden(_) => None,
            },
            takes_tab: None,
            gone: None,
        }
    }
}

fn files(panes: &[&Pane]) -> Files {
    Files::of(panes.iter().map(|pane| &pane.content))
}

/// That of the tab, or of the pane with this agent, or its role, or what runs in it. `main`: see
/// [`crate::team::Group::main`].
fn name<'a>(
    of_tab: Option<&'a str>,
    main: &Pane,
    panes: &[&'a Pane],
    agent: Option<&'a PaneStatus>,
    leads: bool,
) -> Cow<'a, str> {
    let app = agent.and_then(|agent| agent.reported.app.as_deref());
    let app = app.map(agent::name);
    let of_agent = panes
        .iter()
        .find(|pane| agent.is_some_and(|agent| agent.pane == pane.id));
    let of_agent = of_agent.and_then(|pane| Some(pane.name.as_ref()?.as_str()));
    let role = leads.then_some(LEAD);
    match of_tab.or(of_agent).or(role).or(app) {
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

fn urgent(
    teams: &Teams,
    seen: &HashSet<On<PaneId>>,
    panes: impl IntoIterator<Item = On<PaneId>>,
) -> Option<ProgramStatus> {
    let all = panes.into_iter().filter_map(|pane| teams.shows(pane, seen));
    all.min_by_key(|status| rank(*status))
}

/// The agent in these panes that matters most to a person.
fn most<'a>(teams: &Teams<'a>, panes: &[On<PaneId>]) -> Option<&'a PaneStatus> {
    let agents = panes.iter().filter_map(|pane| teams.reported(*pane));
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
        for Part {
            members: own,
            groups,
        } in teams.parts(&members)
        {
            for group in groups {
                let (at, tab) = (group.machine, group.machine.on(group.tab.id));
                for pane in group.panes.iter().chain(&group.mates) {
                    add(at.on(pane.id), Waiting::Shown(tab, at.on(pane.id)));
                }
                for seat in &group.agents {
                    for pane in seat.all() {
                        add(
                            seat.machine.on(pane.id),
                            Agent { pane, ..seat.agent }.place(),
                        );
                    }
                }
            }
            for (at, _, project) in &own {
                let hidden = project.hidden.iter().map(|hidden| at.on(hidden.pane.id));
                for pane in hidden.filter(|pane| !teams.is_below(&members, *pane)) {
                    add(pane, Waiting::Hidden(pane));
                }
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

/// `focus` and `bottom`: as for [`rows`]. `is_slow`: one that still connects says so. `time`: as
/// [`crate::footer::time`].
pub fn listed<'a>(
    machines: &'a [Machine],
    focus: Option<On<PaneId>>,
    bottom: &Bottom,
    seen: &HashSet<On<PaneId>>,
    is_slow: bool,
    time: u64,
) -> Listed<'a> {
    let place = |at: At| {
        let machine = &machines[at.0];
        Place {
            at,
            name: Cow::from(&machine.name),
            trouble: Trouble::of(&machine.server, is_slow, time),
        }
    };
    let rows = rows(machines, focus, bottom, seen, place);
    let is_named = |away: &Place| {
        let mut names = rows.iter().filter_map(|row| row.under.as_ref());
        names.any(|name| name.at == away.at)
    };
    let away = (0..machines.len()).map(|at| place(At(at)));
    let away = away.filter(|place| place.trouble.is_some() && !is_named(place));
    let away = away.collect();
    Listed { rows, away }
}

/// The projects of a section, as [`Sidebar`] draws them.
struct Lines {
    lines: Vec<El>,
    height: f32,
    /// The last one is open, so more room comes below it.
    is_open: bool,
}

/// What it draws, apart from the theme.
pub struct Sidebar<'a> {
    pub listed: Listed<'a>,
    /// What the buttons of the window take at the top left. 0: they are not here.
    pub leading: f32,
    /// In the foot.
    pub tools: Vec<Tool>,
    /// What plugins say as a ring, at the other end of it.
    pub rings: Vec<FooterWord>,
    /// What is wrong with a file of the person. It stands above the foot until it is right.
    pub trouble: Option<String>,
    /// The keys for a new project. Empty: it has none.
    pub new_project: String,
    /// The room that it has.
    pub height: f32,
    /// Of the project that somebody drags.
    pub landing: Option<&'a Landing>,
    /// Somebody drags one, also where it would not move.
    pub is_dragging: bool,
    /// The order just changed, so each project moves to its new place.
    pub glides: bool,
    pub shimmer: Shimmer,
}

impl Sidebar<'_> {
    /// It is built again only when it changes, so that it costs a key nothing.
    pub fn view(&self, theme: &Theme) -> El {
        let rows = self.listed.rows.iter().map(|row| {
            let status = row.status.map(word);
            let with = row.with.iter();
            let with = with.map(|one| {
                (
                    one.at,
                    one.sign,
                    &one.name,
                    one.status.map(word),
                    one.is_current,
                )
            });
            let with: Vec<_> = with.collect();
            (
                (
                    (row.is, row.tree, row.section),
                    &row.key,
                    &row.name,
                    row.sign,
                    row.is_current,
                    row.leads,
                ),
                (status, row.files, &row.beside, &row.under, row.is_old),
                (&row.shares, with, row.ground),
                (row.takes_tab, &row.gone, row.closes.is_some(), row.kept),
            )
        });
        let rows: Vec<_> = rows.collect();
        let TextStyle { size, family, .. } = theme.font;
        // Its layers can change while its colours stay.
        let ground = &theme.ground;
        let layers = [
            ground.line,
            ground.control,
            ground.hover,
            ground.pressed,
            ground.chosen,
        ];
        let layers = layers.map(|layer| (layer.color, layer.share.to_bits()));
        let version = (
            (rows, &self.listed.away),
            (size.to_bits(), family),
            (&theme.colours, layers),
            (&self.new_project, &self.tools, &self.rings, &self.trouble),
            (self.leading.to_bits(), self.height.to_bits()),
            (self.landing, self.is_dragging, self.glides),
            // Not the wait: a band that runs goes on.
            std::mem::discriminant(&self.shimmer),
        );
        memo("sidebar", version, || self.build(theme))
    }

    /// The tree alone holds an orchestrator and what is below it together.
    fn build(&self, theme: &Theme) -> El {
        // Where the window has no buttons of its own at the left, the one of the sidebar stands there, as it does while
        // the sidebar is hidden.
        let top = row()
            .w_full()
            .h(TITLE)
            .pb(LINE)
            .items_center()
            .window_drag();
        let top = match self.leading > 0.0 {
            true => top.pr(12.0).child(spacer()).child(
                row()
                    .no_window_drag()
                    .child(tools::toggle(theme))
                    .child(self.plus(theme)),
            ),
            false => top
                .px(STEP)
                .child(el().no_window_drag().child(tools::toggle(theme)))
                .child(spacer())
                .child(el().no_window_drag().child(self.plus(theme))),
        };
        // The room above them is the top.
        let top = takes(top, HeldOver::Above, |_| true);
        let up_to = |section| {
            let rows = &self.listed.rows;
            rows.partition_point(|row| row.section <= section)
        };
        let (rest, bottom) = self.listed.rows.split_at(up_to(Section::List));
        let (first, list) = rest.split_at(up_to(Section::Top));
        let room = self.height - TITLE - FOOT;
        let (bottom, taken) = self.bottom(bottom, room / 2.0, theme);
        let Lines {
            mut lines,
            mut height,
            is_open,
        } = self.lines(list, theme);
        if is_open && !self.listed.away.is_empty() {
            lines.push(el().h(APART));
            height += APART;
        }
        lines.extend(self.listed.away.iter().map(|away| away.view(theme)));
        height += self.listed.away.len() as f32 * (ROW + BETWEEN);
        // The list gives them what it does not need, and half of the room at least.
        let room = room - taken;
        let (first, taken) = self.top(first, (room / 2.0).max(room - SIDE - height), theme);
        // As much room below the header as beside a row.
        let rest = col().w_full().grow(1.0).min_h(0.0).pt(SIDE).key("projects");
        let rest = rest
            .children(lines)
            .on_wheel(|s: &mut Window, _, _: &mut Tx| {
                s.peek.close();
                false
            });
        // The room below them is the end of the list.
        let rest = takes(rest, HeldOver::End(Section::List), |_| true);
        let rest = rest.children(self.mark(Section::List, theme));
        // With an area that scrolls, Rune draws the whole window again for each key.
        // Nobody knows here how many lines that takes, so the rows can scroll beside it.
        let rest = match self.trouble.is_none() && SIDE + height <= room - taken {
            true => rest,
            false => rest.child(el().h(END)).scroll(ScrollSpec::default()),
        };
        // So that the first sign stands below those of the rows.
        let left = 10.0;
        let foot = row().w_full().h(FOOT).px(left).items_center();
        let foot = foot.child(tools::view(&self.tools, left, WIDTH, Names::Above, theme));
        let rings = tools::rings(&self.rings, self.tools.len(), WIDTH, left, theme);
        let foot = foot.children(rings);
        let all = col().w_full().h_full().role("navigation").label("Projects");
        let trouble = self.trouble.clone().map(|trouble| {
            let [dot, _] = footer::wrong(trouble.clone(), theme);
            let says = text(trouble.clone()).font(theme.font).color(rgb(theme.ink));
            let says = says.key("trouble").role("alert").label(trouble);
            row()
                .w_full()
                .px(EDGE)
                .py(STEP)
                .gap(STEP)
                .items_start()
                // The dot stands in the middle of the first line.
                .child(dot.mt((theme.font.line_height - DOT) / 2.0))
                .child(says.wrap().min_w(0.0).grow(1.0))
        });
        // Also the foot takes a project: below all others is the bottom.
        let bottom = col().w_full().children(bottom).child(foot);
        let bottom = takes(bottom, HeldOver::End(Section::Bottom), |_| true);
        let all = all.child(top).children(first);
        all.child(rest).children(trouble).child(bottom)
    }

    /// The projects that are fixed to the top, and how much of the height they take: `most` at most. While somebody holds
    /// the first one there, it is an empty place.
    fn top(&self, rows: &[Row], most: f32, theme: &Theme) -> (Option<El>, f32) {
        let all = col().w_full().pt(SIDE).key("top");
        if rows.is_empty() {
            let lands = self.landing == Some(&Landing::Into(Section::Top));
            let place = lands.then(|| all.px(SIDE).child(empty_place(theme)));
            return (place, if lands { SIDE + ROW } else { 0.0 });
        }
        let Lines { lines, height, .. } = self.lines(rows, theme);
        let height = SIDE + height;
        let most = most - BELOW_TOP;
        let (all, height) = match height <= most {
            true => (all.children(lines), height),
            false => {
                let all = all.children(lines).h(most);
                (all.scroll(ScrollSpec::default()), most)
            }
        };
        // Outside the area that scrolls, so it stays.
        let all = col().w_full().pb(BELOW_TOP).child(all);
        (Some(all), height + BELOW_TOP)
    }

    /// The projects at the bottom with the line below them, and how much of the height they take. The rows take `most`
    /// at most. While somebody drags one and there is none, it is an empty place.
    fn bottom(&self, rows: &[Row], most: f32, theme: &Theme) -> (Option<El>, f32) {
        let all = col().w_full().key("bottom");
        if rows.is_empty() {
            let all = all.px(SIDE).pb(BETWEEN).child(empty_place(theme));
            let all = all.children(self.mark(Section::Bottom, theme));
            return match self.is_dragging {
                true => (Some(all), ROW + BETWEEN),
                false => (None, 0.0),
            };
        }
        let Lines { lines, height, .. } = self.lines(rows, theme);
        let all = all.children(lines);
        // The line is part of what the bottom takes.
        let most = most - ABOVE_FOOT - LINE;
        let (all, height) = match height <= most {
            true => (all, height),
            false => (all.h(most).scroll(ScrollSpec::default()), most),
        };
        // Below the area that scrolls, so it stays.
        let line = ground::across(theme).mt(ABOVE_FOOT);
        let all = col().w_full().child(all.mt(ABOVE_BOTTOM)).child(line);
        (Some(all), ABOVE_BOTTOM + height + ABOVE_FOOT + LINE)
    }

    /// Projects with all their rows.
    fn lines(&self, mut rest: &[Row], theme: &Theme) -> Lines {
        // The key of each project, and what stands below its name.
        let mut projects: Vec<(Option<&ProjectKey>, Vec<El>)> = Vec::new();
        let mut height = 0.0;
        let mut is_open = false;
        // Rows stand below the orchestrator before this one.
        let mut has_team = false;
        while let [first, after @ ..] = rest {
            let is_below = |row: &&Row| row.tree != Tree::None;
            let count = after.iter().take_while(is_below).count();
            let (team, others) = rest.split_at(1 + count);
            rest = others;
            if first.is_head() {
                projects.push((first.key.as_ref(), Vec::new()));
            }
            let above = if first.is_head() && is_open || first.leads && has_team {
                APART
            } else {
                0.0
            };
            has_team = count > 0;
            if first.is_head() {
                is_open = matches!(first.is, Is::Open(_));
            }
            let line = mix(theme.quiet, theme.surface, 0.45);
            let rows = team.iter().map(|row| row.view(theme, line, self.shimmer));
            let rows = col()
                .mx(SIDE)
                .mt(above)
                .mb(BETWEEN)
                .gap(BETWEEN)
                .children(rows);
            if let Some((_, all)) = projects.last_mut() {
                all.push(rows);
            }
            let high = |row: &Row| row.tree.above() + row.height() + BETWEEN;
            height += above + team.iter().map(high).sum::<f32>();
        }
        let projects = projects.into_iter();
        let lines = projects.map(|(key, rows)| self.project(key, rows, theme));
        Lines {
            lines: lines.collect(),
            height,
            is_open,
        }
    }

    /// The line where a project lands in a section that has none.
    fn mark(&self, section: Section, theme: &Theme) -> Option<El> {
        let lands = self.landing == Some(&Landing::Into(section));
        lands.then(|| mark(Some(0.0), None, theme))
    }

    /// With the line where the one that somebody drags lands.
    fn project(&self, key: Option<&ProjectKey>, rows: Vec<El>, theme: &Theme) -> El {
        let all = col().w_full().children(rows);
        let Some(key) = key else {
            return all;
        };
        let line = match self.landing {
            Some(Landing::Before(next)) if next == key => Some((Some(0.0), None)),
            Some(Landing::After(last)) if last == key => Some((None, Some(0.0))),
            _ => None,
        };
        let line = line.map(|(top, bottom)| mark(top, bottom, theme));
        let all = all.key(place_of(key));
        // In the window, all is there at once (`instant_changes`).
        let all = match self.glides {
            true => all.animated_changes().frame_motion(tok::motion::SNAP),
            false => all,
        };
        let over = HeldOver::Project(key.clone());
        takes(all, over, |at| at.y > at.h / 2.0).children(line)
    }

    fn plus(&self, theme: &Theme) -> El {
        let help = match &self.new_project[..] {
            "" => "New project".to_owned(),
            keys => format!("New project, {keys}"),
        };
        let sign = icon(&agent::PLUS, layout::icon::FULL).color(rgb(theme.quiet));
        el().key("new-project-plus")
            .role("button")
            .label("New project")
            .help(help)
            .cursor(Cursor::Pointer)
            .size(layout::BUTTON, layout::BUTTON)
            .center()
            .hover_group()
            .radius(round::CONTROL)
            .hover_fill(ground::hover(theme))
            .on_press(|s: &mut Window, tx: &mut Tx| {
                s.does(Did::Chose(Choice::Act(Action::NewProject)), tx);
            })
            .child(sign.group_color(rgb(theme.ink)))
    }
}

/// The small sign of a machine and what one says of it.
pub fn on_machine(sign: &'static Icon, says: &str, theme: &Theme) -> El {
    row()
        .items_center()
        .gap(GAP)
        .child(icon(sign, layout::icon::TINY).color(rgb(theme.quiet)))
        .child(named(says, theme.font, theme.quiet))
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
    /// As a row of its own.
    fn view(&self, theme: &Theme) -> El {
        let sign = icon(self.sign(), layout::icon::FULL).color(rgb(theme.quiet));
        let line = row()
            .key(format!("machine-{}", self.at.0))
            .label(self.said())
            .help(self.help().unwrap_or_default())
            .mx(SIDE)
            .mb(BETWEEN)
            .h(ROW)
            .radius(round::CONTROL)
            .items_center()
            .gap(STEP)
            .px(SIDE)
            .child(el().size(BOX, BOX).center().child(sign))
            .child(named(&self.name, theme.font, theme.quiet));
        let line = match self.connects() {
            Some(_) => line.hover_fill(ground::hover(theme)),
            None => line,
        };
        self.pressed(line)
    }
}

/// The row of a project, which goes with the mouse.
fn dragged(row: El, key: &ProjectKey, name: &str) -> El {
    let name = name.to_owned();
    let row = row.drag_payload(key.clone());
    row.drag_preview(move |s: &Window| {
        let theme = &s.theme;
        let name = named(&name, theme.group, theme.ink);
        let card = rune::row().w_full().h_full().px(SIDE).items_center();
        let card = card.radius(round::CONTROL).fill(rgb(theme.floats));
        ground::lifted(ground::outlined(card, theme), theme).child(name)
    })
}

/// The key of a project with all its rows.
pub fn place_of(project: &ProjectKey) -> String {
    format!("place-{}", String::from(project.clone()))
}

/// Where a project can land in a section that has none.
fn empty_place(theme: &Theme) -> El {
    let place = el().w_full().h(ROW).radius(round::CONTROL);
    place.fill(ground::control(theme))
}

/// Where a project lands: at the top or the bottom of what this is in.
fn mark(top: Option<f32>, bottom: Option<f32>, theme: &Theme) -> El {
    let line = el().key("landing").h(MARK).radius(MARK / 2.0);
    line.pin(Some(SIDE), top, Some(SIDE), bottom)
        .fill(rgb(theme.active))
}

/// Lets a dragged project land here. `is_below`: at which side of a project, by the place of the mouse in `area`.
fn takes(area: El, over: HeldOver, is_below: fn(&PointerEvent) -> bool) -> El {
    let drops_at = over.clone();
    area.on_payload_hover(move |s: &mut Window, hover: &PayloadHover, _| {
        let project = hover.downcast_ref::<ProjectKey>();
        let landing = (project.zip(hover.point()))
            .and_then(|(project, at)| s.lands(project, &over, is_below(&at)));
        s.landing = project.cloned().zip(landing);
    })
    .on_payload_drop_as(move |s: &mut Window, project: &ProjectKey, at, _| {
        if let Some(landing) = s.lands(project, &drops_at, is_below(&at)) {
            s.move_project(project, landing);
        }
    })
}

/// As wide as the sign of a tab.
pub fn sign_of_page(sign: &'static Icon, color: Rgb) -> El {
    let sign = icon(sign, layout::icon::FULL).color(rgb(color));
    el().size(BOX, BOX).center().child(sign)
}

impl Row<'_> {
    fn is_head(&self) -> bool {
        matches!(self.is, Is::Open(_) | Is::Folded(_) | Is::Bare(_))
    }

    /// Below the name of an agent: its task, with what it wants of the person. The sign at the right says the rest.
    fn task(&self) -> Option<String> {
        let Some(status @ ProgramStatus::Blocked { kind }) = self.status else {
            return self.beside.clone();
        };
        match (kind, &self.beside) {
            (None, Some(task)) => Some(task.clone()),
            (Some(_), Some(task)) => Some(format!("{}: {task}", word(status))),
            (_, None) => Some(word(status).to_owned()),
        }
    }

    fn has_two(&self) -> bool {
        self.under.is_some() || self.shares.is_some()
    }

    fn height(&self) -> f32 {
        if self.has_two() { TWO } else { ROW }
    }

    /// The height of its first line, which its sign, name, and state stand in the middle of.
    fn first(&self) -> f32 {
        if self.has_two() { FIRST } else { ROW }
    }

    /// At the right end of the first line, the same in each row: how the agent does.
    fn end(&self, theme: &Theme) -> El {
        let state = self.status.and_then(|status| state(status, theme));
        // The cross takes the place of the state, so nothing moves.
        let closes = self.closes.map(|closes| self.cross(closes, theme));
        let state = state.map(|state| match closes {
            Some(_) => state.group_opacity(1.0, 0.0),
            None => state,
        });
        let place = el().size(STATE, STATE).ml(STEP).center();
        place.children(state).children(closes)
    }

    /// The second line: its computer, from `left` on, where the name begins.
    fn computer(&self, left: f32, theme: &Theme) -> Option<El> {
        let line = row().absolute(left, TWO - SECOND - 6.0);
        let line = line.size(WIDTH - 2.0 * SIDE - left - 12.0, SECOND);
        if let Some(main) = &self.shares {
            let sign = icon(&BESIDE, layout::icon::TINY).color(rgb(theme.quiet));
            let name = named(&format!("beside {main}"), theme.font, theme.quiet);
            let at = row().h(SECOND).min_w(0.0).items_center().gap(GAP);
            return Some(line.child(at.child(sign).child(name)));
        }
        let under = self.under.as_ref()?;
        let sign = icon(under.sign(), layout::icon::TINY).color(rgb(theme.quiet));
        let name = named(&under.name, theme.font, theme.quiet);
        let at = row().h(SECOND).shrink().min_w(0.0).items_center().gap(GAP);
        let at = under.pressed(at.label(under.said()).child(sign).child(name));
        Some(line.child(at))
    }

    /// Under the mouse, or when it has the keys.
    fn cross(&self, closes: Closes, theme: &Theme) -> El {
        let (does, key) = match closes {
            Closes::Row(tab) | Closes::Tab(tab) => ("Close", tab_key(tab)),
            Closes::Agent(pane) => ("Close", agent_key(pane)),
            Closes::Project(id) | Closes::Archive(id) => {
                ("Remove", format!("project-{}-{}", id.machine.0, id.id.0))
            }
        };
        let key = format!("close-{key}");
        // It closes all that the row stands for, so it names that.
        let with = self.with.iter().map(|one| format!(", {}", one.name));
        let says = format!("{does} {}{}", self.name, with.collect::<String>());
        let cross = cross(says.clone(), false, theme);
        let cross = match self.with.is_empty() {
            true => cross,
            false => cross.help(says),
        };
        cross
            .key(key.clone())
            .role("button")
            .focusable(true)
            .group_focus_within(key)
            .focus_ring(2.0, 0.0, rgb(theme.active))
            .absolute(-OVER_STATE, -OVER_STATE)
            .on_press(move |s: &mut Window, tx: &mut Tx| {
                // Else the cross stays there when the mouse is gone.
                tx.blur();
                s.click_to_close(closes, tx);
            })
    }

    /// As it was last, because its machine is away. The machine beside it stays easy to read.
    fn aged(&self, part: El) -> El {
        part.opacity(if self.is_old { 0.5 } else { 1.0 })
    }

    /// The name of a tab or an agent, which begins `left` from the edge of the row. One that is known to work moves.
    fn written(&self, left: f32, font: TextStyle, ink: Rgb, shimmer: Shimmer, theme: &Theme) -> El {
        if self.status != Some(ProgramStatus::Working) {
            return named(&self.name, font, ink).group_color(rgb(theme.ink));
        }
        // After the name: the sign of its files, the state, and the edge.
        let room = WIDTH
            - 2.0 * SIDE
            - left
            - self.files.width()
            - if self.has_two() {
                0.0
            } else {
                self.signs_width()
            }
            - STEP
            - STATE
            - 12.0;
        // Also a chosen one starts from the colour at rest, so that the light can be seen on it.
        shimmer.over(&self.name, font, resting(theme), theme.ink, room)
    }

    /// `line`: the colour of the line of the tree.
    fn view(&self, theme: &Theme, line_colour: Rgb, shimmer: Shimmer) -> El {
        let under = match self.is {
            Is::Agent { .. } => self.task(),
            _ => self.beside.clone(),
        };
        let place = self.under.as_ref().map(Place::said);
        let mut label = self.name.to_string();
        for more in [
            self.leads.then_some("orchestrator"),
            self.status.map(word),
            under.as_deref(),
            place.as_deref(),
            self.kept.map(Kept::word),
        ] {
            label.extend(more.map(|more| format!(", {more}")));
        }
        let line = row()
            .label(label + self.files.word())
            .h(self.height())
            .mt(self.tree.above())
            .pr(12.0)
            .pb(self.height() - self.first())
            .items_center()
            .hover_group();
        // That of a project can be dragged, so it waits until the button is up.
        let line = match self.is_head() {
            true => line,
            false => line.press_on_down(),
        };
        let line = match self.closes {
            Some(closes) => line.on_middle_press(move |s: &mut Window, tx: &mut Tx| {
                s.click_to_close(closes, tx);
            }),
            None => line,
        };
        // Its ground is a part of its own: in the tree it leaves the line at its left free, and the whole row takes
        // the mouse. A folded project has what the window shows.
        let is_chosen = self.is_current && !matches!(self.is, Is::Open(_));
        let left = self.tree.indent();
        let back = el().absolute(left, 0.0).radius(round::CONTROL);
        let back = back.size(WIDTH - 2.0 * SIDE - left, self.height());
        let back = match is_chosen {
            true => back.fill(ground::chosen(theme)),
            false => back.fill(ground::hover(theme)).group_opacity(0.0, 1.0),
        };
        let line = line
            .children(self.around(left, theme))
            .children(self.stack(left, theme));
        let line = line.child(back);
        let line = match is_chosen {
            true => line.current(Current::Page),
            false => line,
        };
        let trouble = self.under.as_ref().and_then(Place::help);
        let help: Vec<_> = [self.gone.clone(), trouble].into_iter().flatten().collect();
        let line = match help.is_empty() {
            true => line,
            false => line.help(help.join("\n")),
        };
        let line = match About::of(self.is) {
            Some(row) => about::watches(line, row),
            None => line,
        };
        // The chosen one has the full ink, and the others stand back a little.
        let ink = match is_chosen {
            true => theme.ink,
            false => resting(theme),
        };
        // Where the name begins.
        let words = left + SIDE + BOX + STEP;
        let line = line.children(self.line(line_colour).into_iter().flatten());
        match self.is {
            Is::Open(id) | Is::Folded(id) | Is::Bare(id) => {
                let is_open = matches!(self.is, Is::Open(_));
                let line = match &self.key {
                    Some(key) => dragged(line, key, &self.name),
                    None => line,
                };
                let line = line
                    .key(format!("project-{}-{}", id.machine.0, id.id.0))
                    .pl(SIDE);
                // Nothing to fold: no arrow.
                let line = match self.is {
                    Is::Bare(_) => line,
                    _ => line
                        .expanded(is_open)
                        .on_press(move |s: &mut Window, tx: &mut Tx| s.turn_project(id, tx)),
                };
                line.child(self.aged(self.heading(theme)))
                    .child(self.new_tab(theme))
                    .child(self.end(theme))
            }
            Is::Tab { id, goes, .. } => {
                let line = line.key(tab_key(id));
                let line = line.on_press(move |s: &mut Window, tx: &mut Tx| s.click(id, goes, tx));
                self.filled(line, ink, shimmer, theme)
            }
            Is::Agent { at } => {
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
                self.filled(line, ink, shimmer, theme)
            }
            Is::Done(id) => {
                let name = named(&self.name, theme.font, theme.quiet);
                line.key(format!("done-{}-{}", id.machine.0, id.id.0))
                    .pl(words)
                    .on_press(move |s: &mut Window| s.find(Lists::Done(id)))
                    .child(self.aged(name.grow(1.0)))
                    .children(self.files.view(theme))
                    .child(self.end(theme))
            }
            Is::Hidden(id) => {
                let name = self.aged(named(&self.name, theme.font, theme.quiet));
                line.key(format!("hidden-{}-{}", id.machine.0, id.id.0))
                    .pl(words)
                    .on_press(move |s: &mut Window| s.find(Lists::Hidden(id)))
                    .child(name.grow(1.0))
                    .children(self.files.view(theme))
                    .child(self.end(theme))
            }
        }
    }

    /// The sign, the name, and the state of a tab or an agent.
    fn filled(&self, line: El, ink: Rgb, shimmer: Shimmer, theme: &Theme) -> El {
        let left = self.tree.indent() + SIDE;
        let words = left + BOX + STEP;
        // Agents stay in front of what is none.
        let sign = self.sign.map(|sign| {
            let strength = if sign.is_agent() { 1.0 } else { QUIET };
            let sign = sign.view(self.status, true, theme).opacity(strength);
            self.aged(row().mr(STEP).child(sign))
        });
        let name = self.written(words, theme.name, ink, shimmer, theme);
        let name = row().grow(1.0).min_w(0.0).items_center().child(name);
        line.pl(left)
            .children(sign)
            .child(self.aged(name.children(self.files.view(theme))))
            .children(self.signs(theme).filter(|_| !self.has_two()))
            .child(self.end(theme))
            .children(self.computer(words, theme))
            .children(self.signs(theme).filter(|_| self.has_two()).map(|signs| {
                let top = TWO - SMALL - 5.0;
                signs.pin(None, Some(top), Some(SIGNS_RIGHT), None)
            }))
    }

    /// The ground of the tab that the window shows, at this one of its rows.
    fn around(&self, left: f32, theme: &Theme) -> Option<El> {
        let Shared::Yes { is_first, is_last } = self.ground else {
            return None;
        };
        // All rows of the tab begin where the first one does.
        let left = if is_first { left } else { left - INDENT };
        let more = round::CONTROL;
        let above = if is_first { 0.0 } else { BETWEEN };
        let height = self.height() + above;
        // Each part shows only its own share of one round ground.
        let (top, bottom) = (
            if is_first { 0.0 } else { more },
            if is_last { 0.0 } else { more },
        );
        let ground = el()
            .absolute(0.0, -top)
            .size(WIDTH - 2.0 * SIDE - left, height + top + bottom)
            .radius(round::CONTROL)
            .fill(ground::control(theme));
        let part = el()
            .absolute(left, -above)
            .size(WIDTH - 2.0 * SIDE - left, height);
        Some(part.clip_corners([0.0; 4]).child(ground))
    }

    /// The cards of a closed stack: that of the row, and the edges of at most two behind it. They take no room.
    fn stack(&self, left: f32, theme: &Theme) -> Vec<El> {
        if trial() != Trial::Stack || self.with.is_empty() {
            return Vec::new();
        }
        let behind = self.with.len().min(2) as f32;
        let (width, height) = (WIDTH - 2.0 * SIDE - left, self.height());
        let card = |nth: f32| {
            let card = el()
                .absolute(left + nth * EDGE_IN, 0.0)
                .radius(round::CONTROL);
            let card = card.size(
                width - 2.0 * nth * EDGE_IN,
                height - (behind - nth) * EDGE_BELOW,
            );
            ground::outlined(card.fill(rgb(theme.sidebar)), theme)
        };
        (0..=behind as u8)
            .rev()
            .map(|nth| card(f32::from(nth)))
            .collect()
    }

    /// The other panes as small signs, at the right.
    fn signs(&self, theme: &Theme) -> Option<El> {
        if trial() != Trial::Signs || self.with.is_empty() {
            return None;
        }
        let all = self.with.iter().take(MOST_SIGNS).map(|one| {
            let (Waiting::Shown(_, pane) | Waiting::Hidden(pane)) = one.at;
            let strength = if one.is_current { 1.0 } else { QUIET };
            let part = el().size(SMALL, SMALL).center().radius(round::PART);
            let part = match one.is_current {
                true => part.fill(ground::chosen(theme)),
                false => part.hover_fill(ground::hover(theme)),
            };
            let urgent = one.status.filter(|status| rank(*status) < 2);
            let dot = urgent.and_then(|status| agent::dot(status, theme));
            let dot = dot.map(|dot| dot.size(5.0, 5.0).absolute(SMALL - 7.0, 2.0));
            let part = part
                .key(format!("with-{}", agent_key(pane)))
                .role("button")
                .label(one.name.clone())
                .help(one.name.clone())
                .cursor(Cursor::Pointer)
                .child(one.sign.small(theme).opacity(strength))
                .children(dot);
            match one.at {
                Waiting::Shown(tab, pane) => part
                    .press_on_down()
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.click(tab, Some(pane), tx)),
                Waiting::Hidden(_) => part,
            }
        });
        let more = self.with.len().saturating_sub(MOST_SIGNS);
        let more = (more > 0).then(|| {
            text(format!("+{more}"))
                .font(theme.font)
                .color(rgb(theme.quiet))
                .nowrap()
        });
        Some(row().ml(STEP).items_center().children(all).children(more))
    }

    fn signs_width(&self) -> f32 {
        match (trial(), self.with.len()) {
            (Trial::Stack | Trial::Outline, _) | (_, 0) => 0.0,
            (_, count) => {
                let more = if count > MOST_SIGNS { 20.0 } else { 0.0 };
                STEP + count.min(MOST_SIGNS) as f32 * SMALL + more
            }
        }
    }

    /// The panes behind the card of a stack, while the mouse rests on it. They lie over the rows below.
    pub fn fan(&self, theme: &Theme) -> Option<El> {
        if trial() != Trial::Stack || self.with.is_empty() {
            return None;
        }
        let left = self.tree.indent();
        let rows = self.with.iter().map(|one| {
            let (Waiting::Shown(_, pane) | Waiting::Hidden(pane)) = one.at;
            let row = Row {
                sign: Some(one.sign),
                status: one.status,
                ..Row::new(Is::Agent { at: one.at }, one.name.clone().into())
            };
            let line = rune::row()
                .key(format!("fan-{}", agent_key(pane)))
                .label(one.name.clone())
                .w_full()
                .h(ROW)
                .pr(12.0 - INSIDE)
                .radius(round::PART)
                .items_center()
                .hover_group()
                .hover_fill(ground::hover(theme));
            let line = match one.at {
                Waiting::Shown(tab, pane) => line
                    .press_on_down()
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.click(tab, Some(pane), tx)),
                Waiting::Hidden(_) => line,
            };
            row.filled(line, resting(theme), Shimmer::Still, theme)
                .pl(SIDE - INSIDE)
        });
        let card = col()
            .w_full()
            .px(INSIDE)
            .py(INSIDE)
            .radius(round::CONTROL)
            .fill(rgb(theme.floats));
        let card = ground::lifted(ground::outlined(card, theme), theme).children(rows);
        Some(col().w(WIDTH - 2.0 * SIDE).pl(left).child(card))
    }

    /// The line of the tree at this row: down from the row above, round the corner to the ground of this one, in the
    /// middle of its first line, and on to the next one.
    fn line(&self, colour: Rgb) -> Option<[El; 2]> {
        let is_last = match self.tree {
            Tree::On { is_last, .. } => is_last,
            Tree::Within { passes: true, .. } => {
                let down = el()
                    .absolute(STEM, -BETWEEN)
                    .size(LINE, self.height() + BETWEEN);
                return Some([down.fill(rgb(colour)), el()]);
            }
            Tree::None | Tree::Within { .. } => return None,
        };
        let above = BETWEEN + self.tree.above();
        let top = self.first() / 2.0 + LINE / 2.0 - TURN;
        let end = if is_last { top } else { self.height() };
        let down = el().absolute(STEM, -above).size(LINE, end + above);
        let turn = icon(&ELBOW, TURN).color(rgb(colour));
        Some([down.fill(rgb(colour)), turn.absolute(STEM, top)])
    }

    /// The plus of a project, under the mouse or with the keys on its row. Its room is always there, so nothing moves.
    fn new_tab(&self, theme: &Theme) -> El {
        let room = el().size(layout::SMALL_BUTTON, layout::SMALL_BUTTON);
        let Some(project) = self.takes_tab else {
            return room;
        };
        let sign = icon(&agent::PLUS, layout::icon::SMALL).color(rgb(theme.quiet));
        room.key(format!("new-tab-{}-{}", project.machine.0, project.id.0))
            .role("button")
            .label("New tab")
            .help(format!("New tab in {}", self.name))
            .cursor(Cursor::Pointer)
            .center()
            .radius(round::PART)
            .hover_fill(ground::hover(theme))
            .group_opacity(0.0, 1.0)
            .press_on_down()
            .on_press(move |s: &mut Window, tx: &mut Tx| {
                s.does(Did::Chose(Choice::NewTab(project)), tx);
            })
            .child(sign)
    }

    /// The name of a project, and what one must know of its agents, as far as there is room.
    fn heading(&self, theme: &Theme) -> El {
        let (strong, font) = (theme.group, theme.font);
        let wide = |says: &str, font| measure(says, &[], font, None).0.ceil();
        // The plus, the sign of the state, and the two signs behind the name.
        let ends = STEP + STATE + layout::SMALL_BUTTON + 2.0 * (layout::icon::TINY + GAP);
        let room = WIDTH - 2.0 * SIDE - SIDE - 12.0 - ends - wide(&self.name, strong) - STEP;
        let room = room - self.files.width();
        // That it is gone always has room, and the name gives way.
        let says = self.beside.as_ref();
        let says = says.filter(|says| self.gone.is_some() || wide(says, font) <= room);
        let says = says.map(|says| {
            let quiet = text(says.clone()).font(font).color(rgb(theme.quiet));
            quiet.nowrap().ml(STEP)
        });
        // One row at the bottom stands back behind the list.
        let name = match (self.section, self.is) {
            (Section::Bottom, Is::Folded(_) | Is::Bare(_)) if !self.is_current => {
                named(&self.name, strong, resting(theme)).group_color(rgb(theme.ink))
            }
            _ => named(&self.name, strong, theme.ink),
        };
        row()
            .grow(1.0)
            .min_w(0.0)
            .items_center()
            .child(name)
            .children(self.files.view(theme))
            .children(self.arrow(theme))
            .children(self.kept_sign(theme))
            .children(says)
    }

    /// Behind the arrow of a project: the cloud, or the computer that it is on.
    fn kept_sign(&self, theme: &Theme) -> Option<El> {
        let sign = match self.kept? {
            Kept::Local => sign_of_machine(self.is.machine()),
            Kept::Account => &CLOUD,
        };
        let sign = icon(sign, layout::icon::TINY).color(rgb(theme.quiet));
        Some(sign.ml(GAP))
    }

    /// Behind the name of a project, small. One with nothing to fold has none, and none at the bottom, where a project
    /// is only its name.
    fn arrow(&self, theme: &Theme) -> Option<El> {
        if self.section == Section::Bottom {
            return None;
        }
        let sign = match self.is {
            Is::Open(_) => &OPEN,
            Is::Folded(_) => &FOLDED,
            _ => return None,
        };
        Some(
            icon(sign, layout::icon::TINY)
                .color(rgb(theme.quiet))
                .ml(GAP),
        )
    }
}

/// How an agent does, at the right end of its row.
pub fn state(status: ProgramStatus, theme: &Theme) -> Option<El> {
    match status {
        ProgramStatus::Working => Some(agent::working(theme)),
        _ => agent::dot(status, theme),
    }
}

/// Of the row that this pane of a tab has: its own one, or that of the tab.
pub fn key(machines: &[Machine], tab: On<TabId>, pane: Option<On<PaneId>>) -> String {
    let row = pane.and_then(|pane| team::row_of(machines, pane));
    row.map_or(tab_key(tab), agent_key)
}

fn tab_key(tab: On<TabId>) -> String {
    format!("tab-{}-{}", tab.machine.0, tab.id.0)
}

fn agent_key(pane: On<PaneId>) -> String {
    format!("agent-{}-{}", pane.machine.0, pane.id.0)
}

/// The name of a tab or an agent that is not the chosen one.
pub fn resting(theme: &Theme) -> Rgb {
    mix(theme.ink, theme.quiet, 0.45)
}

pub fn named(name: &str, font: TextStyle, color: Rgb) -> El {
    let name = text(name.to_owned()).font(font).color(rgb(color));
    name.min_w(0.0).truncate_fade()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::had;
    use crate::window::tests::{hidden, machine, project, tab};
    use kea_client::{Layout, Task, Text};
    use serde_json::json;
    use std::sync::Arc;

    pub fn status(pane: u64, status: serde_json::Value) -> PaneStatus {
        let mut status = status;
        status["pane"] = json!(PaneId(pane));
        serde_json::from_value(status).unwrap()
    }

    /// The rows as short texts: what it is, its name, `*` when it is the current one, and its state.
    fn said(work: &Work, focus: u64) -> Vec<String> {
        let machines = [machine("mac", work.clone())];
        said_of(&machines, HERE.on(PaneId(focus)))
    }

    /// The person folds this project, or opens it again. `own`: of their machine.
    fn turn(own: &mut Work, project: ProjectKey) {
        match own.folded.iter().position(|key| *key == project) {
            Some(at) => drop(own.folded.remove(at)),
            None => own.folded.push(project),
        }
    }

    /// The same for one of that machine.
    fn fold(own: &mut Work, project: u64) {
        let machine = || String::from('a').repeat(32).try_into().unwrap();
        let machine = own.machine.get_or_insert_with(machine).clone();
        turn(own, ProjectKey::local(&machine, ProjectId(project)));
    }

    /// The same for a project of a machine with this letter as its ID.
    fn fold_of(own: &mut Work, machine: char, project: u64) {
        let machine = String::from(machine).repeat(32).try_into().unwrap();
        turn(own, ProjectKey::local(&machine, ProjectId(project)));
    }

    /// The same for several machines: `@` and where it is, and `~` when it is dimmed.
    fn said_of(machines: &[Machine], focus: On<PaneId>) -> Vec<String> {
        let listed = listed(
            machines,
            Some(focus),
            &Bottom::default(),
            &HashSet::new(),
            true,
            0,
        );
        let rows = listed.rows.into_iter();
        let said = rows.map(|row| {
            let is = match row.is {
                Is::Open(_) => "v",
                Is::Folded(_) => ">",
                Is::Bare(_) => "·",
                Is::Tab { .. } => "-",
                Is::Done(_) => "✓",
                Is::Agent { .. } => "-",
                Is::Hidden(_) => "+",
            };
            let tree = match row.tree {
                Tree::None => "",
                Tree::Within { .. } => "»",
                Tree::On {
                    is_last: false,
                    is_apart: false,
                } => "├",
                Tree::On {
                    is_last: true,
                    is_apart: false,
                } => "└",
                Tree::On {
                    is_last: false,
                    is_apart: true,
                } => "┆├",
                Tree::On {
                    is_last: true,
                    is_apart: true,
                } => "┆└",
            };
            // The line stands in the place of the dash.
            let is = if tree.is_empty() || is != "-" {
                format!("{tree}{is}")
            } else {
                tree.to_owned()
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
            let shares = row
                .shares
                .map_or(String::new(), |main| format!(" & {main}"));
            let with: String = row
                .with
                .iter()
                .map(|one| format!(" +{}", one.name))
                .collect();
            let old = if row.is_old { " ~" } else { "" };
            format!(
                "{is} {}{current}{leads}{state}{beside}{under}{shares}{with}{old}",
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
        let open = [
            "v shop",
            "- Checkout Asks permission +sh +sh",
            "- Pi* Working",
            "- sh",
            "+ 2 hidden Done",
        ];
        let others = ["v bar", "- sh", "· new"];
        assert_eq!(said(&work, 4), [&open[..], &others].concat());
        fold(&mut work, 1);
        let shut = ["> shop* Asks permission (1 working)"];
        assert_eq!(said(&work, 4), [&shut[..], &others].concat());
        // The person answered.
        work.statuses.remove(1);
        assert_eq!(said(&work, 6)[0], "> shop Failed (1 working)");
        // It needs the person, and no tab shows it.
        work.statuses.push(status(8, json!({ "state": "blocked" })));
        assert_eq!(said(&work, 6)[0], "> shop Needs you (1 working)");
        fold(&mut work, 1);
        assert_eq!(said(&work, 6)[1], "- Checkout Failed +sh +sh");
        assert_eq!(said(&work, 6)[4], "+ 2 hidden Needs you");
    }

    #[test]
    fn done_has_a_sign_only_while_it_is_news_for_the_person() {
        // Pane 1 leads, 2 is its helper, and nobody leads 3.
        let tabs = vec![tab(10, &[1]), tab(11, &[2]), tab(12, &[3])];
        let mut shop = project(1, "shop", tabs);
        shop.orchestrator = Some(PaneId(1));
        let done = |pane| status(pane, json!({ "state": "done" }));
        let mut work = Work {
            projects: vec![shop],
            tasks: vec![task(1, 1, works(2))],
            statuses: vec![done(1), done(2), done(3)],
            ..Work::default()
        };
        let states = |work: &Work, seen: &[u64]| {
            let machines = [machine("mac", work.clone())];
            let seen = seen.iter().map(|pane| HERE.on(PaneId(*pane))).collect();
            let listed = listed(&machines, None, &Bottom::default(), &seen, true, 0);
            let rows = listed.rows.into_iter();
            rows.map(|row| row.status).collect::<Vec<_>>()
        };
        let (news, rests) = (Some(ProgramStatus::Done), Some(ProgramStatus::Idle));
        // The project, the orchestrator, its helper, and the one that nobody leads.
        assert_eq!(states(&work, &[]), [None, news, rests, news]);
        assert_eq!(states(&work, &[1]), [None, rests, rests, news]);
        fold(&mut work, 1);
        assert_eq!(states(&work, &[1]), [news]);
        assert_eq!(states(&work, &[1, 3]), [rests]);
        // A helper that needs the person or has failed says so, also when they saw its pane.
        fold(&mut work, 1);
        for (state, sign) in [
            ("blocked", ProgramStatus::Blocked { kind: None }),
            ("error", ProgramStatus::Error),
            ("working", ProgramStatus::Working),
        ] {
            work.statuses[1] = status(2, json!({ "state": state }));
            assert_eq!(states(&work, &[1, 2, 3])[2], Some(sign));
        }
    }

    /// `from`: the pane that gave it, or 0 for the person.
    pub fn task(id: u64, from: u64, state: serde_json::Value) -> Task {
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

    pub fn works(pane: u64) -> serde_json::Value {
        json!({ "state": "working", "pane": pane })
    }

    #[test]
    fn a_project_with_nothing_below_it_has_nothing_to_fold() {
        let mut work = Work {
            projects: vec![project(1, "home", vec![])],
            ..Work::default()
        };
        fold(&mut work, 1);
        assert_eq!(said(&work, 0), ["· home"]);
    }

    #[test]
    fn a_folded_project_says_how_many_work_and_nothing_when_none_does() {
        let shop = project(1, "shop", vec![tab(10, &[1, 2]), tab(11, &[3])]);
        let states = |first: &str| {
            [(1, first), (2, first), (3, "done")]
                .map(|(pane, state)| status(pane, json!({ "state": state })))
        };
        let mut work = Work {
            projects: vec![shop],
            statuses: states("working").into(),
            ..Work::default()
        };
        fold(&mut work, 1);
        assert_eq!(said(&work, 0), ["> shop Done (2 working)"]);
        work.statuses = states("idle").into();
        assert_eq!(said(&work, 0), ["> shop Done"]);
    }

    #[test]
    fn helpers_that_are_done_share_a_row_when_they_are_many() {
        let work = |done: u64| {
            let panes: Vec<u64> = (1..=done + 2).collect();
            let mut shop = project(1, "shop", vec![tab(10, &panes)]);
            shop.orchestrator = Some(PaneId(1));
            let is_done = |pane| json!({ "state": "done", "pane": pane });
            let mut tasks = vec![task(1, 1, works(2))];
            tasks.extend((3..=done + 2).map(|pane| task(pane, 1, is_done(pane))));
            Work {
                projects: vec![shop],
                tasks,
                ..Work::default()
            }
        };
        let rows = |work: &Work, focus| said(work, focus);
        let few = rows(&work(3), 1);
        assert_eq!(few.len(), 6, "{few:?}");
        assert!(!few.iter().any(|row| row.contains('✓')), "{few:?}");
        let many = rows(&work(5), 1);
        assert_eq!(many.len(), 4, "{many:?}");
        assert!(many[3].starts_with("└✓ 5 done"), "{many:?}");
        // The one that has the keys keeps its row.
        let many = rows(&work(5), 4);
        assert_eq!(many.len(), 5, "{many:?}");
        assert!(many[4].starts_with("└✓ 4 done"), "{many:?}");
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
        let open = [
            "v shop",
            "- sh* @ mac",
            // In the tab of the one above.
            "├ sh (task 2) & sh",
            "├ sh Needs you (Merge it) @ mac",
            "├ sh (task 5) @ mac",
            "└ sh (task 8) @ mac",
            "- sh",
            "+ 1 hidden",
            "v bar",
            "- sh (for sh) @ mac",
        ];
        assert_eq!(said(&work, 1), open);
        fold(&mut work, 1);
        assert_eq!(said(&work, 4)[0], "> shop* Needs you");
        fold(&mut work, 1);
        // Its tab is closed. One has an older task of a pane that is there, and the others stand by themselves.
        work.projects[0].tabs.remove(0);
        let alone = [
            "v shop",
            "- sh @ mac",
            "├ sh (task 1) @ mac",
            "└ sh* (task 5) @ mac",
            "+ 1 hidden",
            "v bar",
            "- sh",
        ];
        assert_eq!(said(&work, 4), alone);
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
            let rows = said(&work, 9);
            rows.iter().position(|row| row.contains("[leads]"))
        };
        assert_eq!(
            [1, 2, 3, 4].map(&mut seen),
            [Some(1), Some(1), Some(1), None]
        );
    }

    /// The orchestrator 1 shares its tab with Pi (2) and a shell (3). Its helpers are 4 and 6, and 7 is a shell beside
    /// 6. Nobody leads 5, and 8 is a view that stands before all of them.
    fn led() -> Work {
        let named = |id, panes: &[u64], name: &str| {
            let mut tab = tab(id, panes);
            tab.name = Some(name.to_owned());
            tab
        };
        let tabs = vec![
            named(80, &[8], "Board"),
            tab(10, &[1, 2, 3]),
            named(40, &[4], "prices"),
            named(50, &[5], "ideas"),
            tab(60, &[6, 7]),
        ];
        let mut shop = project(1, "shop", tabs);
        shop.orchestrator = Some(PaneId(1));
        let runs =
            |pane, app: &str, state: &str| status(pane, json!({ "state": state, "app": app }));
        Work {
            projects: vec![shop],
            tasks: vec![task(1, 1, works(4)), task(2, 1, works(6))],
            statuses: vec![
                runs(1, "claude-code", "idle"),
                runs(2, "pi", "done"),
                runs(4, "claude-code", "working"),
                runs(5, "claude-code", "working"),
                runs(6, "pi", "done"),
            ],
            ..Work::default()
        }
    }

    #[test]
    fn one_line_goes_from_the_orchestrator_to_the_last_row_and_each_agent_has_one() {
        let mut work = led();
        let rows = [
            "v shop",
            "- Orchestrator* [leads] Idle @ mac +sh",
            "» Pi Done",
            "├ prices Working (task 1) @ mac",
            "├ Pi Idle (task 2) @ mac +sh",
            "┆├ Board",
            "└ ideas Working",
        ];
        assert_eq!(said(&work, 1), rows);
        // A shell has no row, so its agent has the mark. Pi has its own.
        let current = |work: &Work, pane| {
            let rows = said(work, pane);
            rows.iter().position(|row| row.contains('*'))
        };
        assert_eq!(
            [3, 2, 7].map(|pane| current(&work, pane)),
            [Some(1), Some(2), Some(4)]
        );
        // The line goes on to the row of the hidden ones.
        work.projects[0].hidden = hidden(&[9]);
        let rows = said(&work, 1);
        assert_eq!(rows[6..], ["├ ideas Working", "└+ 1 hidden"]);
        fold(&mut work, 1);
        assert_eq!(said(&work, 1), ["> shop* Done (2 working)"]);
        fold(&mut work, 1);
        // Nobody works for it: no room, as nothing stands between.
        work.tasks.clear();
        assert_eq!(said(&work, 1)[3], "├ Board");
        // Without an orchestrator, a plain list in the order of the tabs.
        work.projects[0].orchestrator = None;
        let plain = [
            "v shop",
            "- Board",
            "- Claude* Idle +sh",
            "» Pi Done",
            "- prices Working",
            "- ideas Working",
            "- Pi Done +sh",
            "+ 1 hidden",
        ];
        assert_eq!(said(&work, 1), plain);
    }

    #[test]
    fn the_name_of_a_tab_stays_with_its_agent_when_that_opens_a_terminal() {
        let mut work = led();
        // The helper 6 is in the tab 60 with the shell 7.
        work.projects[0].tabs[4].name = Some("tests-that-hang".to_owned());
        let rows = said(&work, 1);
        assert_eq!(rows[4], "├ tests-that-hang Idle (task 2) @ mac +sh");
        // Without an agent, the tab has its name.
        work.tasks.pop();
        work.statuses.pop();
        assert_eq!(said(&work, 1)[6], "└ tests-that-hang +sh");
    }

    #[test]
    fn a_click_and_the_keys_go_to_the_pane_of_a_row_and_its_cross_closes_no_other_agent() {
        let machines = [machine("mac", led())];
        let on = |pane| HERE.on(PaneId(pane));
        // The shell beside the orchestrator had the keys.
        let listed = listed(
            &machines,
            Some(on(3)),
            &Bottom::default(),
            &HashSet::new(),
            true,
            0,
        );
        let closes: Vec<_> = listed.rows[1..]
            .iter()
            .map(|row| row.closes.unwrap())
            .collect();
        let tab = |id| Closes::Row(HERE.on(TabId(id)));
        let agent = |id| Closes::Agent(on(id));
        assert_eq!(
            closes,
            [tab(10), agent(2), agent(4), agent(6), tab(80), tab(50)]
        );
        let block = &blocks(&machines)[0].members;
        let mut at = on(1);
        let steps = [0; 6].map(|_| {
            let (tab, pane) = team::step(&machines, block, Some(at), 1).unwrap();
            at = pane.unwrap_or(on(tab.id.0 / 10));
            at.id.0
        });
        assert_eq!(steps, [2, 4, 6, 8, 5, 1]);
        // The window scrolls to the row that a pane has.
        let row = |pane| key(&machines, HERE.on(TabId(10)), Some(on(pane)));
        assert_eq!([1, 2, 3].map(row), ["tab-0-10", "agent-0-2", "tab-0-10"]);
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
    fn an_agent_whose_machine_went_away_says_no_state() {
        let mut work = Work {
            projects: vec![project(1, "shop", vec![tab(10, &[1])])],
            ..Work::default()
        };
        for state in ["working", "blocked"] {
            work.statuses = vec![status(1, json!({ "state": state }))];
            let mut machines = [
                machine("mac", Work::default()),
                machine("pc", owned('b', work.clone())),
            ];
            for is_folded in [false, true] {
                if is_folded {
                    let mut own = Work::default();
                    fold_of(&mut own, 'b', 1);
                    machines[0] = machine("mac", own);
                }
                let says = |machines: &[Machine]| {
                    let rows =
                        listed(machines, None, &Bottom::default(), &HashSet::new(), true, 0).rows;
                    let mut rows = rows.iter();
                    rows.any(|row| row.status.is_some() || row.beside.is_some())
                };
                machines[1].server = Server::Known(Arc::new(owned('b', work.clone())));
                assert!(says(&machines));
                machines[1].server = lost(&machines[1]);
                assert!(!says(&machines));
            }
        }
    }

    #[test]
    fn a_lost_machine_keeps_its_rows_as_they_were_and_says_why() {
        let work = |name| Work {
            projects: vec![project(1, name, vec![tab(10, &[1])])],
            ..Work::default()
        };
        // Only the project of the other machine, which has the same number.
        let mut own = owned('a', work("shop"));
        fold_of(&mut own, 'b', 1);
        let mut machines = [machine("mac", own), machine("pc", owned('b', work("bar")))];
        let focus = Some(HERE.on(PaneId(1)));
        let said = |machines: &[Machine]| {
            let listed = listed(
                machines,
                focus,
                &Bottom::default(),
                &HashSet::new(),
                false,
                1130,
            );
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
        let tab = Is::Tab {
            id: HERE.on(TabId(10)),
            goes: None,
            main: On {
                machine: HERE,
                id: PaneId(1),
            },
        };
        let there = Is::Folded(At(1).on(ProjectId(1)));
        // Nothing jumps.
        let all = |is_old| {
            [
                (Is::Open(HERE.on(ProjectId(1))), false, None, false),
                (tab, true, None, false),
                (there, false, None, is_old),
            ]
        };
        let (rows, away, help) = said(&machines);
        assert_eq!(rows, all(false));
        assert_eq!((away, help), (Vec::new(), None));
        machines[1].server = lost(&machines[1]);
        let (rows, away, _) = said(&machines);
        assert_eq!(rows, all(true));
        // A project does not say where it is, so the machine has a row of its own.
        let own = ("pc, not connected".to_owned(), "(crossed) pc".to_owned());
        assert_eq!(away, std::slice::from_ref(&own));
        // An open one has a tab that says it: the sign, and the words for the pointer.
        let before = Work::clone(machines[0].server.last().unwrap());
        let folded = Work {
            folded: Vec::new(),
            ..before.clone()
        };
        machines[0] = machine("mac", folded);
        let open = listed(
            &machines,
            focus,
            &Bottom::default(),
            &HashSet::new(),
            false,
            1130,
        );
        assert!(open.away.is_empty());
        let help = open.rows[3].under.as_ref().and_then(Place::help);
        let help = help.unwrap();
        assert!(
            help.contains("2 min") && help.contains("no route"),
            "{help}"
        );
        machines[0] = machine("mac", before);
        // No row names it, so it has one of its own.
        machines[1].server = Server::Away {
            since: 1000,
            why: "no route".to_owned(),
            work: None,
            is_hurried: false,
        };
        let (rows, away, _) = said(&machines);
        assert_eq!(rows, all(true)[..2]);
        assert_eq!(away, [own]);
    }

    #[test]
    fn a_new_window_has_the_rows_of_before_and_its_file_says_no_more_than_they_show() {
        let folder = std::env::temp_dir().join(format!("kea-had-{}", std::process::id()));
        let [mac, mut pc] = far_team();
        let shop = &mut pc.projects[0];
        shop.folders = vec![Text::Utf8("/secret/folder".to_owned())];
        shop.notes_folder = Some(Text::Utf8("/secret/notes".to_owned()));
        shop.tabs.push(tab(90, &[91, 92]));
        let Layout::Split { parts, .. } = &mut shop.tabs.last_mut().unwrap().layout else {
            panic!("two panes");
        };
        let contents = [
            json!({ "terminal": { "program": 1, "command": "/secret/bin/fish", "state": { "running": { "pid": 1 } } } }),
            json!({ "newer": "secret" }),
        ];
        for (part, content) in parts.iter_mut().zip(contents) {
            let Layout::Pane(pane) = &mut part.layout else {
                panic!("a pane");
            };
            pane.folder = Text::Utf8("/secret/folder".to_owned());
            pane.content = serde_json::from_value(content).unwrap();
        }
        for task in &mut pc.tasks {
            task.title = "secret".to_owned();
        }
        let asks = json!({ "state": "blocked", "app": "pi", "asks": "secret", "model": "secret" });
        pc.statuses.push(status(92, asks));

        let id = pc.machine.clone().unwrap();
        let mut file = had::File::new(&folder, &id);
        file.has(&pc);
        file.ends();
        let path = folder.join(format!("{}.json", String::from(id.clone())));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("secret"), "{text}");
        let mode = std::os::unix::fs::PermissionsExt::mode(&path.metadata().unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);

        let mut machines = [machine("mac", mac), machine("pc", pc)];
        let rows = |machines: &[Machine]| {
            let listed = listed(machines, None, &Bottom::default(), &HashSet::new(), true, 0);
            let rows = listed.rows.iter();
            let rows =
                rows.map(|row| (row.is, row.tree, row.name.to_string(), row.sign, row.is_old));
            rows.collect::<Vec<_>>()
        };
        machines[1].server = lost(&machines[1]);
        let before = rows(&machines);
        assert!(before.iter().any(|row| row.4));
        let (_, work) = had::File::new(&folder, &id).read().unwrap();
        machines[1].server = Server::Connecting(Some(Arc::new(work)));
        assert_eq!(rows(&machines), before);

        had::keep_only(&folder, std::slice::from_ref(&id));
        assert!(path.exists());
        had::keep_only(&folder, &[]);
        assert!(!path.exists());
        std::fs::remove_dir(&folder).unwrap();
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
        let listed = listed(machines, None, &Bottom::default(), &HashSet::new(), true, 0);
        let rows = listed.rows.into_iter();
        rows.map(|row| match (row.under, row.beside) {
            (Some(under), _) => format!("{} @ {}", row.name, seen(&under)),
            (None, Some(beside)) => format!("{} ({beside})", row.name),
            (None, None) => row.name.into_owned(),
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

    /// A row as the window of this machine has it, outside a team on several: only those of another one say where
    /// they are.
    fn from(here: &str, row: &str) -> String {
        let row = row.replace(&format!(" @ {here}"), "");
        row.replace(&format!(" @ (crossed) {here}"), "")
    }

    #[test]
    fn a_helper_on_another_machine_stands_below_its_orchestrator() {
        let [pc, mac] = far_team();
        // The person sits at the one or at the other.
        for pc_at in [At(0), At(1)] {
            let mac_at = At(1 - pc_at.0);
            let window = |pc: &Work, mac: &Work| {
                let mut machines = vec![machine("pc", pc.clone()), machine("mac", mac.clone())];
                machines.rotate_left(pc_at.0);
                machines
            };
            let machines = window(&pc, &mac);
            let head = "v shop";
            let lead = pc_at.on(PaneId(1));
            let build = mac_at.on(PaneId(2));
            let here = if pc_at == HERE { "pc" } else { "mac" };
            // The team is on both, so each of its rows says it. The others only from elsewhere.
            let seen = [
                head.to_owned(),
                "- lead* [leads] @ pc".to_owned(),
                "├ prices (task 7) @ pc".to_owned(),
                "├ build Needs you (Merge it) @ mac".to_owned(),
                from(here, "┆├ server @ pc"),
                from(here, "└ logs @ mac"),
            ];
            assert_eq!(said_of(&machines, lead), seen);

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

            let mut machines = window(&pc, &mac);
            // Without the connection to the one or the other, nothing jumps. The keys go to what is there.
            let after = |machines: &[Machine], from| {
                let block = &super::blocks(machines)[0].members;
                team::step(machines, block, Some(from), 1).map(|(tab, _)| tab)
            };
            machines[pc_at.0].server = lost(&machines[pc_at.0]);
            let head_away = "v shop ~";
            let away = [
                head_away.to_owned(),
                "- lead [leads] @ (crossed) pc ~".to_owned(),
                "├ prices (task 7) @ (crossed) pc ~".to_owned(),
                "├ build* Needs you (Merge it) @ mac".to_owned(),
                from(here, "┆├ server @ (crossed) pc ~"),
                from(here, "└ logs @ mac"),
            ];
            assert_eq!(said_of(&machines, build), away);
            assert_eq!(after(&machines, build), Some(mac_at.on(TabId(10))));
            assert_eq!(after(&machines, on(mac_at, 1)), Some(tab));
            let next = next_waiting(&machines, Some(on(mac_at, 1)), None).map(|(to, _)| to);
            assert_eq!(next, Some(Waiting::Shown(tab, build)));
            let mut machines = window(&pc, &mac);
            machines[mac_at.0].server = lost(&machines[mac_at.0]);
            let mut away = seen.clone();
            away[3] = "├ build (Merge it) @ (crossed) mac ~".to_owned();
            away[5] = from(here, "└ logs @ (crossed) mac ~");
            assert_eq!(said_of(&machines, lead), away);
            assert_eq!(after(&machines, on(pc_at, 2)), Some(pc_at.on(TabId(30))));
            assert_eq!(next_waiting(&machines, Some(lead), None), None);
            // The connection to each one goes and comes back: the order is the same all the time.
            let names = |machines: &[Machine]| {
                let rows =
                    listed(machines, None, &Bottom::default(), &HashSet::new(), true, 0).rows;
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
            machines[pc_at.0].server = Server::Connecting(None);
            assert_eq!(names(&machines), ["shop", "logs", "build"]);

            // The project of its orchestrator is gone: it stands where the guests stand.
            let mut gone = pc.clone();
            gone.projects.clear();
            let rows = said_of(&window(&gone, &mac), lead);
            let alone = ["v shop (removed)", "- logs @ mac", "- build @ mac"];
            let alone = alone.map(|row| from(here, row));
            assert_eq!(rows, alone);

            // It asks its orchestrator back, in a task with a lower number: that one stays the head.
            let mut asked = pc.clone();
            let from = json!({ "machine": "b".repeat(32), "host": "mac-host", "pane": 2 });
            let back = json!({ "state": "working", "pane": 1, "from_there": from });
            asked.tasks.insert(0, task(2, 0, back));
            assert_eq!(said_of(&window(&asked, &mac), lead), seen);
        }
    }

    #[test]
    fn each_one_of_a_team_says_where_it_runs() {
        let mut shop = project(1, "shop", vec![tab(10, &[1]), tab(20, &[2])]);
        shop.orchestrator = Some(PaneId(1));
        let work = Work {
            projects: vec![shop],
            tasks: vec![task(7, 1, works(2))],
            ..Work::default()
        };
        let here = [machine("pc", owned('a', work.clone()))];
        assert_eq!(places(&here), ["shop", "Orchestrator @ pc", "sh @ pc"]);
        let there = [
            machine("mac", Work::default()),
            machine("pc", owned('a', work)),
        ];
        assert_eq!(places(&there), ["shop", "Orchestrator @ pc", "sh @ pc"]);
    }

    #[test]
    fn the_row_of_a_project_says_where_it_is_kept() {
        let mut cloud = project(2, "site", vec![tab(20, &[2])]);
        cloud.place = kea_client::Place::Cloud { id: "a".into() };
        let mut work = Work {
            projects: vec![project(1, "shop", vec![tab(10, &[1])]), cloud],
            ..Work::default()
        };
        let kept = |work: &Work| {
            let machines = [machine("mac", work.clone())];
            let rows = listed(
                &machines,
                None,
                &Bottom::default(),
                &HashSet::new(),
                true,
                0,
            )
            .rows;
            let kept = rows.into_iter().filter_map(|row| row.kept);
            kept.collect::<Vec<_>>()
        };
        assert_eq!(kept(&work), [Kept::Local, Kept::Account]);
        fold(&mut work, 1);
        turn(&mut work, ProjectKey::from("a".to_owned()));
        assert_eq!(kept(&work), [Kept::Local, Kept::Account]);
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
            ["shop", "lead", "tests @ pc", "site", "server @ pc"]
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
        let mut own = mac.clone();
        fold(&mut own, 1);
        let says = |machines: &[Machine]| {
            let listed = listed(machines, None, &Bottom::default(), &HashSet::new(), true, 0);
            listed.rows[0].beside.clone()
        };
        let mut work = Work::clone(machines[1].server.last().unwrap());
        work.statuses = vec![status(20, json!({ "state": "working" }))];
        let mut both = [machine("mac", own), machine("pc", work)];
        assert_eq!(says(&both).as_deref(), Some("1 working"));
        both[1].server = lost(&both[1]);
        assert_eq!(says(&both), None);
        // The person sits at the other machine, and the names go to the other rows.
        machines.reverse();
        assert_eq!(
            places(&machines),
            ["site", "server", "shop", "lead @ mac", "tests"]
        );
        // The owner is not there, and then it is there without the project.
        let first = ["site", "server"];
        machines[1].server = Server::Connecting(None);
        let away = ["shop (not connected)", "tests"];
        assert_eq!(places(&machines), [first, away].concat());
        machines[1] = machine("mac", owned('a', Work::default()));
        let removed = ["shop (removed)", "tests"];
        assert_eq!(places(&machines), [first, removed].concat());
        // What was folded without its owner stays so when that comes.
        let mut own = Work::clone(machines[0].server.last().unwrap());
        fold_of(&mut own, 'a', 1);
        machines[0] = machine("pc", own.clone());
        let count = |machines: &[Machine]| {
            let listed = listed(machines, None, &Bottom::default(), &HashSet::new(), true, 0);
            listed.rows.len()
        };
        assert_eq!(count(&machines), 3);
        machines[1] = machine("mac", mac.clone());
        assert_eq!(count(&machines), 3);
        fold_of(&mut own, 'a', 1);
        machines[0] = machine("pc", own);
        assert_eq!(count(&machines), 5);
        // With one machine alone, no name of a machine is anywhere.
        let alone = [machine("mac", mac)];
        assert_eq!(places(&alone), ["shop", "lead"]);
    }

    #[test]
    fn a_project_that_is_not_local_stands_once_and_its_rows_from_elsewhere_say_where_they_run() {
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
        assert_eq!([&*seen[0], &*seen[1], &*seen[4]], ["own", "shop", "own"]);
        assert!(
            !seen[2].contains('@') && seen[3].ends_with(" @ pc"),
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
            let own = groups.iter().flat_map(|(_, own)| own);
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
                    "- lead* [leads] @ pc",
                    "├ prices (task 7) @ pc",
                    "├ build Needs you (Merge it) @ mac",
                    "┆├ server",
                    "└ logs @ mac",
                ],
                _ => [
                    "v shop",
                    "- lead* [leads] @ pc",
                    "├ build Needs you (Merge it) @ mac",
                    "├ prices (task 7) @ pc",
                    "┆├ logs",
                    "└ server @ pc",
                ],
            };
            let seen = said_of(&machines, pc_at.on(PaneId(1)));
            assert_eq!(seen, rows);
        }
    }

    /// `pc` with an orchestrator, a helper, and one that nobody gave a task, and the same on `mac`. The one on `pc` also
    /// has a helper on `mac`.
    fn two_leads() -> [Work; 2] {
        let one = |machine: char, names: &[(u64, &str)]| {
            let tabs = names.iter().map(|(id, name)| {
                let mut tab = tab(id * 10, &[*id]);
                tab.name = Some((*name).to_owned());
                tab
            });
            let mut shop = project(1, "shop", tabs.collect());
            shop.place = kea_client::Place::Cloud { id: "a".into() };
            shop.orchestrator = Some(PaneId(1));
            let work = Work {
                projects: vec![shop],
                tasks: vec![task(7, 1, works(2))],
                ..Work::default()
            };
            owned(machine, work)
        };
        let pc = one('a', &[(1, "lead pc"), (2, "prices"), (3, "ideas")]);
        let mut mac = one(
            'b',
            &[(1, "lead mac"), (2, "build"), (3, "logs"), (4, "icons")],
        );
        let far = json!({ "state": "working", "pane": 4, "from_there": from_pc() });
        mac.tasks.push(task(8, 0, far));
        [pc, mac]
    }

    #[test]
    fn two_orchestrators_stand_beside_each_other_and_each_has_its_own_below_it() {
        let [pc, mac] = two_leads();
        let both = |pc: Work, mac: Work| [machine("pc", pc), machine("mac", mac)];
        let machines = both(pc.clone(), mac.clone());
        let on_pc = [
            "- lead pc* [leads] @ pc",
            "├ prices (task 7) @ pc",
            "├ icons (task 8) @ mac",
            "┆└ ideas",
        ];
        let on_mac = [
            "- lead mac [leads] @ mac",
            "├ build (task 7) @ mac",
            "┆└ logs @ mac",
        ];
        let lead = HERE.on(PaneId(1));
        let rows = [&["v shop"][..], &on_pc, &on_mac].concat();
        assert_eq!(said_of(&machines, lead), rows);
        // The keys go the same way.
        let block = &blocks(&machines)[0].members;
        let mut at = lead;
        let steps = [0; 7].map(|_| {
            let (tab, pane) = team::step(&machines, block, Some(at), 1).unwrap();
            at = pane.unwrap_or(tab.machine.on(PaneId(tab.id.0 / 10)));
            (at.machine.0, at.id.0)
        });
        let order = [(0, 2), (1, 4), (0, 3), (1, 1), (1, 2), (1, 3), (0, 1)];
        assert_eq!(steps, order);

        // At the other computer, its own one comes first.
        let mut there = both(pc.clone(), mac.clone());
        there.reverse();
        let names: Vec<_> = blocks(&there)
            .iter()
            .flat_map(|block| team::leads(&block.members))
            .map(|pane| there[pane.machine.0].name.clone())
            .collect();
        assert_eq!(names, ["mac", "pc"]);
        assert!(said_of(&there, lead)[1].starts_with("- lead mac"));

        // What no tab shows is counted below the orchestrator of its own computer.
        let mut hides = pc.clone();
        hides.projects[0].hidden = hidden(&[9]);
        let rows = said_of(&both(hides, mac.clone()), lead);
        assert_eq!(rows[4..6], ["┆├ ideas", "└+ 1 hidden"]);

        // One of them gives the other one a task, and stays beside it.
        let mut asks = mac.clone();
        let far = json!({ "state": "working", "pane": 1, "from_there": from_pc() });
        asks.tasks.push(task(9, 0, far));
        let rows = said_of(&both(pc.clone(), asks), lead);
        assert!(rows[5].starts_with("- lead mac [leads]"), "{rows:?}");

        // With one orchestrator, all stand below it.
        let mut one = mac;
        one.projects[0].orchestrator = None;
        one.tasks.clear();
        let rows = said_of(&both(pc, one), lead);
        assert_eq!(rows.iter().filter(|row| row.starts_with("- ")).count(), 1);
    }
}
