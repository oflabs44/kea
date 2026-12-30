//! The cards with a list. The [`Panel`] is over the window: it finds a pane, also a hidden one, or an action by a few
//! letters of its name, and goes to it or does it. The [`command_line`] and the [`question`] of an editor are over its
//! pane, and their keys go to Neovim. Their rows go from edge to edge, and thin lines divide what is not a row.

use std::cmp::Reverse;
use std::collections::HashSet;

use kea_client::look::Setting;
use kea_client::theme::Colours;
use kea_client::{
    Notification, Pane, PaneId, PickSource, ProgramStatus, Project, ProjectId, QuestionId, TabId,
    Text,
};
use kea_nvim::command::{CommandLine, Kind, List, Source};
use kea_nvim::talk::{self, Answer};
use rune::text::measure;
use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input};

use crate::agent::{self, Sign, word};
use crate::call::Call;
use crate::closing::Closes;
use crate::command::{Action, COMMANDS, Command};
use crate::draw::{floating, rgb};
use crate::editor::command;
use crate::editor::talk::{Asked, is_replace};
use crate::files;
use crate::folders::PickedFor;
use crate::folders::{Folders, HOME};
use crate::footer;
use crate::ground;
use crate::keys::{Typed, key, typed};
use crate::layout::{self, EDGE, LINE, Rect, TITLE, place};
use crate::link::{Server, Work};
use crate::machine::{At, HERE, Machine, On, works};
use crate::new_project::NewProject;
use crate::notices;
use crate::page;
use crate::plugin_page;
use crate::search::Search;
use crate::shortcuts::{InList, Keys};
use crate::sidebar::Waiting;
use crate::sidebar::blocks;
use crate::tasks;
use crate::team::{self, Agent, Teams};
use crate::terminal::Shows;
use crate::theme::Theme;
use crate::window::Window;

/// The panel of Kea.
pub struct Panel {
    has: Has,
    typed: TextEdit,
}

/// What it shows below its field.
enum Has {
    /// What the window knows itself.
    Lines(Lines),
    /// What a server finds.
    Search(Box<Search>),
    /// The folders of a machine, to open one as a project.
    Folders(Box<Folders>),
}

struct Lines {
    lists: Lists,
    /// As it was when the panel opened, so nothing moves under the hand of a person.
    all: Vec<Line>,
    /// The chosen one of the lines that were found.
    at: usize,
}

/// What it looks through.
#[derive(Debug, Clone, PartialEq)]
pub enum Lists {
    Everything,
    /// The hidden panes of a project.
    Hidden(On<ProjectId>),
    /// The projects that are put away, on all machines.
    Archived,
    /// The helpers of this pane that are done.
    Done(On<PaneId>),
    Themes,
    /// The fonts of this machine.
    Fonts,
    /// What the editors said last.
    Notices,
    /// What one can do with the active pane.
    Pane,
    /// The tasks of the Board: of this project, or of all.
    Tasks(Option<On<ProjectId>>),
    /// What one can do with the chosen task.
    Task {
        has_agent: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct Line {
    /// Of a pane only.
    sign: Option<Sign>,
    name: String,
    status: Option<ProgramStatus>,
    /// Where it is, or the keys that do it too.
    place: String,
    /// The letters are looked for here. Not in the keys, because many of them have the same letters,
    /// and not in "tab 2", because "tab" has to find the actions.
    finds: String,
    does: Choice,
}

/// What happens to a line that a person chose.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    /// The pane gets the keys. Without one, it is the pane that had them there.
    Show(On<TabId>, Option<On<PaneId>>),
    BringBack(On<PaneId>),
    /// A project that is put away.
    Unarchive(On<ProjectId>),
    /// The cross of this pane.
    Close(On<PaneId>),
    /// The cross of a row in the sidebar.
    CloseForGood(Closes),
    /// The entry with this letter, in this empty pane.
    Open(On<PaneId>, char),
    Edit(Edit),
    /// Reads it on the Board, which shows.
    Task(On<u64>),
    /// To the program that asked.
    Answer(On<QuestionId>, Reply),
    /// Opens the panel with the folders of this machine.
    Folders(At),
    NewProject(At),
    /// In this project, also when another one is in front.
    NewTab(On<ProjectId>),
    /// Connects with this machine now.
    Connect(At),
    /// Looks into this folder: the panel stays, with this in its field.
    Into(String),
    /// Opens this folder, by its whole path, as a project of the machine.
    Project(At, String),
    /// Changes to the theme with this name. The window has its colours as long as it is the chosen line.
    Theme(String, Box<Colours>),
    /// Gives the setting with this name this font.
    Font(&'static str, String),
    /// Goes to the pane of the notification with this number, and does its action with this one, or else opens its card.
    Notice(On<u64>, Option<u64>),
    Act(Action),
    /// What else a key can call.
    Call(Call),
}

/// A file to open where the person works.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub machine: At,
    pub file: Text,
    pub line: Option<u64>,
    pub column: Option<u64>,
    /// Of the list of Neovim, which goes there too.
    pub row: Option<u64>,
    /// In a new pane, also when the tab has an editor.
    pub is_split: bool,
}

impl Choice {
    /// Of a key or a button.
    pub fn of(call: Call) -> Choice {
        match call {
            Call::Act(action) => Choice::Act(action),
            call => Choice::Call(call),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// Its number, from 1.
    Row(u64),
    Words(String),
    No,
}

/// Each pane says what its row in the sidebar says.
fn lines(
    machines: &[Machine],
    lists: &Lists,
    seen: &HashSet<On<PaneId>>,
    keys: &Keys,
) -> Vec<Line> {
    let teams = Teams::new(machines);
    let mut all = listed(machines, lists, keys);
    for line in &mut all {
        if let Choice::Show(_, Some(pane)) | Choice::BringBack(pane) = line.does {
            line.status = teams.shows(pane, seen);
        }
    }
    all
}

fn listed(machines: &[Machine], lists: &Lists, keys: &Keys) -> Vec<Line> {
    if let Lists::Hidden(On { machine, id }) = *lists {
        let mut works = works(machines);
        let Some((.., work)) = works.find(|(at, ..)| *at == machine) else {
            return Vec::new();
        };
        let project = work.projects.iter().find(|project| project.id == id);
        let hidden = project.into_iter().flat_map(|project| &project.hidden);
        return hidden
            .map(|hidden| {
                let does = Choice::BringBack(machine.on(hidden.pane.id));
                line(work, &hidden.pane, String::new(), "", does)
            })
            .collect();
    }
    if *lists == Lists::Archived {
        let mut all: Vec<Line> = Vec::new();
        let mut shared = HashSet::new();
        for (at, machine, work) in works(machines) {
            for project in &work.archived {
                // One of the account is on each machine, and comes back on all of them.
                if project.place.id().is_some_and(|id| !shared.insert(id)) {
                    continue;
                }
                let place = match (at, project.place.is_local()) {
                    (HERE, _) | (_, false) => String::new(),
                    _ => machine.name.clone(),
                };
                all.push(Line {
                    sign: None,
                    name: project.name.clone(),
                    status: None,
                    finds: format!("{} {place}", project.name),
                    place,
                    does: Choice::Unarchive(at.on(project.id)),
                });
            }
        }
        return all;
    }
    if let Lists::Done(lead) = *lists {
        let teams = Teams::new(machines);
        let done = team::done(&teams, &blocks(machines), lead);
        let line = |agent: Agent| {
            let work = machines[agent.machine.0].server.last()?;
            let does = match agent.place() {
                Waiting::Shown(tab, pane) => Choice::Show(tab, Some(pane)),
                Waiting::Hidden(pane) => Choice::BringBack(pane),
            };
            let did = teams.says(agent.id()).unwrap_or_default();
            let there = &machines[agent.machine.0].name;
            let did = match agent.machine {
                HERE => did.to_owned(),
                _ => format!("{there}, {did}"),
            };
            let name = teams.name(agent);
            let line = line(
                work,
                agent.pane,
                did.clone(),
                &format!("{name} {did}"),
                does,
            );
            Some(Line { name, ..line })
        };
        return done.into_iter().filter_map(line).collect();
    }
    if let Lists::Tasks(only) = *lists {
        let teams = Teams::new(machines);
        let groups = tasks::groups(machines, only).into_iter();
        let line = |(id, task): tasks::Item| {
            let word = tasks::word(task);
            let who = tasks::who(&teams, machines, id.machine, task).unwrap_or_default();
            let place = match only {
                Some(_) => word.to_owned(),
                None => format!("{}, {word}", tasks::project_of(machines, id, task)),
            };
            Line {
                sign: None,
                name: task.title.clone(),
                status: None,
                finds: format!("{} {who} {place}", task.title),
                place,
                does: Choice::Task(id),
            }
        };
        return groups.flat_map(|(_, own)| own).map(line).collect();
    }
    if let Lists::Pane | Lists::Task { .. } = *lists {
        let own = COMMANDS.iter().filter(|command| match command.action {
            Action::Split(_) | Action::Zoom | Action::Name | Action::Lead | Action::Close => {
                *lists == Lists::Pane
            }
            Action::FreeTask => *lists == Lists::Task { has_agent: true },
            Action::CancelTask => matches!(lists, Lists::Task { .. }),
            _ => false,
        });
        let own = own.map(|command| Line {
            sign: None,
            name: command.says.to_owned(),
            status: None,
            place: keys.ways(command.action),
            finds: command.says.to_owned(),
            does: Choice::Act(command.action),
        });
        return own.collect();
    }
    let mut lines = Vec::new();
    for (at, machine, work) in works(machines) {
        // What is on this machine needs no name of it.
        let name = (at != HERE).then_some(&machine.name[..]);
        let projects = work.projects.iter();
        lines.extend(projects.flat_map(|project| places(at, name, work, project)));
    }
    // What waits for a person is first.
    lines.sort_by_key(|line| !matches!(line.status, Some(ProgramStatus::Blocked { .. })));
    let line = |command: &Command, place: String, finds: String, does| Line {
        sign: None,
        name: command.says.to_owned(),
        status: None,
        place,
        finds,
        does,
    };
    lines.extend(plugin_page::pages(machines).iter().map(|page| {
        let call = plugin_page::call(page);
        Line {
            sign: None,
            name: page.title.clone(),
            status: None,
            place: keys.ways_to(&call),
            finds: page.title.clone(),
            does: Choice::Call(call),
        }
    }));
    for command in COMMANDS {
        let does: Option<fn(At) -> Choice> = match command.action {
            Action::OpenFolder => Some(Choice::Folders),
            Action::NewProject => Some(Choice::NewProject),
            _ => None,
        };
        if let Some(does) = does.filter(|_| machines.len() > 1) {
            // Each machine has folders and projects of its own.
            lines.extend(works(machines).map(|(at, machine, _)| {
                let finds = format!("{} {}", command.says, machine.name);
                line(command, machine.name.clone(), finds, does(at))
            }));
            continue;
        }
        let (place, finds) = (keys.ways(command.action), command.says.to_owned());
        lines.push(line(command, place, finds, Choice::Act(command.action)));
    }
    let others = machines.iter().enumerate().skip(1);
    let others =
        others.filter(|(_, machine)| !matches!(machine.server, Server::Over { .. } | Server::Left));
    lines.extend(others.map(|(at, machine)| {
        let name = format!("Connect to {} again", machine.name);
        Line {
            sign: None,
            finds: name.clone(),
            name,
            status: None,
            place: machine.server.trouble().unwrap_or("Connected").to_owned(),
            does: Choice::Connect(At(at)),
        }
    }));
    lines
}

/// The panes of a project, in the order of the sidebar, and the hidden ones last.
fn places<'a>(
    machine: At,
    name: Option<&str>,
    work: &'a Work,
    project: &'a Project,
) -> impl Iterator<Item = Line> + 'a {
    let (before, finds) = match name {
        Some(name) => (
            format!("{name}, {}", project.name),
            format!("{name} {}", project.name),
        ),
        None => (project.name.clone(), project.name.clone()),
    };
    let hidden_at = format!("{before}, hidden");
    let hidden_finds = format!("{finds} hidden");
    let tabs = project.tabs.iter().enumerate();
    let shown = tabs.flat_map(move |(at, tab)| {
        let panes = place(&tab.layout, Rect::default()).panes.into_iter();
        let (before, finds) = (before.clone(), finds.clone());
        panes.map(move |(pane, _)| {
            // The sidebar names such a tab by what runs in it, which can be the same for many.
            let (written, named) = match &tab.name {
                Some(name) => (name.clone(), &name[..]),
                None => (format!("tab {}", at + 1), ""),
            };
            let is_at = format!("{before}, {written}");
            let finds = format!("{finds} {named}");
            let does = Choice::Show(machine.on(tab.id), Some(machine.on(pane.id)));
            line(work, pane, is_at, &finds, does)
        })
    });
    let hidden = project.hidden.iter().map(move |hidden| {
        let does = Choice::BringBack(machine.on(hidden.pane.id));
        line(work, &hidden.pane, hidden_at.clone(), &hidden_finds, does)
    });
    shown.chain(hidden)
}

/// `finds`: the words of the place that find it.
fn line(work: &Work, pane: &Pane, place: String, finds: &str, does: Choice) -> Line {
    let agent = work.statuses.iter().find(|agent| agent.pane == pane.id);
    let agent = agent.map(|agent| &agent.reported);
    let name = agent::title(pane, agent);
    // What runs in it finds it too.
    let runs = pane
        .name
        .as_ref()
        .map(|_| agent::runs(&pane.content, agent));
    let status = agent.map(|agent| agent.status);
    Line {
        sign: Some(Sign::of(&pane.content, agent)),
        finds: format!(
            "{} {} {finds}",
            said(&name, status),
            runs.unwrap_or_default()
        ),
        name,
        status,
        place,
        does,
    }
}

/// The lines that have the letters of each word in this order, the best ones first.
fn found<'a>(lines: &'a [Line], typed: &str) -> Vec<&'a Line> {
    let lower = |text: &str| text.to_lowercase().chars().collect::<Vec<_>>();
    let words: Vec<_> = typed.split_whitespace().map(lower).collect();
    let scored = lines.iter().filter_map(|line| {
        let text = lower(&line.finds);
        let scores = words.iter().map(|word| score(word, &text));
        Some((scores.sum::<Option<u32>>()?, line))
    });
    let mut scored: Vec<_> = scored.collect();
    scored.sort_by_key(|(score, _)| Reverse(*score));
    scored.into_iter().map(|(_, line)| line).collect()
}

/// How well these letters fit, at their best places in the text: a letter beside the one before counts
/// most, and then one at the start of a word. `None`: they are not all there in this order.
pub fn score(letters: &[char], text: &[char]) -> Option<u32> {
    let is_start = |at: usize| at == 0 || !text[at - 1].is_alphanumeric();
    // The best score with the last letter at each place of the text.
    let mut ends: Vec<Option<u32>> = Vec::new();
    for (nth, letter) in letters.iter().enumerate() {
        // The best of the places before the one beside.
        let mut apart = (nth == 0).then_some(0);
        let mut next = Vec::with_capacity(text.len());
        for (at, c) in text.iter().enumerate() {
            let beside = at.checked_sub(1).and_then(|at| *ends.get(at)?);
            let before = apart.max(beside.map(|score| score + 4));
            let own = if is_start(at) { 4 } else { 1 };
            next.push(before.filter(|_| c == letter).map(|score| score + own));
            apart = apart.max(beside);
        }
        ends = next;
    }
    ends.into_iter().max()?
}

fn said(name: &str, status: Option<ProgramStatus>) -> String {
    match status {
        Some(status) => format!("{name}, {}", word(status)),
        None => name.to_owned(),
    }
}

pub const WIDTH: f32 = 600.0;
/// Its top edge, in the height of the window.
const TOP: f32 = 0.12;
/// With the line under it.
pub const FIELD: f32 = 38.0;
/// From the edge of what floats to its words.
pub const PAD: f32 = EDGE;
pub const LINE_HEIGHT: f32 = crate::layout::ROW;
/// So many lines have a place. The others come with the arrow keys or the wheel.
pub const MOST: usize = 9;

impl Lines {
    fn chosen(&self, typed: &str) -> Option<Choice> {
        found(&self.all, typed)
            .get(self.at)
            .map(|line| line.does.clone())
    }

    /// `width`: of the card. `room`: from its top edge on.
    fn view(&self, typed: &str, width: f32, room: f32, theme: &Theme) -> El {
        let found = found(&self.all, typed);
        if found.is_empty() {
            let says = match &self.lists {
                Lists::Hidden(_) if self.all.is_empty() => "This project has no hidden pane.",
                Lists::Archived if self.all.is_empty() => "No project is archived.",
                Lists::Everything => {
                    "Nothing has this name. Try a project, a tab, or a word such as split."
                }
                Lists::Notices if self.all.is_empty() => "Nobody said anything yet.",
                Lists::Hidden(_)
                | Lists::Archived
                | Lists::Done(_)
                | Lists::Notices
                | Lists::Pane
                | Lists::Tasks(_)
                | Lists::Task { .. } => "Nothing has this name.",
                Lists::Themes => "No theme has this name.",
                Lists::Fonts => "No font here has this name.",
            };
            let says = text(says).font(theme.font).color(rgb(theme.quiet));
            let line = row().w_full().h(LINE_HEIGHT).px(PAD).items_center();
            return line.child(says.min_w(0.0).truncate());
        }
        let all = found.len() as f32 * LINE_HEIGHT;
        let most = MOST as f32 * LINE_HEIGHT;
        let room = room - FIELD;
        let height = all.min(most).min(room.max(LINE_HEIGHT));
        let lines = found.iter().enumerate();
        let has_signs = self.all.iter().any(|line| line.sign.is_some());
        let lines = lines.map(|(at, line)| line.view(at, at == self.at, has_signs, width, theme));
        let list = col().key("found").role("listbox").label("Found").w_full();
        let list = list.h(height).children(lines);
        match height < all {
            true => list.scroll(ScrollSpec::default()),
            false => list,
        }
    }
}

impl Panel {
    /// The key that opened it is still held, and does nothing in it.
    pub fn is_held(&self, key: &Key, does: Option<InList>) -> bool {
        // It chose the row that opened this list, and would open the first folder too. And nobody holds a key to answer
        // a question.
        let takes_once = match &self.has {
            Has::Folders(_) => true,
            Has::Search(search) => search.question().is_some(),
            Has::Lines(_) => false,
        };
        if takes_once && matches!(does, Some(InList::Take | InList::TakeBeside)) {
            return true;
        }
        let is_new = self.typed.range() == (0, self.typed.text.len());
        matches!(key, Key::Text(_)) && is_new
    }

    pub fn new(
        machines: &[Machine],
        lists: Lists,
        seen: &HashSet<On<PaneId>>,
        keys: &Keys,
    ) -> Panel {
        let all = lines(machines, &lists, seen, keys);
        Panel::with(Has::Lines(Lines { lists, all, at: 0 }), String::new())
    }

    /// `in_use`: where one starts, so that the window looks as before.
    pub fn themes(themes: Vec<(String, Colours)>, in_use: &str) -> Panel {
        let line = |(name, colours): (String, Colours)| Line {
            sign: None,
            status: None,
            place: match (colours.is_light(), name == in_use) {
                (true, true) => "light, in use",
                (true, false) => "light",
                (false, true) => "dark, in use",
                (false, false) => "dark",
            }
            .to_owned(),
            finds: name.clone(),
            name: name.clone(),
            does: Choice::Theme(name, Box::new(colours)),
        };
        let at = themes.iter().position(|(name, _)| name == in_use);
        let all = themes.into_iter().map(line).collect();
        let (lists, at) = (Lists::Themes, at.unwrap_or(0));
        Panel::with(Has::Lines(Lines { lists, all, at }), String::new())
    }

    /// It starts at the one in use. For code, those with characters of one width come first.
    pub fn fonts(setting: &Setting, in_use: &str) -> Panel {
        let usual = page::usual(setting);
        let is_for_code = setting.name == "font.family";
        let mut fonts = page::fonts();
        if is_for_code {
            fonts.sort_by_key(|(_, is_mono)| !is_mono);
        }
        let line = |&(name, is_mono): &(&str, bool)| {
            let says = [
                (is_for_code && !is_mono, "not for code"),
                (name == usual, "default"),
                (name == in_use, "in use"),
            ];
            let says: Vec<_> = (says.into_iter())
                .filter_map(|(is_so, says)| is_so.then_some(says))
                .collect();
            Line {
                sign: None,
                status: None,
                place: says.join(", "),
                finds: name.to_owned(),
                name: name.to_owned(),
                does: Choice::Font(setting.name, name.to_owned()),
            }
        };
        let at = fonts.iter().position(|(name, _)| *name == in_use);
        let all = fonts.iter().map(line).collect();
        let (lists, at) = (Lists::Fonts, at.unwrap_or(0));
        Panel::with(Has::Lines(Lines { lists, all, at }), String::new())
    }

    /// `all`: the newest first, each with who says it. `asks`: the questions that wait, each with its pane. `time`: in
    /// seconds since 1970.
    pub fn notices<'a>(
        all: impl Iterator<Item = (On<&'a Notification>, String)>,
        asks: impl Iterator<Item = (Waiting, String)>,
        time: u64,
    ) -> Panel {
        let asks = asks.map(|(to, who)| Line {
            sign: Some(Sign::Note(talk::Level::Warning)),
            status: None,
            place: who.clone(),
            finds: format!("a question waits {who}"),
            name: "A question waits for you".to_owned(),
            does: match to {
                Waiting::Shown(tab, pane) => Choice::Show(tab, Some(pane)),
                Waiting::Hidden(pane) => Choice::BringBack(pane),
            },
        });
        let line = |(On { machine, id: one }, who): (On<&Notification>, String)| {
            // Short, since the name and the action need the room.
            let ago = format!("{who}, {}", footer::ago(one.since, time));
            let action = one.actions.first().filter(|_| notices::is_open(one));
            Line {
                sign: Some(Sign::Note(notices::level(one.level))),
                status: None,
                place: match action {
                    Some(action) => format!("{}, {ago}", action.label),
                    None => ago,
                },
                finds: format!("{} {} {who}", one.title, one.text.as_deref().unwrap_or("")),
                name: one.title.clone(),
                does: Choice::Notice(machine.on(one.id), action.map(|_| 1)),
            }
        };
        let (lists, all) = (Lists::Notices, asks.chain(all.map(line)).collect());
        Panel::with(Has::Lines(Lines { lists, all, at: 0 }), String::new())
    }

    /// The theme that the person looks at.
    pub fn colours(&self) -> Option<&Colours> {
        let Has::Lines(lines) = &self.has else {
            return None;
        };
        match &found(&lines.all, &self.typed.text).get(lines.at)?.does {
            Choice::Theme(_, colours) => Some(colours),
            _ => None,
        }
    }

    /// `text`: in the field, where the first letter replaces it.
    pub fn search(search: Search, text: String) -> Panel {
        Panel::with(Has::Search(Box::new(search)), text)
    }

    /// The person goes on from the home folder.
    pub fn open_folder(folders: Folders) -> Panel {
        let mut panel = Panel::with(Has::Folders(Box::new(folders)), HOME.to_owned());
        panel.typed.set_selection(HOME.len(), HOME.len());
        panel
    }

    fn with(has: Has, text: String) -> Panel {
        let mut typed = TextEdit::new(&text);
        typed.set_selection(0, text.len());
        typed.focused = true;
        Panel { has, typed }
    }

    #[cfg(test)]
    pub fn field_text(&self) -> &str {
        &self.typed.text
    }

    #[cfg(feature = "timing")]
    pub fn text(&self) -> &str {
        &self.typed.text
    }

    pub fn searches(&self) -> Option<&Search> {
        match &self.has {
            Has::Search(search) => Some(search),
            Has::Lines(_) | Has::Folders(_) => None,
        }
    }

    pub fn search_mut(&mut self) -> Option<&mut Search> {
        match &mut self.has {
            Has::Search(search) => Some(search),
            Has::Lines(_) | Has::Folders(_) => None,
        }
    }

    /// Takes the box of a new project that waits for a folder from this panel.
    pub fn waiting_project(&mut self) -> Option<NewProject> {
        let Has::Folders(folders) = &mut self.has else {
            return None;
        };
        match std::mem::replace(&mut folders.purpose, PickedFor::Open) {
            PickedFor::Add(dialog) => Some(*dialog),
            purpose => {
                folders.purpose = purpose;
                None
            }
        }
    }

    pub fn folders(&self) -> Option<&Folders> {
        match &self.has {
            Has::Folders(folders) => Some(folders),
            Has::Lines(_) | Has::Search(_) => None,
        }
    }

    /// With what is in the field.
    pub fn folders_mut(&mut self) -> Option<(&mut Folders, &str)> {
        match &mut self.has {
            Has::Folders(folders) => Some((folders, &self.typed.text)),
            Has::Lines(_) | Has::Search(_) => None,
        }
    }

    /// The person looks into this folder.
    pub fn look_into(&mut self, folder: &str) {
        self.typed.set_selection(0, self.typed.text.len());
        self.typed.insert(folder);
    }

    /// The person changed the keys. The lines stay where they are.
    pub fn has_keys(&mut self, keys: &Keys) {
        let Has::Lines(lines) = &mut self.has else {
            return;
        };
        for line in &mut lines.all {
            if let Choice::Act(action) = line.does {
                line.place = keys.ways(action);
            }
        }
    }

    /// What Enter does. `is_split`: a file gets a pane of its own.
    pub fn chosen(&mut self, is_split: bool, now: f64) -> Option<Choice> {
        match &mut self.has {
            Has::Lines(lines) => lines.chosen(&self.typed.text),
            Has::Folders(folders) => {
                let folder = folders.enter()?;
                Some(Choice::Project(folders.machine, folder))
            }
            Has::Search(search) => search.enter(is_split, now),
        }
    }

    /// The person changed the text.
    fn changed(&mut self, tx: &mut Tx) {
        match &mut self.has {
            Has::Lines(lines) => {
                lines.at = 0;
                tx.scroll_into_view("found-0");
            }
            Has::Search(search) => search.typed(&self.typed.text, tx.clock()),
            // The window asks the server.
            Has::Folders(_) => tx.scroll_into_view("found-0"),
        }
    }

    /// Scrolls to the chosen line.
    pub fn reveal(&self, tx: &mut Tx) {
        if let Has::Lines(lines) = &self.has {
            tx.scroll_into_view(format!("found-{}", lines.at));
        }
    }

    /// After the last line comes the first.
    pub fn step(&mut self, by: isize, tx: &mut Tx) {
        let at = match &mut self.has {
            Has::Lines(lines) => {
                let last = found(&lines.all, &self.typed.text).len().saturating_sub(1);
                lines.at = step(lines.at, by, last);
                lines.at
            }
            Has::Search(search) => search.step(by),
            Has::Folders(folders) => folders.step(by),
        };
        tx.scroll_into_view(format!("found-{at}"));
    }

    /// Over the window, which has this size.
    pub fn view(&self, size: (f32, f32), theme: &Theme) -> El {
        let stand = match &self.has {
            Has::Lines(_) | Has::Folders(_) => in_window(size, WIDTH.min(size.0 * 0.8)),
            Has::Search(search) => in_window(size, search.place(size).width),
        };
        let title =
            (self.searches()).and_then(|search| search.title(stand.width, stand.room, theme));
        let (title, above) = title.map_or((None, 0.0), |(title, height)| (Some(title), height));
        let is_ready = self.searches().is_none_or(Search::is_ready);
        let (list, count) = match &self.has {
            Has::Lines(lines) => {
                let list = lines.view(&self.typed.text, stand.width, stand.room, theme);
                (Some(list), None)
            }
            Has::Search(search) => {
                let list = search.view(&search.place(size), stand.room - above, theme);
                (list, Some(search.count()))
            }
            Has::Folders(folders) => (folders.view(stand.room, theme), folders.elsewhere.clone()),
        };
        card(&stand, self.asks(), theme)
            .key("panel")
            // A click beside it. Esc is another word, also when the field does not have the keys.
            .modal(true, Window::close_panel)
            .on_escape(|s: &mut Window, _: &mut Tx| s.say_no())
            // Nobody sees it, but at 0 its field would not get the keys.
            .opacity(if is_ready { 1.0 } else { 0.002 })
            .children(title)
            .child(self.field(count, theme))
            .children(list.map(|list| below(list, theme)))
    }

    fn asks(&self) -> String {
        match &self.has {
            Has::Search(search) => search.asks.clone(),
            Has::Folders(_) => "Open a folder as a project".to_owned(),
            Has::Lines(lines) => match &lines.lists {
                Lists::Everything => "Find an agent, a tab, or a command".to_owned(),
                Lists::Hidden(_) => "Bring back a hidden pane".to_owned(),
                Lists::Archived => "Bring back an archived project".to_owned(),
                Lists::Done(_) => "Go to a helper that is done".to_owned(),
                Lists::Themes => "Change the theme".to_owned(),
                Lists::Fonts => "Change the font".to_owned(),
                Lists::Notices => "Notifications".to_owned(),
                Lists::Pane => "What to do with this pane".to_owned(),
                Lists::Tasks(_) => "Find a task".to_owned(),
                Lists::Task { .. } => "What to do with this task".to_owned(),
            },
        }
    }

    /// `count`: of what was found, or the machine.
    fn field(&self, count: Option<String>, theme: &Theme) -> El {
        let asks = self.asks();
        let field = text_input(&self.typed, theme.field)
            .key("find")
            .label(asks.clone())
            .single_line()
            .w_full()
            .color(rgb(theme.ink))
            .caret_color(rgb(theme.ink))
            // As in the command line of an editor: one always sees where one types.
            .caret_blink(false)
            .selection_color(rgb(theme.selection))
            .placeholder(asks, rgb(theme.quiet))
            .no_focus_ring()
            .on_edit_opt(|s: &mut Window| s.panel().map(|panel| &mut panel.typed))
            .on_input_change(Window::typed_in_panel)
            .on_input_key(|s: &mut Window, event: &KeyEvent, tx| {
                // As in a terminal. The field itself knows only Ctrl+V.
                if typed(event) == Some(Typed::Paste) {
                    tx.read_clipboard(|s: &mut Window, content, tx| {
                        if let Some(panel) = s.panel() {
                            // Each line would else get a line of its own.
                            let words: Vec<_> = content.text().split_whitespace().collect();
                            panel.typed.insert(&words.join(" "));
                            s.typed_in_panel(tx);
                        }
                    });
                    return true;
                }
                let Some(key) = key(event).filter(|key| key.types().is_none()) else {
                    return false;
                };
                let Some(does) = s.shortcuts.now.in_list(&key) else {
                    return false;
                };
                match (does, does.steps()) {
                    (InList::Into, _) if s.folders().is_some() => s.look_into_chosen(tx),
                    (_, Some(by)) => {
                        if let Some(panel) = s.panel() {
                            panel.step(by, tx);
                        }
                    }
                    (InList::Close, _) => s.say_no(),
                    (does, None) => s.pick_found(does == InList::TakeBeside, tx),
                }
                true
            })
            .on_submit(|s: &mut Window, tx| s.pick_found(false, tx));
        let count = count.map(|count| {
            let count = text(count).font(theme.font).color(rgb(theme.quiet));
            count.nowrap()
        });
        row()
            .w_full()
            .h(FIELD - LINE)
            .px(PAD)
            .gap(PAD)
            .items_center()
            .child(el().grow(1.0).min_w(0.0).child(field))
            .children(count)
    }
}

impl Window {
    fn typed_in_panel(&mut self, tx: &mut Tx) {
        #[cfg(feature = "timing")]
        crate::timing::pressed(tx);
        let Some(panel) = self.panel() else {
            return;
        };
        panel.changed(tx);
        if panel.folders().is_some() {
            return self.list_folders(tx);
        }
        let is_text = |search: &Search| search.source == PickSource::Text;
        if panel.searches().is_some_and(is_text) {
            self.sought = panel.typed.text.clone();
        }
    }

    /// Enter in the field. `is_split`: a file gets a pane of its own.
    fn pick_found(&mut self, is_split: bool, tx: &mut Tx) {
        let Some(panel) = self.panel() else {
            return;
        };
        if let Some(choice) = panel.chosen(is_split, tx.clock()) {
            self.pick(choice, tx);
        }
    }
}

/// After the last one comes the first. A page ends at both ends.
pub fn step(at: usize, by: isize, last: usize) -> usize {
    match by {
        1 if at >= last => 0,
        -1 if at == 0 => last,
        by => at.saturating_add_signed(by).min(last),
    }
}

/// Where a card stands, and the room from its top edge on.
struct Stand {
    x: f32,
    top: f32,
    width: f32,
    room: f32,
    over: Over,
}

/// Where a card has its room.
#[derive(Clone, Copy, PartialEq)]
enum Over {
    Window,
    Pane,
}

/// The pane that a card of Neovim is for.
pub struct Home {
    pub place: Rect,
    /// The size of the window.
    pub window: (f32, f32),
    /// The top and the bottom of the line that one must see.
    pub line: Option<(f32, f32)>,
    /// It has the keys.
    pub is_active: bool,
}

const BESIDE: f32 = 6.0;
/// A narrower pane has no room for a card.
const NARROW: f32 = 300.0;
/// A question has fewer words than the panel.
const QUESTION: f32 = 460.0;
/// Above and below its words.
pub const ABOVE: f32 = 10.0;

/// A command line, with the field and as many lines as the panel of Kea has.
const COMMAND: Needs = Needs {
    width: WIDTH,
    height: FIELD + MOST as f32 * LINE_HEIGHT,
    least: FIELD + 4.0 * LINE_HEIGHT,
    free: FIELD,
    is_low: false,
};

/// What a card needs. All of it is in points.
struct Needs {
    width: f32,
    /// With all that it can show.
    height: f32,
    /// A pane with less room than this has none for it.
    least: f32,
    /// From its top edge on: this part stands on the line of the cursor only when there is no other place. The rest
    /// does so rather than get smaller.
    free: f32,
    /// It is about a place in the text, so it stands at the end of the pane.
    is_low: bool,
}

/// In the middle of a window of this size.
fn in_window((w, h): (f32, f32), widest: f32) -> Stand {
    let (width, top) = (widest, (h * TOP).round());
    Stand {
        x: ((w - width) / 2.0).round(),
        top,
        width,
        room: h - top - 16.0,
        over: Over::Window,
    }
}

impl Home {
    /// Over the middle of the pane, and wider or higher than it only when it has no room. The place is that of a card
    /// with all that it can show, so that nothing moves while its list gets longer and shorter.
    fn stand(&self, needs: &Needs) -> Stand {
        let Rect { x, y, w, h } = self.place;
        let (first, bottom) = (y + TITLE + EDGE, y + h - EDGE);
        let has_room = w - 2.0 * EDGE >= NARROW && bottom - first >= needs.least;
        let (over, (left, right), (first, bottom)) = match has_room {
            true => (Over::Pane, (x + EDGE, x + w - EDGE), (first, bottom)),
            false => {
                let (w, h) = self.window;
                (Over::Window, (EDGE, w - EDGE), (EDGE, h - EDGE))
            }
        };
        let width = needs.width.min(right - left).floor();
        let height = needs.height.min(bottom - first);
        let last = bottom - height;
        let usual = match needs.is_low {
            true => last,
            false => (y + h * TOP).clamp(first, last),
        };
        // The nearest place where so much of it leaves the line free.
        let beside = |part: f32| {
            let (from, to) = self.line?;
            let places = [usual, from - BESIDE - part, to + BESIDE].into_iter();
            places
                .filter(|top| (first..=last).contains(top))
                .filter(|top| *top >= to || top + part <= from)
                .min_by(|a, b| (a - usual).abs().total_cmp(&(b - usual).abs()))
        };
        let top = beside(height).or_else(|| beside(needs.free));
        let top = top.unwrap_or(usual).round();
        Stand {
            x: (x + (w - width) / 2.0).clamp(left, right - width).round(),
            top,
            width,
            room: bottom - top,
            over,
        }
    }
}

/// The panel, a command line, or a question, without what is in it.
fn card(stand: &Stand, label: String, theme: &Theme) -> El {
    let card = col()
        .role("dialog")
        .label(label)
        // The line is around it.
        .absolute(stand.x - LINE, stand.top - LINE)
        .w(stand.width + 2.0 * LINE)
        .padding(LINE);
    floating(card, theme)
}

/// What stands under the field or the question of a card, with the line between them.
fn below(list: El, theme: &Theme) -> El {
    let list = el().w_full().py(6.0).child(list);
    let part = col().w_full().pt(LINE).child(list);
    ground::edged(part, [true, false, false, false], theme)
}

/// A line of the list.
pub fn one_of(line: El, is_chosen: bool, theme: &Theme) -> El {
    let line = line
        .w_full()
        .h(LINE_HEIGHT)
        .px(PAD)
        .gap(10.0)
        .items_center()
        .focusable(false);
    ground::line(line, is_chosen, theme)
}

/// The command line of Neovim, with its completion or history. All keys go to Neovim. `shows`: that of the editor.
pub fn command_line(line: &CommandLine, home: &Home, shows: &Shows) -> El {
    let theme = &shows.theme.on(&shows.theme.grounds.floats);
    let stand = home.stand(&COMMAND);
    let list = line.list.as_ref().filter(|list| !list.rows.is_empty());
    let all = list.map_or(0, |list| list.all);
    // It has its place from the start, so that the text does not move for it.
    let count = width_of("999 of 999", theme) + 8.0;
    let cols = ((stand.width - 2.0 * PAD - count) / shows.cell.0) as usize;
    let rows = (((stand.room - FIELD) / 2.0 / shows.cell.1) as usize).max(2);
    let (typed, height) = command::text_of(line, cols.max(1), rows, shows);
    // One row is as high as the field of Kea.
    let field = FIELD + height - shows.cell.1;
    let most = (((stand.room - field) / LINE_HEIGHT) as usize).clamp(1, MOST);
    let says = (all > most).then(|| {
        let says = match list.and_then(|list| list.chosen) {
            Some(at) => format!("{} of {all}", at + 1),
            None => all.to_string(),
        };
        text(says).font(theme.font).color(rgb(theme.quiet))
    });
    let says = says.map(|says| row().h(shows.cell.1).items_center().child(says));
    let field = row()
        .w_full()
        .h(field - LINE)
        .px(PAD)
        .items_center()
        .child(typed)
        .child(el().grow(1.0))
        .children(says);
    let list = list.map(|list| {
        let lines = shown(list, most).map(|(at, says)| offer(list, at, says, shows));
        let all = col().role("listbox").label("Neovim offers").w_full();
        all.on_wheel(|s: &mut Window, event, tx| {
            s.wheel_command(&event, tx);
            true
        })
        .children(lines)
    });
    card(&stand, line.whole(), theme)
        .key("command-line")
        .modal(true, Window::leave_command)
        .child(field)
        .children(list.map(|list| below(list, theme)))
}

/// The question of Neovim in this pane. `None`: there is no room for it, and the keys are elsewhere.
pub fn question(asked: &Asked, id: On<PaneId>, home: &Home, shows: &Shows) -> Option<El> {
    let theme = shows.theme;
    let says = &asked.question.says;
    // What comes after the first line only explains it.
    let (says, more) = says.split_once('\n').unwrap_or((says, ""));
    let width = QUESTION.min(home.place.w - 2.0 * EDGE).max(NARROW);
    let room = width - 2.0 * PAD;
    let height = |says: &str, font, most: usize| match says.is_empty() {
        true => 0.0,
        false => {
            let (_, height) = measure(says, &[], font, Some(room));
            height.min(most as f32 * measure("M", &[], font, None).1)
        }
    };
    let mut head = height(says, theme.title, 4) + 2.0 * ABOVE;
    if !more.is_empty() {
        head += height(more, theme.font, 8) + 4.0;
    }
    let (all, least) = match &asked.question.answer {
        Answer::Choice { choices, .. } => (
            choices.len() as f32 * LINE_HEIGHT,
            choices.len().min(MOST) as f32 * LINE_HEIGHT,
        ),
        Answer::Text { .. } => (LINE_HEIGHT, LINE_HEIGHT),
    };
    let height = head + LINE + least;
    let stand = home.stand(&Needs {
        width,
        height,
        least: height,
        free: height,
        is_low: is_replace(&asked.question),
    });
    if stand.over == Over::Window && !home.is_active {
        return None;
    }
    let list = match &asked.question.answer {
        Answer::Choice { choices, .. } => {
            let lines = choices.iter().enumerate().map(|(at, one)| {
                let line = row()
                    .key(format!("choice-{at}"))
                    .role("option")
                    .label(one.label.clone())
                    .on_press(move |s: &mut Window, tx: &mut Tx| s.pick_answer(id, at, tx));
                let label = text(one.label.clone()).font(theme.font);
                let label = label.color(rgb(theme.ink));
                let key = text(one.key.clone()).font(theme.key);
                one_of(line, at == asked.at, theme)
                    .child(label.grow(1.0).min_w(0.0).truncate())
                    .child(key.color(rgb(theme.active)))
            });
            let height = least.min(stand.room - head - LINE).max(LINE_HEIGHT);
            let list = col().key("choices").role("listbox").label("Answers");
            let list = list.w_full().h(height).children(lines);
            match height < all {
                true => list.scroll(ScrollSpec::default()),
                false => list,
            }
        }
        Answer::Text {
            text,
            at,
            is_secret,
        } => {
            let shown = |text: &str| match is_secret {
                true => "\u{2022}".repeat(text.chars().count()),
                false => text.to_owned(),
            };
            let line = CommandLine {
                before: Vec::new(),
                kind: Kind::Question {
                    prompt: String::new(),
                },
                at: shown(&text[..*at]).len(),
                text: shown(text),
                pending: None,
                list: None,
                matches: None,
            };
            let cols = ((stand.width - 2.0 * PAD) / shows.cell.0) as usize;
            let (typed, _) = command::text_of(&line, cols.max(1), 1, shows);
            row()
                .w_full()
                .h(LINE_HEIGHT)
                .px(PAD)
                .items_center()
                .child(typed)
        }
    };
    let head = col()
        .w_full()
        .h(head)
        .px(PAD)
        .pt(ABOVE)
        .gap(4.0)
        .child(
            text(says.to_owned())
                .font(theme.title)
                .color(rgb(theme.ink))
                .w_full()
                .wrap()
                .max_lines(4),
        )
        .children((!more.is_empty()).then(|| {
            let more = text(more.to_owned())
                .font(theme.font)
                .color(rgb(theme.quiet));
            more.w_full().wrap().max_lines(8)
        }));
    let card = card(&stand, asked.question.says.clone(), theme)
        .key(format!("question-{}-{}", id.machine.0, id.id.0))
        // A click here gives the pane the keys, and is not for the text below.
        .on_press(move |s: &mut Window, tx: &mut Tx| s.click_pane(id, tx))
        .child(head)
        .child(below(list, theme));
    Some(card)
}

fn width_of(says: &str, theme: &Theme) -> f32 {
    rune::text::advance(says, theme.font)
}

/// So many rows, with the chosen one in the middle, or as near to it as the ends allow.
fn shown(list: &List, most: usize) -> impl Iterator<Item = (usize, &String)> {
    let first = list.chosen.map_or(0, |at| at.saturating_sub(most / 2));
    let first = first.min(list.all.saturating_sub(most)).max(list.before);
    let rows = list.rows.iter().skip(first - list.before).take(most);
    (first..).zip(rows)
}

/// What can take the place of the text. A click puts it there, as the arrow keys do.
fn offer(list: &List, at: usize, says: &str, shows: &Shows) -> El {
    let theme = shows.theme;
    let steps = at as isize - list.chosen.map_or(-1, |chosen| chosen as isize);
    let line = row()
        .key(format!("offer-{at}"))
        .role("option")
        .label(says.to_owned())
        .on_press(move |s: &mut Window, tx: &mut Tx| s.step_command(steps, tx));
    let name = says.to_owned();
    let says = text(name.clone()).font(theme.text);
    let sign = (list.source == Source::Files).then(|| icon(files::sign(&name), layout::icon::FULL));
    let says = says.color(rgb(theme.ink));
    // Else the words stand under those of the command, right of its sign.
    let says = says.ml(if sign.is_none() { shows.cell.0 } else { 0.0 });
    let line = one_of(line, list.chosen == Some(at), theme);
    let line = line.children(sign.map(|sign| el().size(20.0, 20.0).center().child(sign)));
    line.child(says.grow(1.0).min_w(0.0).truncate())
}

impl Line {
    /// `has_signs`: some line of the list has one. `width`: of the panel.
    fn view(&self, at: usize, is_chosen: bool, has_signs: bool, width: f32, theme: &Theme) -> El {
        let does = self.does.clone();
        let line = row()
            .key(format!("found-{at}"))
            .role("option")
            .label(match self.place.is_empty() {
                true => said(&self.name, self.status),
                false => format!("{}, {}", said(&self.name, self.status), self.place),
            })
            .on_press(move |s: &mut Window, tx: &mut Tx| s.pick(does.clone(), tx));
        let line = one_of(line, is_chosen, theme);
        let sign = match self.sign {
            Some(sign) => Some(sign.view(self.status, false, theme)),
            None => has_signs.then(|| el().size(20.0, 20.0)),
        };
        let name = text(said(&self.name, self.status))
            .font(theme.font)
            .color(rgb(theme.ink));
        let place = text(self.place.clone()).font(theme.font);
        let place = place.color(rgb(theme.quiet)).max_w(width * 0.45);
        let dot = self.status.and_then(|status| agent::dot(status, theme));
        line.children(sign)
            .child(name.grow(1.0).min_w(0.0).truncate())
            .child(place.truncate())
            .children(dot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::HERE;
    use crate::shortcuts::START;
    use crate::window::tests::{hidden, machine, project, tab};
    use serde_json::json;

    fn lines(machines: &[Machine], lists: Lists) -> Vec<Line> {
        super::lines(
            machines,
            &lists,
            &HashSet::new(),
            &Keys::read(START).unwrap(),
        )
    }

    fn work() -> Work {
        let mut shop = project(1, "shop", vec![tab(10, &[1, 2]), tab(11, &[3])]);
        shop.tabs[0].name = Some("Split view".to_owned());
        shop.hidden = hidden(&[4, 5]);
        let status = |pane: u64, state: &str| {
            let status = json!({ "pane": PaneId(pane), "state": state, "app": "pi" });
            serde_json::from_value(status).unwrap()
        };
        Work {
            projects: vec![shop, project(2, "bar", vec![tab(20, &[6])])],
            statuses: vec![
                status(5, "blocked"),
                status(3, "working"),
                status(2, "done"),
            ],
            ..Work::default()
        }
    }

    fn written(lines: &[&Line]) -> Vec<String> {
        let lines = lines.iter();
        lines
            .map(|line| format!("{} | {}", said(&line.name, line.status), line.place))
            .collect()
    }

    #[test]
    fn it_lists_each_pane_and_every_other_action() {
        let all = lines(&[machine("mac", work())], Lists::Everything);
        let (places, actions): (Vec<_>, Vec<_>) = all.iter().partition(|line| line.sign.is_some());
        let expected = [
            // It waits for the person.
            "Pi, Needs you | shop, hidden",
            "sh | shop, Split view",
            "Pi, Done | shop, Split view",
            "Pi, Working | shop, tab 2",
            "sh | shop, hidden",
            "sh | bar, tab 1",
        ];
        assert_eq!(written(&places), expected);
        assert_eq!(places[0].does, Choice::BringBack(HERE.on(PaneId(5))));
        assert_eq!(
            places[2].does,
            Choice::Show(HERE.on(TabId(10)), Some(HERE.on(PaneId(2))))
        );
        // Each Pi, by its name and by its place.
        assert_eq!(
            written(&found(&all, "pi")[..3]),
            [expected[0], expected[2], expected[3]]
        );
        assert_eq!(found(&all, "pi split")[0].does, places[2].does);
        assert!(found(&all, "tab").iter().all(|line| line.sign.is_none()));
        assert_eq!(actions.len(), COMMANDS.len());

        let hidden = lines(
            &[machine("mac", work())],
            Lists::Hidden(HERE.on(ProjectId(1))),
        );
        let hidden: Vec<_> = hidden.iter().map(|line| line.does.clone()).collect();
        assert_eq!(
            hidden,
            [4, 5].map(|id| Choice::BringBack(HERE.on(PaneId(id))))
        );
        assert_eq!(
            lines(
                &[machine("mac", work())],
                Lists::Hidden(HERE.on(ProjectId(2)))
            ),
            []
        );
    }

    #[test]
    fn it_lists_an_action_without_a_key_too_and_follows_the_file() {
        let keys = |text: &str| Keys::read(&format!("leader_anywhere = 'ctrl+a'\n{text}")).unwrap();
        let before = keys("[leader_map]\n'x' = 'pane.close'\n[shortcuts]\n'cmd+w' = 'pane.close'");
        let mut panel = Panel::new(&[], Lists::Everything, &HashSet::new(), &before);
        let place = |panel: &Panel, name: &str| {
            let Has::Lines(lines) = &panel.has else {
                unreachable!()
            };
            let line = lines.all.iter().find(|line| line.name == name);
            line.unwrap().place.clone()
        };
        assert_eq!(place(&panel, "Close this pane"), "ctrl+a x, cmd+w");
        assert_eq!(place(&panel, "Zoom this pane"), "");
        panel.has_keys(&keys("[leader_map]\n'g z' = 'pane.zoom'"));
        assert_eq!(place(&panel, "Close this pane"), "");
        assert_eq!(place(&panel, "Zoom this pane"), "ctrl+a g z");
    }

    #[test]
    fn with_two_machines_each_place_says_which_one_it_is() {
        let machines = [machine("mac", work()), machine("pc", work())];
        let all = lines(&machines, Lists::Everything);
        let found = found(&all, "pc split view pi");
        assert_eq!(written(&found[..1]), ["Pi, Done | pc, shop, Split view"]);
        // Both machines have a tab 10 and a pane 2.
        let pc = At(1);
        let does = Choice::Show(pc.on(TabId(10)), Some(pc.on(PaneId(2))));
        assert_eq!(found[0].does, does);
        let folders = all.iter().filter_map(|line| match line.does {
            Choice::Folders(at) => Some((at, &line.place[..])),
            _ => None,
        });
        assert_eq!(folders.collect::<Vec<_>>(), [(HERE, "mac"), (pc, "pc")]);
        let hidden = lines(&machines, Lists::Hidden(pc.on(ProjectId(1))));
        assert_eq!(hidden[0].does, Choice::BringBack(pc.on(PaneId(4))));
    }

    #[test]
    fn the_best_match_is_first() {
        let line = |name: &str, place: &str| Line {
            sign: None,
            name: name.to_owned(),
            status: None,
            place: String::new(),
            finds: format!("{name} {place}"),
            does: Choice::Act(Action::Close),
        };
        let lines = [
            line("Tab size, Asks permission", "kea"),
            line("Grün", "website"),
            line("Split to the right", ""),
            line("Split down", ""),
            line("New tab", ""),
        ];
        for (typed, expected) in [
            // Side by side is better than two starts of words, and equal ones stay in their order.
            (
                "sp",
                &[
                    "Split to the right",
                    "Split down",
                    "Tab size, Asks permission",
                ][..],
            ),
            ("  SPLIT d", &["Split down"]),
            // The start of each word.
            ("nt", &["New tab", "Grün"]),
            // Each word can be anywhere, also in the place.
            ("kea size", &["Tab size, Asks permission"]),
            ("GRÜ", &["Grün"]),
            // The letters are there, but not in this order.
            ("tilps", &[]),
        ] {
            let found = found(&lines, typed);
            let names: Vec<_> = found.iter().map(|line| &line.name[..]).collect();
            assert_eq!(names, expected, "{typed}");
        }
        assert_eq!(found(&lines, "").len(), lines.len());
    }

    const WINDOW: (f32, f32) = (1280.0, 900.0);

    fn home(x: f32, w: f32, h: f32, line: Option<f32>) -> Home {
        Home {
            place: Rect { x, y: 50.0, w, h },
            window: WINDOW,
            line: line.map(|from| (from, from + 20.0)),
            is_active: true,
        }
    }

    fn asks(height: f32, is_low: bool) -> Needs {
        Needs {
            width: QUESTION,
            height,
            least: height,
            free: height,
            is_low,
        }
    }

    #[test]
    fn a_question_stands_in_its_pane_and_leaves_one_line_free_when_it_fits() {
        for low in [true, false] {
            for from in (100..820).step_by(20).map(|y| y as f32) {
                let stand = home(100.0, 500.0, 800.0, Some(from)).stand(&asks(200.0, low));
                assert!(stand.over == Over::Pane);
                assert!(stand.x >= 100.0 && stand.x + stand.width <= 600.0);
                assert!(stand.top >= 88.0 && stand.top + 200.0 <= 850.0, "{from}");
                assert!(
                    stand.top >= from + 20.0 || stand.top + 200.0 <= from,
                    "{from}"
                );
            }
        }
    }

    #[test]
    fn a_card_without_room_in_its_pane_stands_over_the_middle_of_it_as_far_as_the_window_goes() {
        let middle = |x: f32, w: f32, needs: &Needs| {
            let stand = home(x, w, 800.0, None).stand(needs);
            assert!(stand.over == Over::Window);
            assert!(stand.x >= EDGE && stand.x + stand.width <= WINDOW.0 - EDGE);
            stand.x + stand.width / 2.0
        };
        assert_eq!(middle(700.0, 260.0, &asks(200.0, false)), 830.0);
        assert_eq!(middle(500.0, 260.0, &COMMAND), 630.0);
        // The pane is at the right edge.
        assert_eq!(middle(1020.0, 260.0, &COMMAND), 1280.0 - EDGE - WIDTH / 2.0);
        // Too low, and at the end of the window.
        let mut low = home(300.0, 500.0, 120.0, None);
        low.place.y = 780.0;
        let stand = low.stand(&asks(200.0, false));
        assert!(stand.over == Over::Window && stand.top + 200.0 <= WINDOW.1 - EDGE);
    }

    #[test]
    fn the_list_of_a_command_is_never_cut_for_the_line_with_the_cursor() {
        for h in [560.0, 700.0, 860.0] {
            for from in (100..840).step_by(20).map(|y| y as f32) {
                let stand = home(100.0, 800.0, h, Some(from)).stand(&COMMAND);
                assert!(stand.room >= COMMAND.height, "{h} {from}");
                let is_free = |part: f32| stand.top >= from + 20.0 || stand.top + part <= from;
                assert!(is_free(COMMAND.free), "{h} {from}");
                // With room for both, all of it stands beside the line.
                assert!(h < 860.0 || is_free(COMMAND.height), "{h} {from}");
            }
        }
    }
}
