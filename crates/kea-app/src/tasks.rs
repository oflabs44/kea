//! The Board: what the tasks of a project do and did, as a page of this window alone, to read. The rows come from the
//! state of each server. The long texts come from `task.show`, only for the chosen task.

use std::cmp::Reverse;
use std::collections::HashMap;

use kea_client::{Entry, EntryKind, Giver, Owner, ProjectId, Task, TaskState, WaitsFor};
use rune::{El, Icon, ScrollSpec, Tx, col, el, memo, row, spacer, text};
use serde_json::{Map, Value, json};

use crate::agent;
use crate::button::{self, Is, Rank};
use crate::draw::rgb;
use crate::editor::page::part;
use crate::footer::{ago, passed};
use crate::ground;
use crate::layout::{self, EDGE, INNER, LINE, OVER, Rect, STEP, TITLE, round};
use crate::link::{Answer, Ended, clean};
use crate::machine::{At, HERE, Machine, On};
use crate::order::Did;
use crate::page;
use crate::panel::{Choice, Lists, step};
use crate::shortcuts::InList;
use crate::sidebar::{
    self, APART, BETWEEN, FIRST, SECOND, SIDE, TWO, Waiting, chevron, named, resting,
};
use crate::team::{self, Teams};
use crate::theme::{Theme, sized};
use crate::tools;
use crate::window::{Which, Window, bar, cross};

pub const NAME: &str = "Board";

/// In the style of the other signs.
pub static SIGN: Icon = Icon::svg(
    "tasks",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m1.5 4 1.5 1.5L5.5 3M8 4.25h6.5M1.5 11 3 12.5 5.5 10M8 11.25h6.5"/></svg>"#,
);

static BACK: Icon = Icon::svg(
    "back",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="M10 3.5 5.5 8l4.5 4.5"/></svg>"#,
);

const LIST_KEY: &str = "tasks-list";
/// Of a project, in the switch.
const MOST_NAME: usize = 24;
/// From here on, the list and the chosen task are beside each other.
const WIDE: f32 = 760.0;
const LIST: f32 = 320.0;
/// The time of an entry in a thread.
const WHEN: f32 = 44.0;
/// Longer lines are hard to read.
const LONGEST: f32 = 680.0;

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

/// `Chooses` becomes `Reads` with Enter or a click, and `Asks` with "Cancel". Escape goes one back, and another task
/// is chosen in `Chooses`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Does {
    Chooses,
    /// In a narrow window, the task takes the place of the list.
    Reads,
    /// Whether to take the chosen task away for ever. `is_yes`: what Enter answers, and that begins with no.
    Asks {
        is_yes: bool,
    },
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

/// Of each task of a machine what `task.list` says last of it: the first line of its result, or of its newest entry. The
/// state has it not.
#[derive(Default)]
enum Lasts {
    #[default]
    Nothing,
    /// `of`: as the state had them. `before`: what was said before a change.
    Asked {
        of: Marks,
        answer: Answer,
        before: HashMap<u64, String>,
    },
    Here {
        of: Marks,
        says: HashMap<u64, String>,
    },
}

/// Of each task its number, how many entries it had, and its state. With another one, its last line can be another too.
type Marks = Vec<(u64, u64, &'static str)>;

impl Lasts {
    fn of(&self) -> Option<&Marks> {
        match self {
            Lasts::Nothing => None,
            Lasts::Asked { of, .. } | Lasts::Here { of, .. } => Some(of),
        }
    }

    fn says(&self) -> Option<&HashMap<u64, String>> {
        match self {
            Lasts::Nothing => None,
            Lasts::Asked { before: says, .. } | Lasts::Here { says, .. } => Some(says),
        }
    }
}

/// Whose tasks have a row.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Of {
    All,
    /// The project of the tab from before the page.
    Project,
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
    lasts: HashMap<At, Lasts>,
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

    fn last(&self, id: On<u64>) -> Option<&String> {
        self.lasts.get(&id.machine)?.says()?.get(&id.id)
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
        match &mut self.tasks {
            None => {
                self.tasks = Some(Tasks {
                    of: Of::Project,
                    at: None,
                    nth: 0,
                    does: Does::Chooses,
                    shows_rest: false,
                    texts: Texts::Nothing,
                    lasts: HashMap::new(),
                });
            }
            Some(page) if !is_shown => page.of = Of::Project,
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

    /// The project that the page has alone.
    fn only(&self, page: &Tasks) -> Option<On<ProjectId>> {
        let (project, _) = self.project().filter(|_| page.of == Of::Project)?;
        Some(project.machine.on(project.id.id))
    }

    /// All tasks, or only those of this project.
    pub fn turn_tasks(&mut self) {
        let has_project = self.project().is_some();
        if let Some(page) = &mut self.tasks {
            page.of = match page.of {
                Of::All if has_project => Of::Project,
                Of::All | Of::Project => Of::All,
            };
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

    /// After news of a server.
    pub fn take_tasks(&mut self) -> bool {
        // Both, each time.
        self.take_chosen() | self.take_lasts()
    }

    /// Asks each machine again when something changed that a last line can come from.
    fn take_lasts(&mut self) -> bool {
        let Some(mut page) = self.tasks.take() else {
            return false;
        };
        let mut is_new = false;
        for (at, machine) in self.machines.iter().enumerate() {
            let Some(work) = machine.server.now().filter(|work| !work.tasks.is_empty()) else {
                continue;
            };
            let marks = work.tasks.iter();
            let marks: Marks = marks.map(|t| (t.id, t.entries, word(t))).collect();
            let lasts = page.lasts.entry(At(at)).or_default();
            if lasts.of() != Some(&marks)
                && let Some(answer) = self.call("task.list", At(at), None, Map::new())
            {
                let before = lasts.says().cloned().unwrap_or_default();
                *lasts = Lasts::Asked {
                    of: marks,
                    answer,
                    before,
                };
            }
            if let Lasts::Asked { of, answer, before } = lasts
                && let Some(ended) = answer.take()
            {
                let (of, before) = (std::mem::take(of), std::mem::take(before));
                *lasts = match ended {
                    Ended::Did(mut result) => {
                        let tasks = result.remove("tasks").unwrap_or_default();
                        let tasks: Vec<Task> = serde_json::from_value(tasks).unwrap_or_default();
                        let says = tasks.into_iter().filter_map(|t| Some((t.id, t.last?)));
                        let says = says.collect();
                        Lasts::Here { of, says }
                    }
                    // The rows do without.
                    Ended::Refused(_) => Lasts::Here { of, says: before },
                    Ended::Lost => Lasts::Nothing,
                };
                is_new = true;
            }
        }
        self.tasks = Some(page);
        is_new
    }

    /// Keeps a task chosen, and asks for its texts when it is another one than before.
    fn take_chosen(&mut self) -> bool {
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
        let reads = is_narrow && page.does != Does::Chooses;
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
            Does::Chooses | Does::Reads => page.does = Does::Asks { is_yes: false },
            Does::Asks { .. } => {
                page.does = Does::Reads;
                self.change_task("cancel", tx);
            }
        }
    }

    /// `at`: its place. `buttons`: as for [`bar`].
    pub fn tasks_view(&self, page: &Tasks, at: Rect, buttons: (f32, f32)) -> El {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let close = cross(format!("Close {NAME}"), true, theme);
        let close = close.on_press(|s: &mut Window, tx: &mut Tx| s.close_page(tx));
        let is_narrow = at.w < WIDE;
        let reads = is_narrow && page.does != Does::Chooses;
        let bar = bar(buttons).window_drag();
        let bar = if reads {
            bar.child(back(theme)).child(spacer())
        } else {
            let title = text(NAME).font(theme.medium).color(rgb(theme.ink));
            let find = tools::lens("Find a task", theme).mr(STEP);
            bar.child(sidebar::sign_of_page(Which::Tasks, theme.ink))
                .child(title.ml(STEP - OVER))
                .children(self.wrong(at.w / 2.0))
                .child(spacer())
                .child(find.on_press(|s: &mut Window, tx: &mut Tx| s.find_task(tx)))
                .children(self.whose(page))
        };
        let groups = groups(&self.machines, self.only(page));
        let room = at.h - TITLE;
        let body = row().w_full().h(room);
        let body = if groups.is_empty() {
            let says = match page.of {
                Of::All => "No tasks yet.",
                Of::Project => "No tasks in this project.",
            };
            let says = text(says).font(theme.font).color(rgb(theme.quiet));
            body.center().px(EDGE).child(says)
        } else if reads {
            body.children(self.chosen_view(page, at.w, is_narrow))
        } else if is_narrow {
            body.child(self.list(page, &groups, at.w))
        } else {
            let width = at.w - LIST - SIDE;
            let card = col().w(width).h(room - SIDE).padding(LINE);
            let card = ground::outlined(card.radius(round::CARD), theme);
            let card = card.children(self.chosen_view(page, width - 2.0 * LINE, is_narrow));
            body.child(self.list(page, &groups, LIST)).child(card)
        };
        let all = col().w_full().h_full().label(NAME);
        all.child(bar.child(close)).child(body)
    }

    /// The switch between all tasks and those of this project. The one that counts has the ground of a chosen row.
    fn whose(&self, page: &Tasks) -> Option<El> {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let (project, _) = self.project()?;
        // One chooses it as a value in the settings, and a long name gives way.
        let name: String = match project.id.name.chars().count() > MOST_NAME {
            true => project
                .id
                .name
                .chars()
                .take(MOST_NAME)
                .chain(['…'])
                .collect(),
            false => project.id.name.clone(),
        };
        let values = [(Of::All, "All projects".to_owned()), (Of::Project, name)];
        let both = page::one_of(values, page.of, theme.line, theme, |s, of, _| {
            if s.tasks.as_ref().is_some_and(|page| page.of != of) {
                s.turn_tasks();
            }
        });
        Some(both.role("group").label("Whose tasks").mr(STEP))
    }

    fn list(&self, page: &Tasks, groups: &[(Group, Vec<Item>)], width: f32) -> El {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let is_mixed = self.only(page).is_none();
        let teams = Teams::new(&self.machines);
        let groups = groups.iter().enumerate().map(|(nth, (group, own))| {
            let name = named(group.name(), sized(theme.strong, 0.5), theme.ink);
            let head = row().h(layout::ROW).px(SIDE).items_center().child(name);
            let rows = own.iter().map(|item| {
                let project = is_mixed.then(|| project_of(&self.machines, item.0, item.1));
                self.task_row(page, *item, project, &teams, theme)
            });
            let above = if nth == 0 { 0.0 } else { APART };
            let part = col().w_full().pt(above).gap(BETWEEN);
            part.child(head).children(rows)
        });
        let list = col().key(LIST_KEY).role("listbox").label(NAME);
        let list = list.w(width).h_full().px(SIDE).pt(SIDE).pb(SIDE);
        list.children(groups).scroll(ScrollSpec::default())
    }

    /// Its title, and what one knows of it. What waits or is next is quiet.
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
        let says = match self.wanted(id, task) {
            Some(wanted) => format!("waits for {wanted}"),
            None => (page.last(id).cloned())
                .or_else(|| who(teams, &self.machines, id.machine, task))
                .unwrap_or_else(|| "nobody has it yet".to_owned()),
        };
        let small = |says: String| {
            text(says)
                .font(theme.small)
                .color(rgb(theme.quiet))
                .nowrap()
        };
        let ring = is_working.then(|| agent::working(theme).ml(STEP));
        let name = named(&task.title, sized(theme.medium, 1.0), color).grow(1.0);
        let first = row().w_full().h(FIRST).items_center();
        // Nearer to the title than to the edge.
        let second = row()
            .mt(TWO - 6.0 - FIRST - SECOND)
            .w_full()
            .h(SECOND)
            .items_center()
            .gap(STEP);
        let label = format!("{}, {}, {says}", task.title, word(task));
        let line = col()
            .key(key_of(id))
            .role("option")
            .label(label)
            .w_full()
            .h(TWO)
            .pl(SIDE)
            .pr(12.0)
            .radius(round::CONTROL)
            .focusable(false)
            .press_on_down()
            .on_press(move |s: &mut Window, tx: &mut Tx| s.read_task(id, tx));
        let line = match is_chosen {
            true => line.fill(ground::chosen(theme)),
            false => line.hover_fill(ground::hover(theme)),
        };
        let is_away = self.machines[id.machine.0].server.now().is_none();
        line.opacity(if is_away { 0.5 } else { 1.0 })
            .child(first.child(name).children(ring))
            .child(
                second
                    .children(project.map(small))
                    .child(named(&says, theme.small, theme.quiet).grow(1.0))
                    .child(small(ago(task.since, self.time))),
            )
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

    /// All of the chosen task. Only its long texts come later, below all else, so that nothing moves.
    fn chosen_view(&self, page: &Tasks, width: f32, is_narrow: bool) -> Option<El> {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let (id, task) = self.chosen_task()?;
        let quiet = |says: String| text(says).font(theme.font).color(rgb(theme.quiet));
        let side = if is_narrow { INNER } else { 24.0 };
        let room = (width - 2.0 * side).min(LONGEST).floor();
        let teams = Teams::new(&self.machines);
        let passed = passed(task.since, self.time);
        let state = match &task.state {
            TaskState::Done { .. } => format!("Finished, {passed} ago"),
            _ => format!("{}, {passed}", word(task)),
        };
        let from = wrote(&teams, id.machine, &task.giver);
        let does = who(&teams, &self.machines, id.machine, task).map(|name| {
            let pane = team::doer(&self.machines, id.machine, task);
            let pane = pane.filter(|pane| pane.machine != HERE && teams.called(*pane).is_some());
            match pane {
                Some(pane) => format!("{name} on {}", self.machines[pane.machine.0].name),
                None => name,
            }
        });
        let does = does.map_or_else(String::new, |does| format!("{does}, "));
        let does = quiet(format!("{does}from {from}"));
        let title = text(task.title.clone()).font(theme.question);
        let title = title.color(rgb(theme.ink)).wrap().w_full();
        let does = does.min_w(0.0).truncate();
        let facts = match is_narrow {
            true => col().w_full(),
            false => row().w_full().gap(EDGE),
        };
        let facts = facts.child(quiet(state).nowrap()).child(does);
        let words = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .child(title)
            .child(facts);
        let buttons = self.buttons(page, (id, task));
        let (beside, below) = match (page.does, is_narrow) {
            (Does::Asks { .. }, _) | (_, true) => (None, buttons),
            _ => (buttons, None),
        };
        let head = col()
            .w_full()
            .px(side)
            .pt(if is_narrow { STEP } else { 18.0 })
            .pb(EDGE)
            .gap(EDGE)
            .child(row().w_full().gap(EDGE).child(words).children(beside))
            .children(below);
        let body = col().key(text_key(id)).w_full().grow(1.0).min_h(0.0);
        // The most important of a task that waits.
        let wanted = self.wanted(id, task).map(|wanted| {
            let says = text(format!("For {wanted}")).font(theme.font);
            says.color(rgb(theme.ink)).wrap().w(room)
        });
        let body = body.px(side).pb(20.0).gap(20.0).children(wanted);
        let body = body.children(self.texts(page, id, room));
        let all = col().w(width).h_full().child(head);
        Some(all.child(body.scroll(ScrollSpec::default())))
    }

    /// What one can do with it, or the question before it goes for ever.
    fn buttons(&self, page: &Tasks, (id, task): Item) -> Option<El> {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let line = row().h(layout::BUTTON).gap(STEP).items_center();
        let machine = &self.machines[id.machine.0];
        let is_open = Group::of(task) == Group::Now;
        if machine.server.now().is_none() {
            let trouble = machine.server.trouble().filter(|_| is_open)?;
            let says = text(format!("{}: {trouble}", machine.name)).font(theme.font);
            return Some(line.child(says.color(rgb(theme.quiet)).nowrap()));
        }
        if let Does::Asks { is_yes } = page.does {
            let [yes, no] = [is_yes, !is_yes].map(|is_chosen| match is_chosen {
                true => Is::Chosen,
                false => Is::Ready,
            });
            let asks = "Take this task away for ever?";
            let asks = text(asks).font(theme.font).color(rgb(theme.ink));
            let yes = button::button("Cancel the task", Rank::Danger, yes, theme);
            let no = button::button("Keep it", Rank::Other, no, theme);
            return Some(
                line.child(asks)
                    .child(yes.on_press(|s: &mut Window, tx: &mut Tx| s.cancel_task(tx)))
                    .child(no.on_press(|s: &mut Window| {
                        if let Some(page) = &mut s.tasks {
                            page.does = Does::Reads;
                        }
                    })),
            );
        }
        let go = self.place_of((id, task)).map(|_| {
            let go = button::button("Go to the pane", Rank::Other, Is::Ready, theme);
            go.on_press(|s: &mut Window, tx: &mut Tx| s.go_to_task(tx))
        });
        let has_agent = task.pane().is_some() || task.does_there.is_some();
        let more = is_open.then(|| {
            let more = tools::more(&task.title, true, theme);
            more.on_press(move |s: &mut Window| s.find(Lists::Task { has_agent }))
        });
        let all: Vec<_> = [go, more].into_iter().flatten().collect();
        (!all.is_empty()).then(|| line.children(all))
    }

    /// Of a finished one the result, and how it went below it. Else why it waits, what to do, and the thread.
    fn texts(&self, page: &Tasks, id: On<u64>, width: f32) -> Option<El> {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let quiet = |says: &str| {
            text(says.to_owned())
                .font(theme.font)
                .color(rgb(theme.quiet))
        };
        let whole = match page.whole()? {
            Ok(whole) if page.is_of(id, &whole.task) => whole,
            Ok(_) => return None,
            Err(why) => return Some(quiet(why).wrap().w(width)),
        };
        let task = &whole.task;
        let says = |source: &str| written("task-text", source, width, theme);
        let about = task.about.as_deref();
        let has_thread = !whole.thread.is_empty();
        let all = col().w(width).gap(20.0);
        let all = match &task.state {
            TaskState::Done { report, .. } => {
                let result = report.as_deref().map(says);
                let has_way = about.is_some() || task.done_when.is_some() || has_thread;
                if !has_way && result.is_none() {
                    return Some(quiet("Nothing more is written down."));
                }
                // Without a result, there is nothing to fold it below.
                let folds = has_way && result.is_some();
                let is_open = page.shows_rest || !folds;
                let way = folds.then(|| fold("How it went", is_open, theme));
                let way = way.into_iter().chain(is_open.then(|| {
                    let about = about.map(says);
                    let until = task.done_when.as_deref();
                    let until = until.map(|until| done_when(until, width, theme));
                    let thread = has_thread.then(|| self.thread(id, whole, width));
                    let all = col().w_full().gap(20.0);
                    all.children(about).children(until).children(thread)
                }));
                all.children(result)
                    .child(col().w_full().gap(4.0).children(way))
            }
            state => {
                let why = match state {
                    TaskState::Waits {
                        on: WaitsFor::Person(what) | WaitsFor::Outside(what),
                        ..
                    } => what.about.as_deref(),
                    _ => None,
                };
                if why.is_none() && about.is_none() && task.done_when.is_none() && !has_thread {
                    return Some(quiet("Nothing more is written down."));
                }
                // A long brief must not push the thread out of sight.
                let short = about.and_then(beginning).filter(|_| has_thread);
                let brief = about.map(|about| {
                    let is_open = page.shows_rest;
                    let shown = short.filter(|_| !is_open).unwrap_or(about);
                    let name = if is_open { "Less" } else { "More" };
                    let more = short.map(|_| fold(name, is_open, theme));
                    col().w_full().gap(4.0).child(says(shown)).children(more)
                });
                let until = task.done_when.as_deref();
                let until = until.map(|until| done_when(until, width, theme));
                let thread = has_thread.then(|| self.thread(id, whole, width));
                all.children(why.map(says))
                    .children(brief)
                    .children(until)
                    .children(thread)
            }
        };
        Some(all)
    }

    /// Notes are quiet. A question has its answers below it, wherever they came.
    fn thread(&self, id: On<u64>, whole: &Whole, width: f32) -> El {
        let theme = &self.theme.on(&self.theme.grounds.page);
        let mut quiet = theme.clone();
        quiet.colours.ink = theme.quiet;
        let small = |says: String| text(says).font(theme.small).color(rgb(theme.quiet));
        let teams = Teams::new(&self.machines);
        let doer = whole.task.pane();
        let width = width - WHEN - EDGE;
        // The notes of who does the task need no name.
        let has_name = |entry: &Entry| {
            let is_doer = doer.is_some() && entry.by.pane() == doer;
            entry.kind != EntryKind::Note || !is_doer
        };
        let one = |entry: &Entry, theme: &Theme| {
            let key = format!("task-entry-{}", entry.number);
            let name = has_name(entry).then(|| small(wrote(&teams, id.machine, &entry.by)));
            let name = name.map(|name| name.truncate());
            let says = written(&key, &entry.text, width, theme);
            col().w(width).children(name).child(says)
        };
        // What the task waits for stands above all else already.
        let above = match &whole.task.state {
            TaskState::Waits {
                on: WaitsFor::Person(what) | WaitsFor::Outside(what),
                ..
            } => what.question.map(|number| (number, what.title.trim())),
            _ => None,
        };
        let has = |number: u64| whole.thread.iter().any(|entry| entry.number == number);
        let entries = whole.thread.iter().filter_map(|entry| {
            let says = match entry.kind {
                EntryKind::Note => one(entry, &quiet),
                EntryKind::Answer { to } if has(to) => return None,
                EntryKind::Answer { .. } => one(entry, theme),
                EntryKind::Question if above == Some((entry.number, entry.text.trim())) => {
                    return None;
                }
                EntryKind::Question => {
                    let to = EntryKind::Answer { to: entry.number };
                    let answers = whole.thread.iter().filter(|answer| answer.kind == to);
                    let answers: Vec<_> = answers.map(|answer| one(answer, theme)).collect();
                    let open = answers
                        .is_empty()
                        .then(|| small("No answer yet".to_owned()));
                    let says = col().gap(STEP).child(one(entry, theme));
                    says.children(answers).children(open)
                }
            };
            // Level with the first line beside it.
            let above = if has_name(entry) { 0.0 } else { 2.0 };
            let when = small(ago(entry.since, self.time)).nowrap().w(WHEN);
            let when = el().pt(above).child(when);
            Some(row().w_full().gap(EDGE).child(when).child(says))
        });
        let gone = (whole.gone > 0).then(|| small(format!("{} older ones are gone", whole.gone)));
        let all = col().key("task-thread").w_full().gap(EDGE);
        all.children(gone).children(entries)
    }
}

/// A long text that somebody wrote, as Markdown.
fn written(key: &str, source: &str, width: f32, theme: &Theme) -> El {
    let font = (theme.font.size.to_bits(), theme.font.family);
    let version = (source, width.to_bits(), font, &theme.colours);
    memo(key.to_owned(), version, || part(source, width, theme))
}

/// How one sees that a task is done.
fn done_when(says: &str, width: f32, theme: &Theme) -> El {
    let name = text("Done when").font(theme.small);
    let name = name.color(rgb(theme.quiet));
    let says = written("task-done-when", says, width, theme);
    col().w_full().child(name).child(says)
}

/// Opens and folds what is below it. The arrow keys do it too.
fn fold(name: &'static str, is_open: bool, theme: &Theme) -> El {
    let sign = el().ml(-OVER).child(chevron(is_open, theme));
    let says = text(name).font(theme.font).color(rgb(theme.quiet));
    row()
        .key("task-fold")
        .role("button")
        .label(name)
        .expanded(is_open)
        .h(layout::ROW)
        .gap(4.0)
        .items_center()
        .hover_group()
        .cursor(rune::Cursor::Pointer)
        .on_press(|s: &mut Window| {
            if let Some(page) = &mut s.tasks {
                page.shows_rest = !page.shows_rest;
            }
        })
        .child(sign)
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

/// The name of a pane, as the sidebar has it.
fn called(teams: &Teams, pane: On<kea_client::PaneId>) -> String {
    let name = teams.called(pane);
    name.unwrap_or_else(|| "a closed pane".to_owned())
}

/// Who gave a task, or wrote in its thread.
fn wrote(teams: &Teams, at: At, by: &Giver) -> String {
    match by {
        Giver::Nobody {} => "you".to_owned(),
        Giver::Pane { from } => called(teams, at.on(*from)),
        Giver::There { from_there } => format!("an agent on {}", from_there.host),
    }
}

/// The first paragraph, and a title before it, when more comes below that.
fn beginning(source: &str) -> Option<&str> {
    let source = source.trim();
    let mut ends = source.match_indices("\n\n").map(|(end, _)| end);
    let end = match source.starts_with('#') {
        true => ends.nth(1),
        false => ends.next(),
    };
    Some(&source[..end?])
}

/// Who does it, or did it. `None`: nobody yet.
pub fn who(teams: &Teams, machines: &[Machine], at: At, task: &Task) -> Option<String> {
    if let Some(there) = &task.does_there {
        let known = team::doer(machines, at, task).and_then(|pane| teams.called(pane));
        return Some(known.unwrap_or_else(|| format!("an agent on {}", there.host)));
    }
    Some(match task.by() {
        Some(pane) if task.no_agent => format!("{}, no agent", called(teams, at.on(pane))),
        Some(pane) => called(teams, at.on(pane)),
        None if Group::of(task) == Group::Finished => "a closed pane".to_owned(),
        None => return None,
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
