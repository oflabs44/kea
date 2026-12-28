//! The tasks of all projects and machines as a tab of this window alone: what needs the person comes first. The rows
//! come from the state of each server. The long texts come from `task.show`, only for the chosen task.

use std::collections::HashMap;

use kea_client::theme::Rgb;
use kea_client::{Giver, Owner, ProjectId, Task, TaskState, WaitsFor};
use rune::{Anim, Cursor, El, Icon, ScrollSpec, Tx, col, el, memo, row, spacer, text, tok};
use serde_json::{Map, json};

use crate::agent::DOT;
use crate::button::{self, Is, Rank};
use crate::draw::rgb;
use crate::editor::page::part;
use crate::footer::{ago, passed};
use crate::layout::{self, EDGE, LINE, OVER, Rect, SIGN as LOOKS, STEP, TITLE};
use crate::link::{Answer, Ended, clean};
use crate::machine::{At, HERE, Machine, On};
use crate::order::Did;
use crate::panel::{Choice, step};
use crate::shortcuts::InList;
use crate::sidebar::{self, ABOVE, Waiting, chevron};
use crate::team::{self, Teams};
use crate::theme::Theme;
use crate::window::{Which, Window, bar, cross};

pub const NAME: &str = "Tasks";

/// In the style of the other signs.
pub static SIGN: Icon = Icon::svg(
    "tasks",
    r#"<svg viewBox="0 0 16 16"><path fill="none" stroke="currentColor" stroke-width="1.5" d="m1.5 4 1.5 1.5L5.5 3M8 4.25h6.5M1.5 11 3 12.5 5.5 10M8 11.25h6.5"/></svg>"#,
);

const LIST_KEY: &str = "tasks-list";
const ROW: f32 = 48.0;
/// The name of a group, with the line below it.
const HEAD: f32 = layout::ROW + LINE;
/// Where the words of a row begin, below the name of its group.
const WORDS: f32 = EDGE + LOOKS + STEP;
/// Of one that nobody does yet: only its title.
const LOW_ROW: f32 = layout::ROW;
/// The names of what one knows about a task.
const FACT: f32 = 84.0;
/// Of a project, in the switch.
const MOST_NAME: f32 = 160.0;
/// From here on, the list and the chosen task are beside each other.
const WIDE: f32 = 760.0;
const LIST: (f32, f32) = (320.0, 440.0);
/// Longer lines are hard to read.
const LONGEST: f32 = 680.0;
/// So many of those that are done have a row.
const DONE: usize = 20;

/// In the order of the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Group {
    NeedsYou,
    Working,
    Waits,
    Next,
    Done,
}

const GROUPS: [(Group, &str); 5] = [
    (Group::NeedsYou, "Needs you"),
    (Group::Working, "Working"),
    (Group::Waits, "Waits"),
    (Group::Next, "Next"),
    (Group::Done, "Done"),
];

impl Group {
    fn of(task: &Task) -> Group {
        match &task.state {
            TaskState::Next => Group::Next,
            TaskState::Working { .. } => Group::Working,
            TaskState::Waits { on, .. } => match on {
                WaitsFor::Person(_) => Group::NeedsYou,
                WaitsFor::Outside(_) | WaitsFor::Task { .. } => Group::Waits,
            },
            TaskState::Done { .. } => Group::Done,
        }
    }
}

/// What the keys can be on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Spot {
    Task(On<u64>),
    /// The line above those that are done, which folds them.
    Done,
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

/// The long texts of the chosen task.
enum Texts {
    Nothing,
    /// `of`: as the state had it. `before`: the texts from before a change of the same task.
    Asked {
        of: (On<u64>, Task),
        answer: Answer,
        before: Option<Task>,
    },
    Here {
        of: (On<u64>, Task),
        whole: Result<Task, String>,
    },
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
    at: Option<Spot>,
    /// Which row that is. When the task goes, the one that takes its place is chosen.
    nth: usize,
    does: Does,
    shows_done: bool,
    texts: Texts,
}

type Item<'a> = (On<u64>, &'a Task);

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

/// All tasks by their groups, or those of `only` this project. What is oldest comes first, but what was done last.
pub fn groups(
    machines: &[Machine],
    only: Option<On<ProjectId>>,
) -> Vec<(Group, &'static str, Vec<Item<'_>>)> {
    let shared = shared(machines);
    let counts = |project| shared.get(&project).copied().unwrap_or(project);
    let only = only.map(counts);
    let all = machines.iter().enumerate().flat_map(|(at, machine)| {
        let work = machine.server.last().into_iter();
        work.flat_map(move |work| {
            let own = (work.tasks.iter()).filter(move |task| {
                let project = At(at).on(task.project);
                counts(project) == project && only.is_none_or(|only| only == project)
            });
            own.map(move |task| (At(at).on(task.id), task))
        })
    });
    let all: Vec<_> = all.collect();
    let groups = GROUPS.into_iter().map(|(group, name)| {
        let own = all.iter().filter(|(_, task)| Group::of(task) == group);
        let mut own: Vec<_> = own.copied().collect();
        own.sort_by_key(|(_, task)| task.since);
        if group == Group::Done {
            own.reverse();
        }
        (group, name, own)
    });
    groups.filter(|(.., own)| !own.is_empty()).collect()
}

impl Tasks {
    /// Those of a group that have a row. A chosen one keeps its row when it is done.
    fn shown<'a>(&self, group: Group, own: &[Item<'a>]) -> Vec<Item<'a>> {
        let has_row = |(nth, item): (usize, &Item<'a>)| {
            let is_open = group != Group::Done || (self.shows_done && nth < DONE);
            (is_open || self.at == Some(Spot::Task(item.0))).then_some(*item)
        };
        own.iter().enumerate().filter_map(has_row).collect()
    }

    fn spots(&self, machines: &[Machine], only: Option<On<ProjectId>>) -> Vec<Spot> {
        let mut spots = Vec::new();
        for (group, _, own) in groups(machines, only) {
            spots.extend((group == Group::Done).then_some(Spot::Done));
            let shown = self.shown(group, &own).into_iter();
            spots.extend(shown.map(|(id, _)| Spot::Task(id)));
        }
        spots
    }

    /// Where each spot is in the list.
    fn stops(&self, groups: &[(Group, &'static str, Vec<Item>)]) -> Vec<Stop> {
        let mut stops = Vec::new();
        let mut y = 0.0;
        for (group, _, own) in groups {
            let top = y;
            y += HEAD;
            stops.extend((*group == Group::Done).then_some(Stop {
                at: Spot::Done,
                rests: top,
                end: y,
            }));
            let shown = self.shown(*group, own);
            let last = shown.len();
            for (nth, (id, task)) in shown.into_iter().enumerate() {
                let rests = if nth == 0 { top } else { y - HEAD };
                y += height(task);
                y += if nth + 1 == last { LINE } else { 0.0 };
                let at = Spot::Task(id);
                stops.push(Stop { at, rests, end: y });
            }
        }
        stops
    }

    fn choose(&mut self, at: Spot, does: Does) {
        (self.at, self.does) = (Some(at), does);
    }

    /// What `task.show` said of the chosen task, or before its last change.
    fn whole(&self) -> Option<Result<&Task, &str>> {
        match &self.texts {
            Texts::Nothing => None,
            Texts::Asked { before, .. } => before.as_ref().map(Ok),
            Texts::Here { whole, .. } => Some(whole.as_ref().map_err(String::as_str)),
        }
    }
}

fn key_of(at: Spot) -> String {
    match at {
        Spot::Task(id) => format!("task-{}-{}", id.machine.0, id.id),
        Spot::Done => "tasks-done".to_owned(),
    }
}

/// What scrolls. Another task begins at its top.
fn text_key(id: On<u64>) -> String {
    format!("task-text-{}-{}", id.machine.0, id.id)
}

/// A spot in the list. All in points from its top.
struct Stop {
    at: Spot,
    /// So far the list is scrolled when this one is the first below the name of its group.
    rests: f32,
    end: f32,
}

impl Window {
    pub fn open_tasks(&mut self, tx: &mut Tx) {
        let is_shown = self.shown_page() == Some(Which::Tasks);
        if self.tasks.is_none() {
            let groups = groups(&self.machines, None);
            self.tasks = Some(Tasks {
                of: Of::All,
                at: None,
                nth: 0,
                does: Does::Chooses,
                shows_done: groups.iter().all(|(group, ..)| *group == Group::Done),
                texts: Texts::Nothing,
            });
        } else if let Some(page) = self.tasks.as_mut().filter(|_| !is_shown) {
            page.of = Of::All;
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
            page.choose(Spot::Task(id), Does::Reads);
        }
        self.take_tasks();
        tx.scroll_into_view(key_of(Spot::Task(id)));
        true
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
        match self.tasks.as_ref()?.at? {
            Spot::Task(id) => Some((id, self.task(id)?)),
            Spot::Done => None,
        }
    }

    pub fn tasks_for_person(&self) -> usize {
        let all = groups(&self.machines, None);
        let all = all.iter().filter(|(group, ..)| *group == Group::NeedsYou);
        let all = all.flat_map(|(.., own)| own);
        all.filter(|(id, _)| self.machines[id.machine.0].server.now().is_some())
            .count()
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
        let spots = page.spots(&self.machines, self.only(&page));
        let nth = spots.iter().position(|spot| Some(*spot) == page.at);
        if nth.is_none() {
            page.does = Does::Chooses;
        }
        page.nth = nth.unwrap_or(page.nth.min(spots.len().saturating_sub(1)));
        let at = spots.get(page.nth).copied();
        let mut is_new = page.at != at;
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
                        let is_same = |old: &&Task| page.is_of(of.0, old);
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
                Ended::Did(mut result) => {
                    let whole = result.remove("task").unwrap_or_default();
                    let whole = serde_json::from_value(whole);
                    let whole = whole.map_err(|_| "This needs a newer Kea.".to_owned());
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
        // The two answers are beside each other, so each step and each arrow goes to the other one.
        let is_aside =
            matches!(did, Did::Key(key) if matches!(&key.to_string()[..], "left" | "right"));
        if let Some(page) = &mut self.tasks
            && let Does::Asks { is_yes } = &mut page.does
            && (is_aside || does.is_some_and(|does| does == InList::Into || does.steps().is_some()))
        {
            *is_yes = !*is_yes;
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
            if let Some(Spot::Task(id)) = page.at {
                tx.scroll_by_f64(text_key(id), None, Some(lines * line));
            }
            return;
        }
        if let Some(by) = does.steps() {
            let spots = page.spots(&self.machines, only);
            let nth = step(page.nth, by, spots.len().saturating_sub(1));
            if let Some(at) = spots.get(nth) {
                page.choose(*at, Does::Chooses);
                self.take_tasks();
                tx.read_scroll_offset(LIST_KEY, |s: &mut Window, place, tx| {
                    if let Some(place) = place {
                        let [_, at] = place.offset;
                        let [_, room] = place.viewport;
                        if let Some(to) = s.tasks_scroll(at, room) {
                            tx.scroll_to_y(LIST_KEY, to);
                        }
                    }
                });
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
            _ if page.at == Some(Spot::Done) => self.fold_done(),
            (_, Does::Chooses) if is_narrow => page.does = Does::Reads,
            _ => self.go_to_task(tx),
        }
    }

    /// Where the list goes to show the chosen spot, when it does not. There, a whole row is below the name of its group,
    /// so no name and no line stands a few points under another one.
    fn tasks_scroll(&self, at: f32, room: f32) -> Option<f32> {
        let page = self.tasks.as_ref()?;
        let stops = page.stops(&groups(&self.machines, self.only(page)));
        let chosen = stops.iter().find(|stop| Some(stop.at) == page.at)?;
        if at > chosen.rests {
            return Some(chosen.rests);
        }
        (chosen.end > at + room).then(|| rest(&stops, chosen.end - room))
    }

    fn fold_done(&mut self) {
        if let Some(page) = &mut self.tasks {
            page.shows_done = !page.shows_done;
            page.choose(Spot::Done, Does::Chooses);
        }
        self.take_tasks();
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
        let is_open = (self.chosen_task()).is_some_and(|(_, task)| Group::of(task) != Group::Done);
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
        let theme = &self.theme;
        let close = cross(format!("Close {NAME}"), true, theme);
        let close = close.on_press(|s: &mut Window, tx: &mut Tx| s.close_page(tx));
        let title = text(NAME).font(theme.strong).color(rgb(theme.ink));
        let is_narrow = at.w < WIDE;
        let back = (is_narrow && page.does != Does::Chooses).then(|| {
            let back = button("All tasks", theme).mr(8.0);
            back.on_press(|s: &mut Window| {
                if let Some(page) = &mut s.tasks {
                    page.does = Does::Chooses;
                }
            })
        });
        let bar = bar(buttons, theme)
            .child(sidebar::sign_of_page(Which::Tasks, theme.ink))
            .child(title.ml(STEP - OVER))
            .child(spacer())
            .children(back)
            .children(self.whose(page))
            .child(close);
        let groups = groups(&self.machines, self.only(page));
        let room = at.h - TITLE;
        let body = row().w_full().h(room);
        let body = if groups.is_empty() {
            let says = match page.of {
                Of::All => {
                    "No tasks yet. An agent writes one down with “kea task new”, and it shows here."
                }
                Of::Project => "No tasks in this project.",
            };
            let says = text(says).font(theme.font).color(rgb(theme.quiet));
            body.center().px(EDGE).child(says)
        } else if is_narrow && page.does == Does::Chooses {
            body.child(self.list(page, &groups, (at.w, room)))
        } else if is_narrow {
            body.children(self.chosen_view(page, at.w))
        } else {
            let list = (at.w * 0.4).clamp(LIST.0, LIST.1).floor();
            body.child(self.list(page, &groups, (list, room)))
                .child(el().w(LINE).h_full().fill(rgb(theme.line)))
                .children(self.chosen_view(page, at.w - list - LINE))
        };
        col().w_full().h_full().label(NAME).child(bar).child(body)
    }

    /// The switch between all tasks and those of this project. The one that counts has the ground of a chosen row.
    fn whose(&self, page: &Tasks) -> Option<El> {
        let theme = &self.theme;
        let (project, _) = self.project()?;
        let part = |of: Of, name: &str| {
            let is_chosen = page.of == of;
            let color = if is_chosen { theme.ink } else { theme.quiet };
            let name = text(name.to_owned()).font(theme.font).color(rgb(color));
            let part = row().h_full().px(10.0).center().max_w(MOST_NAME);
            let part = part.child(name.min_w(0.0).truncate());
            let part = part.hover_group().focusable(false).cursor(Cursor::Pointer);
            let part = part.on_press(move |s: &mut Window| {
                if s.tasks.as_ref().is_some_and(|page| page.of != of) {
                    s.turn_tasks();
                }
            });
            match is_chosen {
                true => part.fill(rgb(theme.selected)),
                false => part
                    .hover_fill(rgb(theme.selected).alpha(0.5))
                    .press_fill(rgb(theme.selected))
                    .press_motion(Anim::INSTANT, tok::motion::SNAPPY),
            }
        };
        let all = part(Of::All, "All projects").key("tasks-of-all");
        let own = part(Of::Project, &project.id.name).key("tasks-of-project");
        let both = row().h(button::HEIGHT).padding(LINE).mr(STEP);
        let both = both.border(LINE, rgb(theme.line));
        Some(
            both.role("group")
                .label("Whose tasks")
                .child(all)
                .child(own),
        )
    }

    fn list(
        &self,
        page: &Tasks,
        groups: &[(Group, &'static str, Vec<Item>)],
        (width, room): (f32, f32),
    ) -> El {
        let is_mixed = self.only(page).is_none();
        let theme = &self.theme;
        let quiet = |says: String| text(says).font(theme.font).color(rgb(theme.quiet));
        let teams = Teams::new(&self.machines);
        let mut parts = Vec::new();
        let line = || el().w_full().h(LINE).fill(rgb(theme.line));
        for (group, name, own) in groups {
            let head = self.head(page, *group, name, own.len());
            let head = col().w_full().child(head).child(line());
            let mut rows = vec![head.sticky_top(0.0)];
            for (id, task) in page.shown(*group, own) {
                let at = Spot::Task(id);
                let who = who(Some((&teams, &self.machines)), id.machine, task);
                let title = text(task.title.clone()).font(theme.font);
                let title = title.color(rgb(theme.ink)).min_w(0.0).truncate();
                // The switch says it when there is only one.
                let project = is_mixed.then(|| quiet(self.project_of(id, task)).nowrap());
                let first = row().w_full().gap(8.0).child(title).children(project);
                let first = first
                    .child(spacer())
                    .child(quiet(ago(task.since, self.time)));
                let wanted = self.wanted(id, task).map(|wanted| match group {
                    Group::NeedsYou => quiet(wanted).color(rgb(theme.ink)),
                    _ => quiet(format!("waits for “{wanted}”")),
                });
                let second = who.clone().map(|who| {
                    let wanted = wanted.map(|wanted| wanted.min_w(0.0).truncate());
                    row().w_full().gap(8.0).child(quiet(who)).children(wanted)
                });
                // Below the name of its group, as each level of the sidebar.
                let line = col()
                    .w_full()
                    .h(height(task))
                    .pl(WORDS)
                    .pr(EDGE)
                    .justify_center();
                let is_away = self.machines[id.machine.0].server.now().is_none();
                rows.push(
                    ground(line, page.at == Some(at), theme)
                        .key(key_of(at))
                        .label(
                            [Some(&task.title[..]), Some(*name), who.as_deref()]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(", "),
                        )
                        .opacity(if is_away { 0.5 } else { 1.0 })
                        .on_press(move |s: &mut Window| {
                            if let Some(page) = &mut s.tasks {
                                page.choose(at, Does::Reads);
                            }
                            s.take_tasks();
                        })
                        .child(first)
                        .children(second),
                );
            }
            // It is the line above the next name too. When the name of this group goes out at the top, its own line lies
            // on this one, so there are never two beside each other. A folded group has only that of its name.
            let end = (rows.len() > 1).then(line);
            parts.push(col().w_full().children(rows).children(end));
        }
        // So that its end is such a place too.
        let stops = page.stops(groups);
        let least = stops.last().map_or(0.0, |last| last.end - room);
        let end = (least > 0.0).then(|| el().h(rest(&stops, least) - least));
        let list = col().key(LIST_KEY).role("listbox").label(NAME);
        let list = list.w(width).h_full().children(parts).children(end);
        list.scroll(ScrollSpec::default())
    }

    /// The name of a group, with its sign before it and its number after it. Rows go under it, so it has a ground.
    fn head(&self, page: &Tasks, group: Group, name: &str, count: usize) -> El {
        let theme = &self.theme;
        let is_done = group == Group::Done;
        let (font, color) = match is_done {
            true => (theme.font, theme.quiet),
            false => (theme.medium, theme.ink),
        };
        let sign = match group {
            Group::NeedsYou => dot(theme.needs_you),
            Group::Working => dot(theme.ink),
            Group::Waits => dot(theme.quiet),
            // Nobody has it yet.
            Group::Next => el()
                .size(DOT, DOT)
                .radius(DOT / 2.0)
                .border(1.5, rgb(theme.quiet)),
            Group::Done => chevron(page.shows_done, theme),
        };
        let number = text(count.to_string()).font(theme.font);
        let head = row().w_full().h(layout::ROW).px(EDGE).gap(STEP);
        let head = head
            .items_center()
            .child(el().size(LOOKS, LOOKS).center().child(sign))
            .child(text(name.to_owned()).font(font).color(rgb(color)))
            .child(number.color(rgb(theme.quiet)));
        let head = head.fill(rgb(theme.surface));
        if !is_done {
            return head;
        }
        ground(head, page.at == Some(Spot::Done), theme)
            .key(key_of(Spot::Done))
            .label(format!("{name}, {count}"))
            .expanded(page.shows_done)
            .on_press(|s: &mut Window| s.fold_done())
    }

    /// With the machine, when there are several.
    fn project_of(&self, id: On<u64>, task: &Task) -> String {
        let machine = &self.machines[id.machine.0];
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
        if is_everywhere {
            return project.to_owned();
        }
        match self.machines.len() {
            1 => project.to_owned(),
            _ => format!("{project}, {}", machine.name),
        }
    }

    /// What it waits for.
    fn wanted(&self, id: On<u64>, task: &Task) -> Option<String> {
        let TaskState::Waits { on, .. } = &task.state else {
            return None;
        };
        Some(match on {
            WaitsFor::Person(wanted) | WaitsFor::Outside(wanted) => wanted.title.clone(),
            WaitsFor::Task { task } => match self.task(id.machine.on(*task)) {
                Some(other) => other.title.clone(),
                None => format!("task {task}"),
            },
        })
    }

    /// All of the chosen task. Only its long texts come later, below all else, so that nothing moves.
    fn chosen_view(&self, page: &Tasks, width: f32) -> Option<El> {
        let theme = &self.theme;
        let (id, task) = self.chosen_task()?;
        let room = (width - 2.0 * EDGE).min(LONGEST).floor();
        let says = |says: String, color| text(says).font(theme.font).color(rgb(color));
        let teams = Teams::new(&self.machines);
        let group = Group::of(task);
        let (_, state) = GROUPS.into_iter().find(|(own, _)| *own == group)?;
        let from = match &task.giver {
            Giver::Nobody {} => "You".to_owned(),
            Giver::Pane { from } => called(Some(&teams), id.machine.on(*from)),
            Giver::There { from_there } => format!("An agent on {}", from_there.host),
        };
        let passed = passed(task.since, self.time);
        let state = match group {
            Group::Done => format!("{state}, {passed} ago"),
            _ => format!("{state}, for {passed}"),
        };
        let facts = [
            ("State", Some(state)),
            ("Waits for", self.wanted(id, task)),
            (
                "Agent",
                who(Some((&teams, &self.machines)), id.machine, task),
            ),
            ("From", Some(from)),
            ("Project", Some(self.project_of(id, task))),
        ];
        let facts = facts.into_iter().filter_map(|(name, fact)| {
            let line = row().w_full().py(2.0);
            let name = says(name.to_owned(), theme.quiet).w(FACT);
            Some(
                line.child(name)
                    .child(says(fact?, theme.ink).w(room - FACT)),
            )
        });
        let title = text(task.title.clone()).font(theme.question);
        let number = says(format!("Task {}", task.id), theme.quiet).nowrap();
        let title = title.color(rgb(theme.ink)).min_w(0.0).max_w(LONGEST);
        let title = row()
            .w_full()
            .gap(EDGE)
            .items_baseline()
            .child(title)
            .child(spacer())
            .child(number);
        let head = col()
            .w(width - 2.0 * EDGE)
            // Level with the first row of the sidebar. Larger letters stand a point lower in their line, and
            // here the bottoms of the letters count.
            .pt(ABOVE + (layout::ROW - theme.question.line_height) / 2.0 - 1.0)
            .pb(16.0)
            .child(title.pb(10.0))
            .children(facts)
            .children(self.buttons(page, (id, task), group));
        let body = col().key(text_key(id)).w_full().grow(1.0).min_h(0.0);
        let body = body.px(EDGE).py(EDGE).children(self.texts(page, id, room));
        let line = el().w_full().h(LINE).fill(rgb(theme.line));
        let all = col().w(width).h_full().child(el().px(EDGE).child(head));
        Some(all.child(line).child(body.scroll(ScrollSpec::default())))
    }

    fn buttons(&self, page: &Tasks, item: Item, group: Group) -> Option<El> {
        let theme = &self.theme;
        let line = row().h(button::HEIGHT).mt(EDGE).gap(STEP).items_center();
        let machine = &self.machines[item.0.machine.0];
        if machine.server.now().is_none() {
            let pane = team::doer(&self.machines, item.0.machine, item.1);
            let had_some = group != Group::Done
                || pane.is_some_and(|pane| sidebar::find(&self.machines, pane).is_some());
            // In their place, so that nothing moves.
            let trouble = machine.server.trouble().filter(|_| had_some)?;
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
        let go = self.place_of(item).map(|_| {
            let go = button::button("Go to the pane", Rank::Main, Is::Ready, theme);
            go.on_press(|s: &mut Window, tx: &mut Tx| s.go_to_task(tx))
        });
        let done = (group == Group::NeedsYou).then(|| {
            let done = button("Done", theme);
            done.on_press(|s: &mut Window, tx: &mut Tx| s.end_task(tx))
        });
        let is_done = group == Group::Done && item.1.does_there.is_some();
        let has_agent = item.1.pane().is_some() || item.1.does_there.is_some();
        let free = (has_agent && !is_done).then(|| {
            let free = button("Take back", theme);
            free.on_press(|s: &mut Window, tx: &mut Tx| s.free_task(tx))
        });
        let cancel = (group != Group::Done).then(|| {
            let cancel = button("Cancel", theme);
            cancel.on_press(|s: &mut Window, tx: &mut Tx| s.cancel_task(tx))
        });
        let all: Vec<_> = [go, done, free, cancel].into_iter().flatten().collect();
        (!all.is_empty()).then(|| line.children(all))
    }

    /// The newest first: why it waits, or what came out, and then what to do.
    fn texts(&self, page: &Tasks, id: On<u64>, width: f32) -> Option<El> {
        let theme = &self.theme;
        let quiet = |says: String| text(says).font(theme.font).color(rgb(theme.quiet));
        let task = match page.whole()? {
            Ok(task) if page.is_of(id, task) => task,
            Ok(_) => return None,
            Err(why) => return Some(quiet(why.to_owned()).w(width)),
        };
        let first = match &task.state {
            TaskState::Done { report, .. } => ("Report", report),
            TaskState::Waits {
                on: WaitsFor::Person(what) | WaitsFor::Outside(what),
                ..
            } => ("Why it waits", &what.about),
            _ => ("", &None),
        };
        let parts = [first, ("What to do", &task.about)];
        let parts: Vec<_> = (parts.into_iter())
            .filter_map(|(name, text)| Some((name, text.as_deref()?)))
            .collect();
        if parts.is_empty() {
            return Some(quiet("Nothing more is written down.".to_owned()));
        }
        let font = (theme.font.size.to_bits(), theme.font.family);
        let version = (&parts, width.to_bits(), font, &theme.colours);
        Some(memo("task-texts", version, || {
            let parts = parts.iter().map(|(name, text)| {
                let name = quiet((*name).to_owned());
                col().gap(8.0).child(name).child(part(text, width, theme))
            });
            col().gap(28.0).children(parts)
        }))
    }
}

#[cfg(test)]
impl Tasks {
    /// What to do, as the page has it.
    pub fn text(&self) -> &str {
        let whole = self.whole().and_then(Result::ok);
        whole.and_then(|task| task.about.as_deref()).unwrap_or("")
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
fn called(teams: Option<&Teams>, pane: On<kea_client::PaneId>) -> String {
    let name = teams.and_then(|teams| teams.called(pane));
    name.unwrap_or_else(|| "a closed pane".to_owned())
}

/// Who does it, or did it. `None`: nobody yet.
fn who(teams: Option<(&Teams, &[Machine])>, machine: At, task: &Task) -> Option<String> {
    if let Some(there) = &task.does_there {
        let known = teams.and_then(|(teams, all)| teams.called(team::doer(all, machine, task)?));
        return Some(known.unwrap_or_else(|| format!("An agent on {}", there.host)));
    }
    let teams = teams.map(|(teams, _)| teams);
    Some(match task.by() {
        Some(pane) if task.no_agent => format!("{}, no agent", called(teams, machine.on(pane))),
        Some(pane) => called(teams, machine.on(pane)),
        None if Group::of(task) == Group::Done => "a closed pane".to_owned(),
        None => return None,
    })
}

fn height(task: &Task) -> f32 {
    match who(None, HERE, task) {
        Some(_) => ROW,
        None => LOW_ROW,
    }
}

/// The first place from there on where the list can rest with a whole row at its top.
fn rest(stops: &[Stop], least: f32) -> f32 {
    let mut all = stops.iter().map(|stop| stop.rests);
    all.find(|rests| *rests >= least).unwrap_or(least)
}

fn dot(color: Rgb) -> El {
    let dot = el().size(DOT, DOT).radius(DOT / 2.0);
    dot.fill(rgb(color))
}

/// A row that one can choose.
pub fn ground(line: El, is_chosen: bool, theme: &Theme) -> El {
    let line = line.hover_group().focusable(false).press_on_down();
    match is_chosen {
        true => line.fill(rgb(theme.selected)),
        false => line.hover_fill(rgb(theme.selected).alpha(0.5)),
    }
}

fn button(says: &'static str, theme: &Theme) -> El {
    button::button(says, Rank::Other, Is::Ready, theme)
}
