//! The Board: what the tasks of a project do and did, as a page of this window alone, to read. The rows come from the
//! state of each server. The long texts come from `task.show`, only for the chosen task.

use std::cmp::{Ordering, Reverse};
use std::collections::HashMap;

use kea_client::{
    Entry, EntryKind, Giver, Label, Owner, PaneId, ProgramStatus, ProjectId, Task, TaskState,
    WaitsFor, Who,
};
use rune::{El, Icon, ScrollSpec, Tx, col, el, memo, row, spacer, text};
use serde_json::{Map, Value, json};

use crate::agent::{self, PICTURE, Sign};
use crate::button::{self, Is, Rank};
use crate::clock;
use crate::draw::{floating, rgb};
use crate::editor::page::part;
use crate::footer::ago;
use crate::ground;
use crate::layout::{self, EDGE, INNER, LINE, OVER, Rect, STEP, TITLE, round};
use crate::link::{Answer, Ended, clean};
use crate::links::Base;
use crate::machine::{At, HERE, Machine, On};
use crate::order::Did;
use crate::panel::{Choice, Lists, step};
use crate::shortcuts::InList;
use crate::sidebar::{self, APART, BETWEEN, SIDE, Waiting, named, resting};
use crate::team::{self, Teams};
use crate::theme::Theme;
use crate::tools;
use crate::window::{Which, Window, bar, cross};

pub const NAME: &str = "Board";

/// In the style of the other signs.
pub static SIGN: Icon = Icon::svg(
    "tasks",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m1.5 4 1.5 1.5L5.5 3M8 4.25h6.5M1.5 11 3 12.5 5.5 10M8 11.25h6.5"/></svg>"#,
);

pub static BACK: Icon = Icon::svg(
    "back",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M10 3.5 5.5 8l4.5 4.5"/></svg>"#,
);

const LIST_KEY: &str = "tasks-list";
/// The name of the project that the page shows.
const WHOSE: &str = "tasks-whose";

/// At the project that the page shows.
pub static CHECK: Icon = Icon::svg(
    "check",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="2" d="m3 8 3.5 3.5L13 5"/></svg>"#,
);
/// Of a project, in the switch.
const MOST_NAME: usize = 24;
/// From here on, the list and the chosen task are beside each other.
const WIDE: f32 = 760.0;
const LIST: f32 = 320.0;
/// Of a thread: longer lines are hard to read.
const LONGEST: f32 = 680.0;
/// Between the sign of who wrote and the words.
const GAP: f32 = 12.0;
/// Of the name of who wrote.
const HEAD: f32 = 22.0;
/// Of an entry, to the lines around it. The rows of a text have more room below their letters than the name has above
/// its own, so both look the same.
const ABOVE: f32 = 20.0;
const BELOW: f32 = 18.0;
/// Between the task and its thread.
const BETWEEN_PARTS: f32 = 24.0;
/// A brief with more lines or bytes shows its beginning first.
const LONG: (usize, usize) = (10, 700);

/// What is free at each side of the task, beside the list.
const ASIDE: f32 = 32.0;
/// The place of the sign of a fact: as large as that of an agent.
const FACT: f32 = 20.0;

/// The states of a task that no agent has a sign for: nobody has it yet, it waits for something else than the person, and
/// it is done.
static NEXT: Icon = Icon::svg(
    "next",
    r#"<svg viewBox="0 0 16 16"><circle fill="none" stroke="currentColor" stroke-width="1.5" cx="8" cy="8" r="6"/></svg>"#,
);
static WAITS: Icon = Icon::svg(
    "waits",
    r#"<svg viewBox="0 0 16 16"><g fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="8" cy="8" r="6"/><path d="M6.5 5.75v4.5M9.5 5.75v4.5"/></g></svg>"#,
);
static DONE: Icon = Icon::svg(
    "done",
    r#"<svg viewBox="0 0 16 16"><g fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="8" cy="8" r="6"/><path d="m5.25 8.25 2 2 3.5-4"/></g></svg>"#,
);
static CLOCK: Icon = Icon::svg(
    "clock",
    r#"<svg viewBox="0 0 16 16"><g fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="8" cy="8" r="6"/><path d="M8 4.75V8l2.25 1.5"/></g></svg>"#,
);

/// Of the person, where an agent has its own.
static YOU: Icon = Icon::svg(
    "you",
    r#"<svg viewBox="0 0 16 16"><g fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="8" cy="5.5" r="2.75"/><path d="M2.75 14c.5-2.75 2.6-4.25 5.25-4.25s4.75 1.5 5.25 4.25"/></g></svg>"#,
);

/// In the order of the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Group {
    Now,
    Finished,
}

impl Group {
    pub fn name(self) -> &'static str {
        match self {
            Group::Now => "Now",
            Group::Finished => "Finished",
        }
    }

    fn of(task: &Task) -> Group {
        match task.state {
            TaskState::Next | TaskState::Working { .. } | TaskState::Waits { .. } => Group::Now,
            TaskState::Done { .. } => Group::Finished,
        }
    }
}

/// Of a task, in one word.
pub fn word(task: &Task) -> &'static str {
    match task.state {
        TaskState::Next => "Next",
        TaskState::Working { .. } => "Working",
        TaskState::Waits { .. } => "Waits",
        TaskState::Done { .. } => "Finished",
    }
}

/// `Chooses` becomes `Reads` with Enter or a click, `Asks` with "Cancel", and `Picks` with a click on the name of the
/// project. Escape goes one back, and another task is chosen in `Chooses`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Does {
    Chooses,
    /// In a narrow window, the task takes the place of the list.
    Reads,
    /// Whether to take the chosen task away for ever. `is_yes`: what Enter answers, and that begins with no.
    Asks {
        is_yes: bool,
    },
    /// Whose tasks to show: the small list below the name of the project is open, at this line.
    Picks {
        nth: usize,
    },
}

impl Does {
    /// Whether the chosen task takes the place of the list, in a narrow window.
    fn reads(self, is_narrow: bool) -> bool {
        is_narrow && matches!(self, Does::Reads | Does::Asks { .. })
    }
}

/// What `task.show` says of a task.
#[derive(Clone)]
struct Whole {
    task: Task,
    /// The oldest first.
    thread: Vec<Entry>,
    /// So many older ones fell out of it.
    gone: u64,
}

impl Whole {
    fn read(mut result: Map<String, Value>) -> Option<Whole> {
        let mut take = |name| result.remove(name).unwrap_or_default();
        Some(Whole {
            task: serde_json::from_value(take("task")).ok()?,
            // A server from before the threads has neither.
            thread: serde_json::from_value(take("thread")).unwrap_or_default(),
            gone: take("gone").as_u64().unwrap_or(0),
        })
    }

    fn has_answer(&self, question: &Entry) -> bool {
        let to = EntryKind::Answer {
            to: question.number,
        };
        self.thread.iter().any(|entry| entry.kind == to)
    }
}

/// The long texts of the chosen task.
enum Texts {
    Nothing,
    /// `of`: as the state had it. `before`: the texts from before a change of the same task.
    Asked {
        of: (On<u64>, Task),
        answer: Answer,
        before: Option<Whole>,
    },
    Here {
        of: (On<u64>, Task),
        whole: Result<Whole, String>,
    },
}

/// Whose tasks have a row.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Of {
    All,
    Project(On<ProjectId>),
}

pub struct Tasks {
    of: Of,
    at: Option<On<u64>>,
    /// Which row that is. When the task goes, the one that takes its place is chosen.
    nth: usize,
    does: Does,
    /// What is folded of the chosen task: how a finished one went, or the rest of a long brief.
    shows_rest: bool,
    texts: Texts,
}

pub type Item<'a> = (On<u64>, &'a Task);

/// Each machine has the tasks of a project that is not local. They count once: on the first one that is connected. Has
/// each such project, with the one that counts for it.
fn shared(machines: &[Machine]) -> HashMap<On<ProjectId>, On<ProjectId>> {
    let mut first = HashMap::new();
    let mut all = Vec::new();
    for (at, machine) in machines.iter().enumerate() {
        // Also what one that is away had last: its copy of a task must not come back beside the other one.
        for project in machine.server.last().iter().flat_map(|work| &work.projects) {
            let Some(id) = project.place.id() else {
                continue;
            };
            let one = At(at).on(project.id);
            if machine.server.now().is_some() {
                first.entry(id).or_insert(one);
            }
            all.push((one, id));
        }
    }
    let all = all.into_iter();
    all.map(|(one, id)| (one, first.get(id).copied().unwrap_or(one)))
        .collect()
}

/// All tasks by their groups, or those of `only` this project. What works comes first, then what waits, and then what is
/// next, each with the oldest first. What was finished last is the first of its group.
pub fn groups(machines: &[Machine], only: Option<On<ProjectId>>) -> Vec<(Group, Vec<Item<'_>>)> {
    let shared = shared(machines);
    let counts = |project| shared.get(&project).copied().unwrap_or(project);
    let only = only.map(counts);
    let all = machines.iter().enumerate().flat_map(|(at, machine)| {
        let work = machine.server.last().into_iter();
        work.flat_map(move |work| {
            let own = (work.tasks.iter()).filter(move |task| {
                let project = At(at).on(task.project);
                // One that is only there for the rows of the sidebar has no title: see `had`.
                let is_whole = !task.title.is_empty();
                is_whole && counts(project) == project && only.is_none_or(|only| only == project)
            });
            own.map(move |task| (At(at).on(task.id), task))
        })
    });
    let (mut now, mut finished): (Vec<_>, Vec<_>) =
        all.partition(|(_, task)| Group::of(task) == Group::Now);
    now.sort_by_key(|(_, task)| {
        let place = match task.state {
            TaskState::Working { .. } => 0,
            TaskState::Waits { .. } => 1,
            TaskState::Next | TaskState::Done { .. } => 2,
        };
        (place, task.since)
    });
    finished.sort_by_key(|(_, task)| Reverse(task.since));
    let groups = [(Group::Now, now), (Group::Finished, finished)];
    let groups = groups.into_iter().filter(|(_, own)| !own.is_empty());
    groups.collect()
}

impl Tasks {
    fn choose(&mut self, id: On<u64>, does: Does) {
        self.shows_rest &= self.at == Some(id);
        (self.at, self.does) = (Some(id), does);
    }

    /// What `task.show` said of the chosen task, or before its last change.
    fn whole(&self) -> Option<Result<&Whole, &str>> {
        match &self.texts {
            Texts::Nothing => None,
            Texts::Asked { before, .. } => before.as_ref().map(Ok),
            Texts::Here { whole, .. } => Some(whole.as_ref().map_err(String::as_str)),
        }
    }
}

fn key_of(id: On<u64>) -> String {
    format!("task-{}-{}", id.machine.0, id.id)
}

/// What scrolls. Another task begins at its top.
fn text_key(id: On<u64>) -> String {
    format!("task-text-{}-{}", id.machine.0, id.id)
}

impl Window {
    /// It opens with the project that one comes from.
    pub fn open_tasks(&mut self, tx: &mut Tx) {
        let is_shown = self.shown_page() == Some(Which::Tasks);
        let of = self.here().map_or(Of::All, Of::Project);
        match &mut self.tasks {
            None => {
                self.tasks = Some(Tasks {
                    of,
                    at: None,
                    nth: 0,
                    does: Does::Chooses,
                    shows_rest: false,
                    texts: Texts::Nothing,
                });
            }
            Some(page) if !is_shown => page.of = of,
            Some(_) => {}
        }
        self.show_page(Which::Tasks, tx.clock());
        self.take_tasks();
    }

    /// `false`: it is not there any more.
    pub fn show_task(&mut self, id: On<u64>, tx: &mut Tx) -> bool {
        if self.task(id).is_none() {
            return false;
        }
        self.open_tasks(tx);
        if let Some(page) = &mut self.tasks {
            page.of = Of::All;
        }
        self.read_task(id, tx);
        true
    }

    /// One that has a row.
    pub fn read_task(&mut self, id: On<u64>, tx: &mut Tx) {
        if let Some(page) = &mut self.tasks {
            page.choose(id, Does::Reads);
        }
        self.take_tasks();
        tx.scroll_into_view(key_of(id));
    }

    pub fn find_task(&mut self, tx: &mut Tx) {
        self.open_tasks(tx);
        let only = self.tasks.as_ref().and_then(|page| self.only(page));
        self.find(Lists::Tasks(only));
    }

    /// The project of the tab from before the page.
    fn here(&self) -> Option<On<ProjectId>> {
        let (project, _) = self.project()?;
        Some(project.machine.on(project.id.id))
    }

    /// The project that the page has alone.
    fn only(&self, page: &Tasks) -> Option<On<ProjectId>> {
        match page.of {
            Of::All => None,
            Of::Project(project) => Some(project),
        }
    }

    /// All tasks, or only those of the project from before the page.
    pub fn turn_tasks(&mut self) {
        let here = self.here();
        if let Some(page) = &mut self.tasks {
            page.of = match (page.of, here) {
                (Of::All, Some(here)) => Of::Project(here),
                (Of::All | Of::Project(_), _) => Of::All,
            };
        }
        self.show_tasks_of(None);
    }

    /// The tasks of this project, or of all. `None`: those that the page has.
    fn show_tasks_of(&mut self, of: Option<Of>) {
        if let Some(page) = &mut self.tasks {
            page.of = of.unwrap_or(page.of);
            page.does = Does::Chooses;
        }
        self.take_tasks();
    }

    fn task(&self, id: On<u64>) -> Option<&Task> {
        let work = self.machines[id.machine.0].server.last()?;
        work.tasks.iter().find(|task| task.id == id.id)
    }

    fn chosen_task(&self) -> Option<Item<'_>> {
        let id = self.tasks.as_ref()?.at?;
        Some((id, self.task(id)?))
    }

    pub fn tasks_count_from(&self) -> impl Iterator<Item = u64> {
        let machines = self.tasks.iter().flat_map(|_| &self.machines);
        let work = machines.filter_map(|machine| machine.server.last());
        work.flat_map(|work| work.tasks.iter().map(|task| task.since))
    }

    /// After news of a server: keeps a task chosen, and asks for its texts when it is another one than before.
    pub fn take_tasks(&mut self) -> bool {
        let Some(mut page) = self.tasks.take() else {
            return false;
        };
        let all = groups(&self.machines, self.only(&page)).into_iter();
        let all: Vec<_> = all.flat_map(|(_, own)| own).map(|(id, _)| id).collect();
        let nth = all.iter().position(|id| Some(*id) == page.at);
        if nth.is_none() {
            page.does = Does::Chooses;
        }
        page.nth = nth.unwrap_or(page.nth.min(all.len().saturating_sub(1)));
        let at = all.get(page.nth).copied();
        let mut is_new = page.at != at;
        page.shows_rest &= !is_new;
        page.at = at;
        self.tasks = Some(page);
        let now = self.chosen_task().map(|(id, task)| (id, task.clone()));
        let answer = |(id, _): &(On<u64>, Task)| {
            // One that is away gives no answer. Its connection asks again.
            self.machines[id.machine.0].server.now()?;
            let args = Map::from_iter([("task".to_owned(), json!(id.id))]);
            self.call("task.show", id.machine, None, args)
        };
        let Some(page) = &self.tasks else {
            return is_new;
        };
        let texts = match &page.texts {
            Texts::Asked { of, .. } | Texts::Here { of, .. } if Some(of) == now.as_ref() => None,
            _ => Some(match now {
                None => Texts::Nothing,
                Some(of) => match answer(&of) {
                    None => Texts::Nothing,
                    Some(answer) => {
                        let is_same = |old: &&Whole| page.is_of(of.0, &old.task);
                        let before = page.whole().and_then(Result::ok).filter(is_same).cloned();
                        Texts::Asked { of, answer, before }
                    }
                },
            }),
        };
        let Some(page) = &mut self.tasks else {
            return is_new;
        };
        if let Some(texts) = texts {
            is_new |= !matches!((&page.texts, &texts), (Texts::Nothing, Texts::Nothing));
            page.texts = texts;
        }
        if let Texts::Asked { of, answer, .. } = &mut page.texts
            && let Some(ended) = answer.take()
        {
            let of = of.clone();
            page.texts = match ended {
                Ended::Did(result) => {
                    let whole = Whole::read(result);
                    let whole = whole.ok_or_else(|| "This needs a newer Kea.".to_owned());
                    Texts::Here { of, whole }
                }
                Ended::Refused(why) => Texts::Here {
                    of,
                    whole: Err(clean(&why.why)),
                },
                Ended::Lost => Texts::Nothing,
            };
            is_new = true;
        }
        is_new
    }

    fn is_narrow(&self) -> bool {
        self.area().is_some_and(|(area, _)| area.w < WIDE)
    }

    /// `does`: what the key does in a card.
    pub fn tasks_hear(&mut self, did: &Did, does: Option<InList>, tx: &mut Tx) {
        let (is_held, is_narrow) = (tx.key_repeat(), self.is_narrow());
        let line = f64::from(self.theme.font.line_height);
        let aside = match did {
            Did::Key(key) => match &key.to_string()[..] {
                "left" => Some(false),
                "right" => Some(true),
                _ => None,
            },
            Did::Text(_) | Did::Paste(_) | Did::Chose(_) => None,
        };
        let lines = self.whose_lines().len();
        if let Some(page) = &mut self.tasks
            && let Does::Picks { nth } = &mut page.does
        {
            match does {
                Some(InList::Close) => page.does = Does::Chooses,
                Some(does) if does.steps().is_some() => {
                    *nth = step(*nth, does.steps().unwrap_or(0), lines.saturating_sub(1));
                }
                Some(_) if !is_held => self.pick_whose(None),
                _ => {}
            }
            return;
        }
        // The two answers are beside each other, so each step and each arrow goes to the other one.
        if let Some(page) = &mut self.tasks
            && let Does::Asks { is_yes } = &mut page.does
            && (aside.is_some()
                || does.is_some_and(|does| does == InList::Into || does.steps().is_some()))
        {
            *is_yes = !*is_yes;
            return;
        }
        if let Some((page, is_open)) = self.tasks.as_mut().zip(aside) {
            page.shows_rest = is_open;
            return;
        }
        if does == Some(InList::Into) {
            if !is_held {
                self.turn_tasks();
            }
            return;
        }
        let only = self.tasks.as_ref().and_then(|page| self.only(page));
        let Some((page, does)) = self.tasks.as_mut().zip(does) else {
            return;
        };
        let reads = page.does.reads(is_narrow);
        let scrolls = match does {
            InList::PageDown => Some(20.0),
            InList::PageUp => Some(-20.0),
            InList::HalfDown => Some(10.0),
            InList::HalfUp => Some(-10.0),
            InList::First if reads => Some(-1e5),
            InList::Last if reads => Some(1e5),
            InList::Next if reads => Some(3.0),
            InList::Previous if reads => Some(-3.0),
            _ => None,
        };
        if let Some(lines) = scrolls {
            if let Some(id) = page.at {
                tx.scroll_by_f64(text_key(id), None, Some(lines * line));
            }
            return;
        }
        if let Some(by) = does.steps() {
            let all = groups(&self.machines, only).into_iter();
            let all: Vec<_> = all.flat_map(|(_, own)| own).collect();
            let nth = step(page.nth, by, all.len().saturating_sub(1));
            if let Some((id, _)) = all.get(nth) {
                let id = *id;
                page.choose(id, Does::Chooses);
                self.take_tasks();
                match nth {
                    // With the name of its group.
                    0 => tx.scroll_to_y(LIST_KEY, 0.0),
                    _ => tx.scroll_into_view(key_of(id)),
                }
            }
            return;
        }
        // Nobody holds a key to answer, or to go away.
        if is_held {
            return;
        }
        match (does, page.does) {
            (InList::Close, Does::Asks { .. }) => page.does = Does::Reads,
            (InList::Close, Does::Reads) if is_narrow => page.does = Does::Chooses,
            (InList::Close, _) => self.close_page(tx),
            (_, Does::Asks { is_yes: true }) => self.cancel_task(tx),
            (_, Does::Asks { is_yes: false }) => page.does = Does::Reads,
            (_, Does::Chooses) if is_narrow => page.does = Does::Reads,
            (_, Does::Picks { .. }) => {}
            _ => self.go_to_task(tx),
        }
    }

    /// Where the pane is that does the chosen task, or did it.
    fn place_of(&self, (id, task): Item) -> Option<Waiting> {
        self.machines[id.machine.0].server.now()?;
        let pane = team::doer(&self.machines, id.machine, task)?;
        Some(sidebar::find(&self.machines, pane)?.0)
    }

    fn go_to_task(&mut self, tx: &mut Tx) {
        let place = self.chosen_task().and_then(|item| self.place_of(item));
        let choice = match place {
            Some(Waiting::Shown(tab, pane)) => Choice::Show(tab, Some(pane)),
            Some(Waiting::Hidden(pane)) => Choice::BringBack(pane),
            None => return,
        };
        self.does(Did::Chose(choice), tx);
    }

    /// `kea task <does> <number>`, for the chosen one.
    fn change_task(&mut self, does: &str, tx: &mut Tx) {
        let Some((id, _)) = self.chosen_task() else {
            return;
        };
        let words = ["task", does, &id.id.to_string()].map(Into::into);
        if let Err(why) = self.ask_server(&words, id.machine, None, tx) {
            self.complain(&clean(&why), tx.clock());
        }
    }

    pub fn end_task(&mut self, tx: &mut Tx) {
        self.change_task("done", tx);
    }

    /// It asks nothing: another one can take the task again.
    pub fn free_task(&mut self, tx: &mut Tx) {
        self.change_task("free", tx);
    }

    /// The first time, it asks.
    pub fn cancel_task(&mut self, tx: &mut Tx) {
        let is_open = (self.chosen_task()).is_some_and(|(_, task)| Group::of(task) == Group::Now);
        let Some(page) = self.tasks.as_mut().filter(|_| is_open) else {
            return;
        };
        match page.does {
            Does::Chooses | Does::Reads | Does::Picks { .. } => {
                page.does = Does::Asks { is_yes: false };
            }
            Does::Asks { .. } => {
                page.does = Does::Reads;
                self.change_task("cancel", tx);
            }
        }
    }

    /// `at`: its place. `buttons`: as for [`bar`]. `is_24`: the clock of the system has 24 hours.
    pub fn tasks_view(&self, page: &Tasks, at: Rect, buttons: (f32, f32), is_24: bool) -> El {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let close = cross(format!("Close {NAME}"), true, theme);
        let close = close.on_press(|s: &mut Window, tx: &mut Tx| s.close_page(tx));
        let is_narrow = at.w < WIDE;
        let reads = page.does.reads(is_narrow);
        let room = at.h - TITLE;
        let groups = groups(&self.machines, self.only(page));
        // The list and its head on the left, and the chosen task on the right, with a line from the top to the bottom.
        let left = match is_narrow {
            true => buttons,
            false => (buttons.0, 0.0),
        };
        let head = bar(left).window_drag();
        let head = if reads {
            head.children(self.path(true, theme))
                .child(spacer())
                .children(self.buttons(page, theme))
        } else {
            let title = text(NAME).font(theme.medium).color(rgb(theme.ink));
            let find = tools::lens("Find a task", theme);
            head.child(sidebar::sign_of_page(&SIGN, theme.ink))
                .child(title.ml(STEP - OVER))
                .child(self.whose(page).ml(STEP))
                .children(self.wrong(at.w / 2.0))
                .child(spacer())
                .child(find.on_press(|s: &mut Window, tx: &mut Tx| s.find_task(tx)))
        };
        let body = if groups.is_empty() {
            let says = match page.of {
                Of::All => "No tasks yet.",
                Of::Project(_) => "No tasks in this project.",
            };
            let says = text(says).font(theme.aside).color(rgb(theme.quiet));
            row().w_full().h(room).center().px(EDGE).child(says)
        } else if reads {
            row()
                .w_full()
                .h(room)
                .children(self.chosen_view(page, at.w, is_narrow, is_24))
        } else if is_narrow {
            row().w_full().h(room).child(self.list(page, &groups, at.w))
        } else {
            let width = at.w - LIST - LINE;
            let list = col().w(LIST).h_full().child(head);
            let list = list.child(el().h(room).child(self.list(page, &groups, LIST)));
            let between = el().w(LINE).h_full().fill(rgb(theme.line));
            let right = bar((0.0, buttons.1))
                .window_drag()
                .children(
                    self.path(false, theme)
                        .map(|path| path.ml(ASIDE - INNER + OVER)),
                )
                .child(spacer())
                .children(self.buttons(page, theme))
                .child(close.ml(STEP));
            let chosen = col().w(width).h_full().child(right);
            let chosen = chosen.child(
                col()
                    .w_full()
                    .h(room)
                    .children(self.chosen_view(page, width, is_narrow, is_24)),
            );
            let all = row().w_full().h_full().label(NAME);
            let all = all.child(list).child(between).child(chosen);
            return all.children(self.whose_menu(page).into_iter().flatten());
        };
        let all = col().w_full().h_full().label(NAME);
        let all = all.child(head.child(close.ml(STEP))).child(body);
        all.children(self.whose_menu(page).into_iter().flatten())
    }

    /// All projects, and then each one with tasks, the one from before the page first.
    fn whose_lines(&self) -> Vec<(Of, String)> {
        let all = std::iter::once((Of::All, "All projects".to_owned()));
        let projects = projects(&self.machines, self.here()).into_iter();
        all.chain(projects.map(|(project, name)| (Of::Project(project), name)))
            .collect()
    }

    fn open_whose(&mut self) {
        let lines = self.whose_lines();
        if let Some(page) = &mut self.tasks {
            let nth = lines.iter().position(|(of, _)| *of == page.of);
            page.does = Does::Picks {
                nth: nth.unwrap_or(0),
            };
        }
    }

    /// The line at `nth`, or else the one that the keys are on.
    fn pick_whose(&mut self, nth: Option<usize>) {
        let Some(Does::Picks { nth: at }) = self.tasks.as_ref().map(|page| page.does) else {
            return;
        };
        let of = self.whose_lines().get(nth.unwrap_or(at)).map(|(of, _)| *of);
        self.show_tasks_of(of);
    }

    /// The small list below the name of the project, and what closes it with a click beside it.
    fn whose_menu(&self, page: &Tasks) -> Option<[El; 2]> {
        let Does::Picks { nth } = page.does else {
            return None;
        };
        let theme = &self.theme.on(&self.theme.grounds.floats);
        let lines = self.whose_lines().into_iter().enumerate();
        let lines = lines.map(|(at, (of, name))| {
            let line = choice(name, of == page.of, at == nth, theme);
            line.on_press(move |s: &mut Window| s.pick_whose(Some(at)))
        });
        let menu = col().key("tasks-whose-menu").role("menu").padding(4.0);
        let menu = floating(menu.children(lines.collect::<Vec<_>>()), theme);
        let menu = menu.anchored(WHOSE, rune::Side::Bottom, rune::Align::Start, 4.0);
        let beside = el().absolute(0.0, 0.0).w_full().h_full();
        let beside = beside.anchored_backdrop(WHOSE).on_press(|s: &mut Window| {
            if let Some(page) = &mut s.tasks {
                page.does = Does::Chooses;
            }
        });
        Some([beside, menu])
    }

    /// Whose tasks the page has: a quiet name behind its title, and a click opens the list of all projects.
    fn whose(&self, page: &Tasks) -> El {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let name = match page.of {
            Of::All => None,
            Of::Project(project) => project_name(&self.machines, project),
        };
        let name = name.unwrap_or_else(|| "All projects".to_owned());
        let says = text(name).font(theme.medium).color(rgb(theme.quiet));
        let sign = rune::icon(&sidebar::OPEN, layout::icon::SMALL).color(rgb(theme.quiet));
        row()
            .key(WHOSE)
            .role("button")
            .label("Whose tasks")
            .h(layout::SMALL_BUTTON)
            .px(6.0)
            .gap(2.0)
            .min_w(0.0)
            .items_center()
            .radius(round::PART)
            .no_window_drag()
            .cursor(rune::Cursor::Pointer)
            .hover_group()
            .hover_fill(ground::hover(theme))
            .on_press(|s: &mut Window| s.open_whose())
            .child(says.min_w(0.0).truncate().group_color(rgb(theme.ink)))
            .child(sign.group_color(rgb(theme.ink)))
    }

    fn list(&self, page: &Tasks, groups: &[(Group, Vec<Item>)], width: f32) -> El {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let is_mixed = self.only(page).is_none();
        let teams = Teams::new(&self.machines);
        let groups = groups.iter().enumerate().map(|(nth, (group, own))| {
            let name = named(group.name(), theme.group, theme.ink);
            let head = row()
                .h(layout::ROW)
                .px(2.0 * SIDE)
                .items_center()
                .child(name);
            // A line between two rows. The space around a group parts it from its name and from the next one.
            let rows = own.iter().enumerate().flat_map(|(nth, item)| {
                let project = is_mixed.then(|| project_of(&self.machines, item.0, item.1));
                let line = (nth > 0).then(|| between(1.0, theme).w_full());
                let row = self.task_row(page, *item, project, &teams, theme);
                line.into_iter().chain([row])
            });
            let above = if nth == 0 { 0.0 } else { APART };
            let part = col().w_full().pt(above);
            part.child(head.mb(BETWEEN)).children(rows)
        });
        let list = col().key(LIST_KEY).role("listbox").label(NAME);
        let list = list.w(width).h_full().pt(SIDE).pb(SIDE);
        list.children(groups).scroll(ScrollSpec::default())
    }

    /// Its title, on two lines at most, and one quiet fact below it: what it waits for, or who does it. What waits or is
    /// next is quiet.
    fn task_row(
        &self,
        page: &Tasks,
        (id, task): Item,
        project: Option<String>,
        teams: &Teams,
        theme: &Theme,
    ) -> El {
        let is_chosen = page.at == Some(id);
        let is_working = matches!(task.state, TaskState::Working { .. });
        let color = match (&task.state, is_chosen) {
            (_, true) => theme.ink,
            (TaskState::Next | TaskState::Waits { .. }, _) => theme.quiet,
            (TaskState::Working { .. } | TaskState::Done { .. }, _) => resting(theme),
        };
        let says = match (self.wanted(id, task), &task.state) {
            (Some(wanted), _) => format!("Waits for {wanted}"),
            (None, TaskState::Next) => "Next".to_owned(),
            (None, _) => who(teams, &self.machines, id.machine, task)
                .unwrap_or_else(|| "Nobody has it yet".to_owned()),
        };
        let says = match project {
            Some(project) => format!("{project}  ·  {says}"),
            None => says,
        };
        let title = text(task.title.clone()).font(theme.name);
        let title = title.color(rgb(color)).max_lines(2).min_w(0.0).grow(1.0);
        let ring = is_working.then(|| el().pt(2.0).child(agent::working(theme)));
        let fact = text(says.clone()).font(theme.aside);
        let fact = fact.color(rgb(theme.quiet)).min_w(0.0).truncate();
        let label = format!("{}, {}, {says}", task.title, word(task));
        let line = col()
            .key(key_of(id))
            .role("option")
            .label(label)
            .w_full()
            .pl(2.0 * SIDE)
            .pr(12.0 + SIDE)
            .py(STEP)
            .gap(2.0)
            .focusable(false)
            .press_on_down()
            .on_press(move |s: &mut Window, tx: &mut Tx| s.read_task(id, tx));
        let line = match is_chosen {
            true => line.fill(ground::chosen(theme)),
            false => line.hover_fill(ground::hover(theme)),
        };
        let is_away = self.machines[id.machine.0].server.now().is_none();
        let first = row().w_full().gap(STEP).child(title).children(ring);
        line.opacity(if is_away { 0.5 } else { 1.0 })
            .child(first)
            .child(fact)
    }

    /// What it waits for, as the end of a sentence.
    fn wanted(&self, id: On<u64>, task: &Task) -> Option<String> {
        let TaskState::Waits { on, .. } = &task.state else {
            return None;
        };
        Some(match on {
            WaitsFor::Person(wanted) => format!("you: {}", wanted.title),
            WaitsFor::Outside(wanted) => format!("“{}”", wanted.title),
            WaitsFor::Task { task } => match self.task(id.machine.on(*task)) {
                Some(other) => format!("“{}”", other.title),
                None => format!("task {task}"),
            },
        })
    }

    /// All of the chosen task below its bar: the title, one row of facts, what to do, and the thread. The long texts come
    /// later, below all else, so that nothing moves.
    fn chosen_view(&self, page: &Tasks, width: f32, is_narrow: bool, is_24: bool) -> Option<El> {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let (id, task) = self.chosen_task()?;
        let side = if is_narrow { INNER } else { ASIDE };
        let room = (width - 2.0 * side).min(LONGEST).floor();
        let title = text(task.title.clone()).font(theme.head);
        let title = title.color(rgb(theme.ink)).wrap().w_full();
        let head = col()
            .w(room + 2.0 * side)
            .px(side)
            .pt(if is_narrow { INNER } else { BETWEEN_PARTS })
            .gap(EDGE)
            .child(title)
            .child(self.facts((id, task), theme));
        let body = col().key(text_key(id)).w_full().grow(1.0).min_h(0.0);
        let body = body.pb(32.0).child(head);
        let body = body.children(self.texts(page, id, (room, side), is_24));
        // What does not go away with the text: the edge of the bar, and what the person has to know or answer first.
        let line = || between(1.0, theme).w_full();
        let first = self.to_answer(page, (id, task)).map(|first| {
            let first = row().w_full().px(side).py(STEP).child(first);
            col().w_full().child(first).child(line())
        });
        let all = col().w(width).h_full().child(line()).children(first);
        Some(all.child(body.scroll(ScrollSpec::default())))
    }

    /// What is true of the task now, each with its sign: its state, who does it and on which computer, since when, and
    /// who gave it.
    fn facts(&self, (id, task): Item, theme: &Theme) -> El {
        let teams = Teams::new(&self.machines);
        let known = |by: &Giver, who: &Who| {
            seen(
                &teams,
                &self.machines,
                id.machine,
                (by, who),
                task.is_done(),
            )
        };
        let an_agent = || "an agent".to_owned();
        let small = |icon: &'static Icon| {
            let icon = rune::icon(icon, layout::icon::FULL).color(rgb(theme.quiet));
            el().size(FACT, FACT).center().child(icon)
        };
        let sign_of = |sign: Option<Sign>| match sign {
            Some(sign) => sign.view(None, true, theme),
            None => small(&YOU),
        };
        let fact = |sign: El, before: Option<&str>, says: String, about: &str| {
            let color = rgb(resting(theme));
            let before = before.map(|before| quiet(before, theme).nowrap().mr(4.0));
            let words = text(says.clone()).font(theme.name).color(color);
            row()
                .label(format!("{about}: {says}"))
                .help(about.to_owned())
                .min_w(0.0)
                // More than between two lines.
                .mr(10.0)
                .items_center()
                .child(sign.mr(6.0))
                .children(before)
                .child(words.min_w(0.0).truncate())
        };
        let (state, says) = match &task.state {
            TaskState::Next => (small(&NEXT), word(task)),
            TaskState::Working { .. } => {
                let ring = agent::working(theme);
                (el().size(FACT, FACT).center().child(ring), word(task))
            }
            TaskState::Waits {
                on: WaitsFor::Person(_),
                ..
            } => {
                let dot = agent::dot(ProgramStatus::Blocked { kind: None }, theme);
                let dot = el().size(FACT, FACT).center().children(dot);
                (dot, "Waits for you")
            }
            TaskState::Waits { .. } => (small(&WAITS), word(task)),
            TaskState::Done { .. } => (small(&DONE), word(task)),
        };
        let does = match doer(task) {
            Some(by) => {
                let (name, sign) = known(&by, &task.does);
                let name = name.unwrap_or_else(an_agent);
                let name = match task.no_agent {
                    true => format!("{name}, no agent"),
                    false => name,
                };
                Some((name, sign))
            }
            None => task.is_done().then(|| (an_agent(), Some(Sign::Agent))),
        };
        let does = does.map(|(name, sign)| fact(sign_of(sign), None, name, "Who does it"));
        let pane = team::doer(&self.machines, id.machine, task);
        let on = match (pane, &task.does_there) {
            (Some(pane), _) => {
                let name = self.machines[pane.machine.0].name.clone();
                Some((sidebar::sign_of_machine(pane.machine), name))
            }
            (None, Some(there)) => Some((&sidebar::MACHINE, there.host.clone())),
            (None, None) => None,
        };
        let on = on.map(|(sign, name)| fact(small(sign), None, name, "Computer"));
        let (gave, sign) = known(&task.giver, &task.gave);
        let gave = gave.unwrap_or_else(an_agent);
        // The project can have an orchestrator on each computer.
        let lead = team::giver(&self.machines, id.machine, &task.giver);
        let gave = match lead.filter(|lead| is_one_of_several(&self.machines, *lead)) {
            Some(lead) => format!("{gave} on {}", self.machines[lead.machine.0].name),
            None => gave,
        };
        let line = row()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(STEP)
            // The edge of the first sign is that of the title.
            .ml(-3.0);
        line.child(fact(state, None, says.to_owned(), "State"))
            .children(does)
            .children(on)
            .child(fact(
                small(&CLOCK),
                None,
                ago(task.since, self.time),
                "Since",
            ))
            .child(fact(sign_of(sign), Some("from"), gave, "Who gave it"))
    }

    /// Where the chosen task is: its project, or in a narrow window the way back to the list, and its number.
    fn path(&self, is_narrow: bool, theme: &Theme) -> Option<El> {
        let (id, task) = self.chosen_task()?;
        let from = if is_narrow {
            back(theme)
        } else {
            let project = project_name(&self.machines, id.machine.on(task.project));
            let project = project.unwrap_or_else(|| project_of(&self.machines, id, task));
            named(&project, theme.medium, theme.quiet)
        };
        let then = rune::icon(&sidebar::FOLDED, layout::icon::SMALL).color(rgb(theme.quiet));
        let number = text(id.id.to_string()).font(theme.medium);
        let number = number.color(rgb(theme.ink)).nowrap();
        let line = row()
            .min_w(0.0)
            .items_center()
            .gap(if is_narrow { 0.0 } else { 4.0 });
        Some(
            line.child(from)
                .child(then)
                .child(number.ml(if is_narrow { 4.0 } else { 0.0 })),
        )
    }

    /// What the person has to know or answer before all else: that its machine is away, or whether it goes for ever.
    fn to_answer(&self, page: &Tasks, (id, task): Item) -> Option<El> {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let line = row().w_full().flex_wrap().gap(STEP).items_center();
        let machine = &self.machines[id.machine.0];
        if machine.server.now().is_none() {
            let is_open = Group::of(task) == Group::Now;
            let trouble = machine.server.trouble().filter(|_| is_open)?;
            let says = format!("{}: {trouble}", machine.name);
            return Some(line.child(quiet(&says, theme).min_w(0.0).truncate()));
        }
        let Does::Asks { is_yes } = page.does else {
            return None;
        };
        let [yes, no] = [is_yes, !is_yes].map(|is_chosen| match is_chosen {
            true => Is::Chosen,
            false => Is::Ready,
        });
        let asks = "Take this task away for ever?";
        let asks = text(asks).font(theme.font).color(rgb(theme.ink));
        let yes = button::button("Cancel the task", Rank::Danger, yes, theme);
        let no = button::button("Keep it", Rank::Other, no, theme);
        Some(
            line.child(asks)
                .child(yes.on_press(|s: &mut Window, tx: &mut Tx| s.cancel_task(tx)))
                .child(no.on_press(|s: &mut Window| {
                    if let Some(page) = &mut s.tasks {
                        page.does = Does::Reads;
                    }
                })),
        )
    }

    /// What one can do with the chosen task, for the right end of its bar.
    fn buttons(&self, page: &Tasks, theme: &Theme) -> Option<El> {
        let (id, task) = self.chosen_task()?;
        let is_away = self.machines[id.machine.0].server.now().is_none();
        if is_away || matches!(page.does, Does::Asks { .. }) {
            return None;
        }
        let go = self.place_of((id, task)).map(|_| {
            let go = button::button("Go to the pane", Rank::Other, Is::Ready, theme);
            go.no_window_drag()
                .on_press(|s: &mut Window, tx: &mut Tx| s.go_to_task(tx))
        });
        let has_agent = task.pane().is_some() || task.does_there.is_some();
        let more = (Group::of(task) == Group::Now).then(|| {
            let more = tools::more(&task.title, true, theme);
            more.on_press(move |s: &mut Window| s.find(Lists::Task { has_agent }))
        });
        let line = row().gap(STEP).items_center();
        Some(line.children(go).children(more))
    }

    /// The long texts: what the task is, and below it the thread. `room`: how wide they are, and what is free beside them.
    fn texts(&self, page: &Tasks, id: On<u64>, room: (f32, f32), is_24: bool) -> Option<El> {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let (width, side) = room;
        let whole = match page.whole()? {
            Ok(whole) if page.is_of(id, &whole.task) => whole,
            Ok(_) => return None,
            Err(why) => return Some(quiet(why, theme).wrap().w(width).ml(side)),
        };
        let links = self.links_of_task(id, &whole.task);
        let links = links.as_ref();
        let brief = brief(page, &whole.task, width, links, theme);
        let brief = brief.map(|brief| brief.ml(side).pt(BETWEEN_PARTS));
        let thread = self.thread(id, whole, room, is_24, links, theme);
        let all = col().key("task-thread").w_full().children(brief);
        Some(all.children(thread.map(|thread| thread.pt(BETWEEN_PARTS))))
    }

    /// The oldest first, with a line between two entries: what each one wrote, what the task waits for, and its result.
    /// Each day begins with its name.
    fn thread(
        &self,
        id: On<u64>,
        whole: &Whole,
        (width, side): (f32, f32),
        is_24: bool,
        links: Option<&Base>,
        theme: &Theme,
    ) -> Option<El> {
        let task = &whole.task;
        let teams = Teams::new(&self.machines);
        // Where the task is now comes after all that was written until then. In the same second, an agent that takes a
        // task writes after that, unless it was the answer that let it go on.
        let is_working = matches!(task.state, TaskState::Working { .. });
        let is_after = |entry: &Entry| match entry.since.cmp(&task.since) {
            Ordering::Less => false,
            Ordering::Equal => is_working && !matches!(entry.kind, EntryKind::Answer { .. }),
            Ordering::Greater => true,
        };
        let now = whole.thread.iter().position(is_after);
        let now = now.unwrap_or(whole.thread.len());
        let mut said: Vec<_> = whole.thread.iter().map(Said::Entry).collect();
        let state = match &task.state {
            TaskState::Done { report, .. } => report.as_deref().map(Said::Result),
            TaskState::Waits { on, .. } => self.awaited(id, whole, on),
            TaskState::Next | TaskState::Working { .. } => None,
        };
        if let Some(state) = state {
            said.insert(now, state);
        }
        if said.is_empty() {
            return None;
        }
        let times: Vec<_> = (said.iter())
            .map(|said| match said {
                Said::Entry(entry) => clock::here(entry.since),
                Said::Result(_) | Said::Awaited { .. } => clock::here(task.since),
            })
            .collect();
        let gone = (whole.gone > 0).then(|| {
            let gone = format!("{} older entries are gone", whole.gone);
            quiet(&gone, theme).ml(side).mt(STEP)
        });

        let doer = doer(task).unwrap_or_default();
        let room = width - PICTURE - GAP;
        // Quieter than the name above it.
        let mut words = theme.clone();
        words.colours.ink = resting(theme);
        let today = clock::here(self.time);
        let parts = said.iter().enumerate().map(|(nth, said)| {
            let (by, word, says) = match said {
                Said::Entry(entry) => {
                    let key = format!("task-entry-{}", entry.number);
                    let says = written(&key, &entry.text, room, links, &words);
                    let is_open = entry.kind == EntryKind::Question && !whole.has_answer(entry);
                    let open = is_open.then(|| quiet("No answer yet", theme).mt(4.0));
                    let word = match entry.kind {
                        EntryKind::Question => Some("Question"),
                        EntryKind::Answer { .. } => Some("Answer"),
                        _ => None,
                    };
                    let says = col().w(room).child(says).children(open);
                    ((&entry.by, known(entry, task)), word, says)
                }
                Said::Result(report) => {
                    let says = written("task-result", report, room, links, &words);
                    ((&doer, task.does.clone()), Some("Result"), says)
                }
                Said::Awaited { what, why } => {
                    let why = why.map(|why| written("task-why", why, room, links, &words));
                    let what = quiet(what, theme).wrap().w_full();
                    (
                        (&doer, task.does.clone()),
                        None,
                        col().w(room).child(what).children(why),
                    )
                }
            };
            let at = times[nth];
            let by = (by.0, &by.1);
            let (name, sign) = somebody(&teams, &self.machines, id.machine, by, true);
            let name = text(name).font(theme.title).color(rgb(theme.ink));
            let head = row().w_full().h(HEAD).gap(STEP).items_center();
            let head = head
                .child(name.min_w(0.0).truncate())
                .children(word.map(|word| kind(word, theme)))
                .child(quiet(&at.time(is_24), theme).nowrap());
            let sign = match sign {
                Some(sign) => sign.picture(theme),
                None => agent::pictured(rune::icon(&YOU, 22.0).color(rgb(theme.ink)), theme),
            };
            let message = col().w(room).gap(2.0).child(head).child(says);
            let entry = row().w_full().px(side).pt(ABOVE).pb(BELOW).gap(GAP);
            let entry = entry.hover_fill(ground::hover(theme));
            let is_new_day = nth == 0 || times[nth - 1].day != at.day;
            let line = match is_new_day {
                true => {
                    let own = times[nth..].iter().take_while(|one| one.day == at.day);
                    day_line(&at.date(&today), own.count(), theme)
                }
                false => between(1.0, theme).w_full(),
            };
            let part = col().w_full().child(line);
            part.child(entry.child(sign).child(message))
        });
        let mut parts: Vec<_> = parts.collect();
        if let Some(gone) = gone {
            parts.insert(0, gone);
        }
        Some(col().w_full().children(parts))
    }

    /// What a task waits for. A question in its thread says it there.
    fn awaited<'a>(&self, id: On<u64>, whole: &'a Whole, on: &'a WaitsFor) -> Option<Said<'a>> {
        let wanted = match on {
            WaitsFor::Person(wanted) | WaitsFor::Outside(wanted) => Some(wanted),
            WaitsFor::Task { .. } => None,
        };
        let asked = wanted.and_then(|wanted| wanted.question);
        if asked.is_some_and(|asked| whole.thread.iter().any(|entry| entry.number == asked)) {
            return None;
        }
        Some(Said::Awaited {
            what: format!("Waits for {}", self.wanted(id, &whole.task)?),
            why: wanted.and_then(|wanted| wanted.about.as_deref()),
        })
    }
}

/// One part of a thread as the page shows it.
enum Said<'a> {
    Entry(&'a Entry),
    Awaited { what: String, why: Option<&'a str> },
    Result(&'a str),
}

fn quiet(says: &str, theme: &Theme) -> El {
    let says = text(says.to_owned()).font(theme.aside);
    says.color(rgb(theme.quiet))
}

/// The line between two entries: as thick as those of a table in one, so that it is no weaker. `times`: how much of the
/// colour of a thin line it has.
fn between(times: f32, theme: &Theme) -> El {
    let line = theme.ground.line;
    let share = (line.share * times).min(1.0);
    el().h(LINE).fill(rgb(line.color).alpha(share))
}

/// Where a day begins: its name and how many entries it has, in the middle of a line that is stronger than the one
/// between two of them.
fn day_line(day: &str, count: usize, theme: &Theme) -> El {
    let half = || row().w(0.0).grow(1.0).items_center();
    let line = || between(2.0, theme).grow(1.0);
    let count = match count {
        1 => "1 entry".to_owned(),
        count => format!("{count} entries"),
    };
    let name = text(day.to_owned()).font(theme.strong);
    let name = row()
        .h(layout::BUTTON)
        .px(EDGE)
        .items_center()
        .radius(layout::BUTTON / 2.0)
        .child(name.color(rgb(theme.ink)).nowrap());
    row()
        .w_full()
        .items_center()
        // The ground under the mouse does not touch the name.
        .py(STEP)
        .child(half().child(line()))
        .child(ground::outlined(name, theme))
        .child(quiet(&count, theme).nowrap().ml(GAP))
        .child(half().child(line().ml(GAP)))
}

/// Which kind of entry it is, when it is more than a note.
fn kind(word: &str, theme: &Theme) -> El {
    let says = text(word.to_owned()).font(theme.medium);
    let part = row().h(HEAD).px(6.0).items_center();
    part.radius(round::PART)
        .fill(ground::control(theme))
        .child(says.color(rgb(theme.ink)).nowrap())
}

/// What to do, folded when it is long, and how one sees that it is done.
fn brief(page: &Tasks, task: &Task, width: f32, links: Option<&Base>, theme: &Theme) -> Option<El> {
    let about = task.about.as_deref();
    if about.is_none() && task.done_when.is_none() {
        return None;
    }
    let short = about.and_then(beginning);
    let shown = about.map(|about| {
        let shown = short.filter(|_| !page.shows_rest).unwrap_or(about);
        written("task-text", shown, width, links, theme)
    });
    let more = short.map(|_| fold(page.shows_rest, theme));
    let until = task.done_when.as_deref().map(|until| {
        let name = text("Done when").font(theme.name).color(rgb(theme.quiet));
        let says = written("task-done-when", until, width, links, theme);
        let above = match (about, short) {
            (None, _) => 0.0,
            (Some(_), None) => INNER,
            // The room around "Show more" is there already.
            (Some(_), Some(_)) => STEP,
        };
        col().w(width).pt(above).child(name).child(says)
    });
    let all = col().w(width).children(shown);
    Some(all.children(more).children(until))
}

/// A long text that somebody wrote, as Markdown. `links`: while the key of one is held.
fn written(key: &str, source: &str, width: f32, links: Option<&Base>, theme: &Theme) -> El {
    let font = (theme.font.size.to_bits(), theme.font.family);
    let version = (source, width.to_bits(), font, &theme.colours, links);
    memo(key.to_owned(), version, || {
        part(source, width, links, theme)
    })
}

/// Opens and folds the rest of a long brief. The arrow keys do it too.
fn fold(is_open: bool, theme: &Theme) -> El {
    let name = if is_open { "Show less" } else { "Show more" };
    let says = text(name).font(theme.name).color(rgb(theme.quiet));
    row()
        .key("task-fold")
        .role("button")
        .label(name)
        .expanded(is_open)
        .h(layout::ROW)
        .items_center()
        .hover_group()
        .cursor(rune::Cursor::Pointer)
        .on_press(|s: &mut Window| {
            if let Some(page) = &mut s.tasks {
                page.shows_rest = !page.shows_rest;
            }
        })
        .child(says.group_color(rgb(theme.ink)))
}

#[cfg(test)]
impl Tasks {
    /// What to do, as the page has it.
    pub fn text(&self) -> &str {
        let whole = self.whole().and_then(Result::ok);
        whole
            .and_then(|whole| whole.task.about.as_deref())
            .unwrap_or("")
    }
}

#[cfg(test)]
impl Window {
    pub fn chosen_id(&self) -> Option<u64> {
        self.chosen_task().map(|(id, _)| id.id)
    }

    pub fn asks_to_cancel(&self) -> bool {
        self.tasks
            .as_ref()
            .is_some_and(|page| matches!(page.does, Does::Asks { .. }))
    }
}

impl Tasks {
    /// Whether the texts are of this task: numbers are only of one machine.
    fn is_of(&self, id: On<u64>, whole: &Task) -> bool {
        let of = match &self.texts {
            Texts::Nothing => None,
            Texts::Asked { of, .. } | Texts::Here { of, .. } => Some(of.0),
        };
        of == Some(id) && whole.id == id.id
    }
}

/// Who gave a task, does it, or wrote: the name and the sign. Without a sign, it is the person. `is_over`: as they were
/// then, and else as the sidebar has them now. Their pane can be gone, or on a machine that the window does not have.
fn somebody(
    teams: &Teams,
    machines: &[Machine],
    at: At,
    (by, who): (&Giver, &Who),
    is_over: bool,
) -> (String, Option<Sign>) {
    let (name, sign) = seen(teams, machines, at, (by, who), is_over);
    let name = name.unwrap_or_else(|| match by {
        Giver::There { from_there } => format!("an agent on {}", from_there.host),
        Giver::Pane { .. } | Giver::Nobody {} => "an agent".to_owned(),
    });
    (name, sign)
}

/// The same, without a name when nobody knows it.
fn seen(
    teams: &Teams,
    machines: &[Machine],
    at: At,
    (by, who): (&Giver, &Who),
    is_over: bool,
) -> (Option<String>, Option<Sign>) {
    if let Giver::Nobody {} = by {
        return (Some("you".to_owned()), None);
    }
    let who = all_of(by, who);
    let pane = team::giver(machines, at, by);
    let app = who.app.as_deref();
    let then = (who.name.as_ref().map(Label::as_str)).or(app.map(agent::name));
    let then = then.map(str::to_owned);
    let now = pane.and_then(|pane| teams.called(pane));
    let name = if is_over { then.or(now) } else { now.or(then) };
    let now = pane.and_then(|pane| teams.sign(pane));
    let sign = app
        .map(Sign::of_agent)
        .or(now.filter(|sign| sign.is_agent()));
    (name, Some(sign.unwrap_or(Sign::Agent)))
}

/// Whether it is an orchestrator of a project that has more than one.
fn is_one_of_several(machines: &[Machine], pane: On<PaneId>) -> bool {
    let blocks = sidebar::blocks(machines);
    let mut leads = blocks.iter().map(|block| team::leads(&block.members));
    leads.any(|mut leads| leads.clone().count() > 1 && leads.any(|lead| lead == pane))
}

/// One on another machine has it with itself.
fn all_of(by: &Giver, who: &Who) -> Who {
    match by {
        Giver::There { from_there } => from_there.who().or(who),
        Giver::Pane { .. } | Giver::Nobody {} => who.clone(),
    }
}

/// Who was in the pane that wrote this. An older Kea did not keep it, but the task can know the same pane.
fn known(entry: &Entry, task: &Task) -> Who {
    let who = all_of(&entry.by, &entry.who);
    if !who.is_unknown() {
        return who;
    }
    let place = |by: &Giver| match by {
        Giver::There { from_there } => Some((Some(from_there.machine.clone()), from_there.pane?)),
        Giver::Pane { from } => Some((None, *from)),
        Giver::Nobody {} => None,
    };
    let own = place(&entry.by);
    let is_it = |by: &Giver| own.is_some() && place(by) == own;
    match doer(task) {
        Some(by) if is_it(&by) => all_of(&by, &task.does),
        _ if is_it(&task.giver) => all_of(&task.giver, &task.gave),
        _ => who,
    }
}

/// Who does it, or did it. `None`: nobody yet, or it was done before Kea kept this.
fn doer(task: &Task) -> Option<Giver> {
    let there = task.does_there.clone();
    let there = there.map(|from_there| Giver::There { from_there });
    there.or_else(|| task.by().map(|from| Giver::Pane { from }))
}

/// Of a long text the first paragraph, and a title before it, when more comes below that.
fn beginning(source: &str) -> Option<&str> {
    let source = source.trim();
    if source.lines().count() <= LONG.0 && source.len() <= LONG.1 {
        return None;
    }
    let mut ends = source.match_indices("\n\n").map(|(end, _)| end);
    let end = match source.starts_with('#') {
        true => ends.nth(1),
        false => ends.next(),
    };
    Some(&source[..end?])
}

/// The name of who does it, or did it. `None`: nobody yet.
pub fn who(teams: &Teams, machines: &[Machine], at: At, task: &Task) -> Option<String> {
    let Some(by) = doer(task) else {
        return task.is_done().then(|| "an agent".to_owned());
    };
    let (name, _) = somebody(teams, machines, at, (&by, &task.does), task.is_done());
    let is_here =
        || team::doer(machines, at, task).is_some_and(|pane| teams.called(pane).is_some());
    Some(match &task.does_there {
        Some(there) if !there.who().is_unknown() && !is_here() => {
            format!("{name} on {}", there.host)
        }
        None if task.no_agent => format!("{name}, no agent"),
        _ => name,
    })
}

/// With the machine, when who does it is on another one than this window.
pub fn project_of(machines: &[Machine], id: On<u64>, task: &Task) -> String {
    let machine = &machines[id.machine.0];
    let mut projects = machine.server.last().into_iter().flat_map(|w| &w.projects);
    let project = projects.find(|project| project.id == task.project);
    let is_everywhere = project.is_some_and(|project| !project.place.is_local());
    let project = match (&task.giver, project) {
        // That of the one that gave it: a place for guests can have a number, and is not shown without a pane.
        (Giver::There { from_there }, None) => from_there.project.as_ref().map(|one| &one.name),
        (_, project) => project.map(|project| match &project.owner {
            Owner::Guest { guest_of } => &guest_of.project.name,
            Owner::Here {} => &project.name,
        }),
    };
    let project = project.map_or("", |name| &name[..]);
    let doer = team::doer(machines, id.machine, task).map(|pane| pane.machine);
    // What nobody does yet in a project of all machines is on none of them.
    let at = doer.or((!is_everywhere).then_some(id.machine));
    match at.filter(|at| *at != HERE) {
        Some(at) => format!("{project}, {}", machines[at.0].name),
        None => project.to_owned(),
    }
}

/// A row of a small list below a name, such as the projects. `is_at`: the keys are on it.
pub fn choice(name: String, is_chosen: bool, is_at: bool, theme: &Theme) -> El {
    let check = is_chosen.then(|| rune::icon(&CHECK, layout::icon::SMALL).color(rgb(theme.ink)));
    let line = row()
        .role("menuitemradio")
        .label(name.clone())
        .h(layout::SMALL_BUTTON)
        .pl(6.0)
        .pr(12.0)
        .gap(6.0)
        .items_center()
        .radius(round::PART)
        .cursor(rune::Cursor::Pointer)
        .child(el().size(16.0, 16.0).center().children(check))
        .child(text(name).font(theme.font).color(rgb(theme.ink)).nowrap());
    match is_at {
        true => line.fill(ground::chosen(theme)),
        false => line.hover_fill(ground::hover(theme)),
    }
}

/// In a narrow window, from the chosen task to the list.
fn back(theme: &Theme) -> El {
    let sign = rune::icon(&BACK, layout::icon::FULL).color(rgb(theme.quiet));
    let name = text(NAME).font(theme.medium).color(rgb(theme.quiet));
    row()
        .key("tasks-back")
        .role("button")
        .label(format!("Back to {NAME}"))
        .h(layout::BUTTON)
        .pr(STEP)
        .gap(4.0)
        .items_center()
        .radius(round::CONTROL)
        .no_window_drag()
        .cursor(rune::Cursor::Pointer)
        .hover_group()
        .hover_fill(ground::hover(theme))
        .on_press(|s: &mut Window| {
            if let Some(page) = &mut s.tasks {
                page.does = Does::Chooses;
            }
        })
        .child(sign.group_color(rgb(theme.ink)))
        .child(name.group_color(rgb(theme.ink)))
}

/// Of each project that has tasks here, once: the one that counts for it, and its name, with the machine when it is
/// another one. The project from before the page comes first.
fn projects(machines: &[Machine], here: Option<On<ProjectId>>) -> Vec<(On<ProjectId>, String)> {
    let shared = shared(machines);
    let counts = |project| shared.get(&project).copied().unwrap_or(project);
    let mut all: Vec<On<ProjectId>> = here.map(counts).into_iter().collect();
    for (_, own) in groups(machines, None) {
        for (id, task) in own {
            let project = id.machine.on(task.project);
            if !all.contains(&project) {
                all.push(project);
            }
        }
    }
    let named = all.into_iter().map(|project| {
        let name = project_name(machines, project).unwrap_or_else(|| "A project".to_owned());
        (project, name)
    });
    named.collect()
}

/// As the sidebar has it, with the machine when it is another one than this window's.
fn project_name(machines: &[Machine], project: On<ProjectId>) -> Option<String> {
    let work = machines[project.machine.0].server.last()?;
    let found = work.projects.iter().find(|one| one.id == project.id)?;
    let name = match &found.owner {
        Owner::Guest { guest_of } => &guest_of.project.name,
        Owner::Here {} => &found.name,
    };
    let name: String = match name.chars().count() > MOST_NAME {
        true => name.chars().take(MOST_NAME).chain(['…']).collect(),
        false => name.clone(),
    };
    Some(match project.machine {
        machine if machine == HERE || !found.place.is_local() => name,
        machine => format!("{name}, {}", machines[machine.0].name),
    })
}
