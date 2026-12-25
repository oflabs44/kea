//! The one panel over the window: a field, and a list of what fits. An [`Owner`] says who has the field. With Kea, it
//! finds a pane, also a hidden one, or an action by a few letters of its name, and goes to it or does it. With Neovim,
//! it is the command line of an editor. Sizes and spaces are those of `docs/design/app.css`.

use std::cmp::Reverse;

use kea_client::{Pane, PaneId, ProgramStatus, Project, ProjectId, TabId};
use kea_nvim::command::{CommandLine, List};
use rune::{
    El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, text, text_input,
};

use crate::agent::{self, Sign, word};
use crate::command::{Action, COMMANDS};
use crate::draw::rgb;
use crate::editor::command;
use crate::keys::{Typed, typed};
use crate::layout::{LINE, Rect, place};
use crate::link::Work;
use crate::machine::{At, Machine, On, works};
use crate::shortcuts::Keys;
use crate::terminal::Shows;
use crate::theme::{ROUND, ROUND_ROW, SHADOW, Theme};
use crate::window::Window;

/// Who has the field, and so the keys.
pub enum Owner<'a> {
    /// The panel hears the keys, and looks through its own lines.
    Kea(&'a Panel),
    /// All keys go to Neovim. The panel shows what Neovim has: the text, and its completion or history.
    Neovim(CommandLine),
}

/// The panel of Kea.
pub struct Panel {
    lists: Lists,
    /// As it was when the panel opened, so nothing moves under the hand of a person.
    lines: Vec<Line>,
    typed: TextEdit,
    /// The chosen one of the lines that were found.
    at: usize,
}

/// What it looks through.
#[derive(Debug, Clone, PartialEq)]
pub enum Lists {
    Everything,
    /// The hidden panes of a project.
    Hidden(On<ProjectId>),
    /// What can become of text that is not saved. `panes` close with it.
    Unsaved {
        panes: Vec<On<PaneId>>,
        /// An empty one has no name, so nobody can save it here.
        files: Vec<String>,
        /// Their buffers, for the answer.
        buffers: Vec<u64>,
        /// On the clock of the window.
        since: f64,
    },
}

/// What somebody types so soon after a question, in seconds, is no answer: nobody has read it yet.
const UNREAD: f64 = 0.4;

/// The end of a long name, which tells most, so that one still sees the rest of the question.
fn short(name: &str) -> String {
    match name.char_indices().nth_back(MOST_OF_NAME - 1) {
        Some((at, _)) if at > 0 => format!("…{}", &name[at..]),
        _ => name.to_owned(),
    }
}
/// In characters.
const MOST_OF_NAME: usize = 36;

/// The files of a question or a notice, for a person.
pub fn named(files: &[String]) -> String {
    match files {
        [one] if one.is_empty() => "The text without a file name".to_owned(),
        [one] => short(one),
        files => format!("{} files", files.len()),
    }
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
    /// The cross of this pane.
    Close(On<PaneId>),
    /// These panes, with what becomes of the text in these buffers: `save` or `drop`.
    CloseWith(Vec<On<PaneId>>, Vec<u64>, &'static str),
    /// Nothing happens.
    Keep,
    /// The entry with this letter, in this empty pane.
    Open(On<PaneId>, char),
    Act(Action),
}

fn lines(machines: &[Machine], lists: &Lists, keys: &Keys) -> Vec<Line> {
    if let Lists::Unsaved {
        panes,
        files,
        buffers,
        ..
    } = lists
    {
        let line = |name: &str, place: &str, does| Line {
            sign: None,
            name: name.to_owned(),
            status: None,
            place: place.to_owned(),
            finds: name.to_owned(),
            does,
        };
        let with = |how| Choice::CloseWith(panes.clone(), buffers.clone(), how);
        let save = line("Save and close", "", with("save"));
        let drop = line("Close without saving", "", with("drop"));
        let keep = line("Keep it open", "esc", Choice::Keep);
        // An Enter never drops text.
        return match &files[..] {
            [one] if one.is_empty() => vec![keep, drop],
            _ => vec![save, drop, keep],
        };
    }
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
    let mut lines = Vec::new();
    for (at, machine, work) in works(machines) {
        // With only one, there is nothing to tell apart.
        let name = (machines.len() > 1).then_some(&machine.name[..]);
        let projects = work.projects.iter();
        lines.extend(projects.flat_map(|project| places(at, name, work, project)));
    }
    // What waits for a person is first.
    lines.sort_by_key(|line| !matches!(line.status, Some(ProgramStatus::Blocked { .. })));
    lines.extend(COMMANDS.iter().map(|command| Line {
        sign: None,
        name: command.says.to_owned(),
        status: None,
        place: keys.ways(command.action),
        finds: command.says.to_owned(),
        does: Choice::Act(command.action),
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
    let name = agent::title(&pane.content, agent);
    let status = agent.map(|agent| agent.status);
    Line {
        sign: Some(Sign::of(&pane.content, agent)),
        finds: format!("{} {finds}", said(&name, status)),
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
fn score(letters: &[char], text: &[char]) -> Option<u32> {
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

const WIDTH: f32 = 600.0;
/// Its top edge, in the height of the window.
const TOP: f32 = 0.12;
const ROOM: f32 = 6.0;
const FIELD: f32 = 46.0;
/// Beside the words of the field and of a line.
const PAD: f32 = 12.0;
const LINE_HEIGHT: f32 = 36.0;
/// So many lines have a place. The others come with the arrow keys or the wheel.
const MOST: usize = 9;

impl Panel {
    /// The key is not for it: the one that opened it is still held, a letter or the Enter of a `:q`, or a question
    /// came while somebody typed.
    pub fn ignores(&self, key: &Key, is_repeat: bool, now: f64) -> bool {
        match (key, &self.lists) {
            (Key::Text(_) | Key::Enter, Lists::Unsaved { since, .. }) if now < since + UNREAD => {
                true
            }
            (Key::Text(_), _) => is_repeat && self.typed.text.is_empty(),
            (Key::Enter, Lists::Unsaved { .. }) => is_repeat,
            _ => false,
        }
    }

    pub fn new(machines: &[Machine], lists: Lists, keys: &Keys) -> Panel {
        let mut typed = TextEdit::new("");
        typed.focused = true;
        Panel {
            lines: lines(machines, &lists, keys),
            lists,
            typed,
            at: 0,
        }
    }

    /// The person changed the keys. The lines stay where they are.
    pub fn has_keys(&mut self, keys: &Keys) {
        for line in &mut self.lines {
            if let Choice::Act(action) = line.does {
                line.place = keys.ways(action);
            }
        }
    }

    pub fn chosen(&self) -> Option<Choice> {
        let found = found(&self.lines, &self.typed.text);
        found.get(self.at).map(|line| line.does.clone())
    }

    /// After the last line comes the first.
    fn step(&mut self, by: isize, tx: &mut Tx) {
        let count = found(&self.lines, &self.typed.text).len() as isize;
        let next = (self.at as isize + by).checked_rem_euclid(count);
        self.go(next.unwrap_or(0) as usize, tx);
    }

    fn go(&mut self, at: usize, tx: &mut Tx) {
        self.at = at;
        tx.scroll_into_view(format!("found-{at}"));
    }

    /// Over the window, which has this size.
    fn view(&self, size: (f32, f32), theme: &Theme) -> El {
        let (width, top) = place_in(size);
        let found = found(&self.lines, &self.typed.text);
        let list = match (found.is_empty(), &self.lists) {
            (true, lists) => {
                let says = match lists {
                    Lists::Hidden(_) if self.lines.is_empty() => "This project has no hidden pane.",
                    Lists::Everything => {
                        "Nothing has this name. Try a project, a tab, or a word such as split."
                    }
                    Lists::Hidden(_) | Lists::Unsaved { .. } => "Nothing has this name.",
                };
                let says = text(says).font(theme.font).color(rgb(theme.quiet));
                el().w_full().px(12.0).pt(8.0).pb(12.0).child(says)
            }
            (false, _) => {
                let all = found.len() as f32 * LINE_HEIGHT;
                let most = MOST as f32 * LINE_HEIGHT;
                let room = size.1 - top - 2.0 * ROOM - FIELD - 16.0;
                let height = all.min(most).min(room.max(LINE_HEIGHT));
                let lines = found.iter().enumerate();
                let has_signs = self.lines.iter().any(|line| line.sign.is_some());
                let lines = lines.map(|(at, line)| {
                    let is_chosen = at == self.at;
                    line.view(at, is_chosen, has_signs, width, theme)
                });
                let list = col().key("found").role("listbox").label("Found").w_full();
                let list = list.h(height).children(lines);
                match height < all {
                    true => list.scroll(ScrollSpec::default()),
                    false => list,
                }
            }
        };
        card(size, self.asks(), theme)
            // Esc, and a click beside it.
            .modal(true, Window::close_panel)
            .child(self.field(theme))
            .child(list)
    }

    fn asks(&self) -> String {
        match &self.lists {
            Lists::Everything => "Find an agent, a tab, or a command".to_owned(),
            Lists::Hidden(_) => "Bring back a hidden pane".to_owned(),
            Lists::Unsaved { files, .. } => match &files[..] {
                [one] if one.is_empty() => {
                    "This text has no file name. Close it without saving?".to_owned()
                }
                [one] => format!("Save {} before it closes?", short(one)),
                [one, two]
                    if !one.is_empty()
                        && !two.is_empty()
                        && one.chars().count() + two.chars().count() <= MOST_OF_NAME =>
                {
                    format!("Save {one} and {two} before they close?")
                }
                files => format!("Save {} files before they close?", files.len()),
            },
        }
    }

    fn field(&self, theme: &Theme) -> El {
        let asks = self.asks();
        // A question is not a hint, and a caret in it would say that one has to write.
        let (color, caret) = match self.lists {
            Lists::Unsaved { .. } if self.typed.text.is_empty() => (theme.ink, 0.0),
            _ => (theme.quiet, 1.0),
        };
        let font = TextStyle {
            weight: theme.font.weight,
            ..theme.question
        };
        let field = text_input(&self.typed, font)
            .key("find")
            .label(asks.clone())
            .single_line()
            .w_full()
            .color(rgb(theme.ink))
            .caret_color(rgb(theme.ink).alpha(caret))
            .selection_color(rgb(theme.selected))
            .placeholder(asks, rgb(color))
            .no_focus_ring()
            .on_edit_opt(|s: &mut Window| s.panel().map(|panel| &mut panel.typed))
            .on_input_change(|s: &mut Window, tx| {
                if let Some(panel) = s.panel() {
                    panel.go(0, tx);
                }
            })
            .on_input_key(|s: &mut Window, event: &KeyEvent, tx| {
                // As in a terminal. The field itself knows only Ctrl+V.
                if typed(event) == Some(Typed::Paste) {
                    tx.read_clipboard(|s: &mut Window, content, tx| {
                        if let Some(panel) = s.panel() {
                            // Each line would else get a line of its own.
                            let words: Vec<_> = content.text().split_whitespace().collect();
                            panel.typed.insert(&words.join(" "));
                            panel.go(0, tx);
                        }
                    });
                    return true;
                }
                let (Some(by), Some(panel)) = (steps(event), s.panel()) else {
                    return false;
                };
                panel.step(by, tx);
                true
            })
            .on_submit(|s: &mut Window, tx| {
                if let Some(choice) = s.panel().and_then(|panel| panel.chosen()) {
                    s.pick(choice, tx);
                }
            });
        el().w_full()
            .h(FIELD)
            .px(12.0)
            .pt(10.0)
            .pb(12.0)
            .child(field)
    }
}

/// The width of the panel, and its top edge, in a window of this size.
fn place_in((w, h): (f32, f32)) -> (f32, f32) {
    (WIDTH.min(w * 0.8), (h * TOP).round())
}

/// The panel without what is in it. It has the same place for each owner.
fn card(size: (f32, f32), label: String, theme: &Theme) -> El {
    let (width, top) = place_in(size);
    col()
        .key("panel")
        .role("dialog")
        .label(label)
        // The line is around it, as in the design.
        .absolute(((size.0 - width) / 2.0).round() - LINE, top - LINE)
        .w(width + 2.0 * LINE)
        .padding(ROOM + LINE)
        .radius(ROUND)
        .fill(rgb(theme.surface))
        .border(LINE, rgb(theme.line))
        .shadow(SHADOW.0, SHADOW.1, rgb(theme.shadow).alpha(SHADOW.2))
}

/// A line of the list.
fn one_of(line: El, is_chosen: bool, theme: &Theme) -> El {
    let line = line
        .w_full()
        .h(LINE_HEIGHT)
        .px(PAD)
        .gap(10.0)
        .items_center()
        .radius(ROUND_ROW)
        .focusable(false);
    match is_chosen {
        true => line.fill(rgb(theme.selected)),
        false => line.hover_fill(rgb(theme.selected).alpha(0.5)),
    }
}

impl Owner<'_> {
    /// Over the window, which has this size.
    pub fn view(&self, size: (f32, f32), shows: &Shows) -> El {
        match self {
            Owner::Kea(panel) => panel.view(size, shows.theme),
            Owner::Neovim(line) => command_line(line, size, shows),
        }
    }
}

/// `shows`: that of the editor.
fn command_line(line: &CommandLine, size: (f32, f32), shows: &Shows) -> El {
    let theme = shows.theme;
    let (width, top) = place_in(size);
    let list = line.list.as_ref().filter(|list| !list.rows.is_empty());
    let all = list.map_or(0, |list| list.all);
    // It has its place from the start, so that the text does not move for it.
    let count = width_of("999 of 999", theme) + 8.0;
    let cols = ((width - 2.0 * (ROOM + PAD) - count) / shows.cell.0) as usize;
    let room = size.1 - top - 2.0 * ROOM - 16.0;
    let rows = (((room - FIELD) / 2.0 / shows.cell.1) as usize).max(2);
    let (typed, height) = command::text_of(line, cols.max(1), rows, shows);
    // One row is as high as the field of Kea.
    let field = FIELD + height - shows.cell.1;
    let most = (((room - field) / LINE_HEIGHT) as usize).clamp(1, MOST);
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
        .h(field)
        .px(PAD)
        // The words are as high as in the field of Kea.
        .pb(2.0)
        .items_center()
        .child(typed)
        .child(el().grow(1.0))
        .children(says);
    let list = list.map(|list| {
        let lines = shown(list, most).map(|(at, says)| offer(list, at, says, shows));
        let all = col().role("listbox").label("Neovim offers").w_full();
        all.children(lines)
    });
    card(size, line.whole(), theme)
        .modal(true, Window::leave_command)
        .child(field)
        .children(list)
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
    let says = text(says.to_owned()).font(theme.text);
    // The words stand under those of the command, right of its sign.
    let says = says.color(rgb(theme.ink)).ml(shows.cell.0);
    one_of(line, list.chosen == Some(at), theme).child(says.grow(1.0).min_w(0.0).truncate())
}

/// The arrow keys, and Ctrl+N and Ctrl+P. A Mac gives the last two as text.
fn steps(event: &KeyEvent) -> Option<isize> {
    let has_ctrl = event.mods.ctrl;
    match &event.key {
        Key::Down => Some(1),
        Key::Up => Some(-1),
        Key::Command('n') if has_ctrl => Some(1),
        Key::Command('p') if has_ctrl => Some(-1),
        Key::Text(text) if has_ctrl && text == "n" => Some(1),
        Key::Text(text) if has_ctrl && text == "p" => Some(-1),
        _ => None,
    }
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
        super::lines(machines, &lists, &Keys::read(START).unwrap())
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
        }
    }

    #[test]
    fn a_question_about_a_long_name_is_still_a_question() {
        let long = format!("docs/{}ä.txt", "Donaudampfschiff".repeat(9));
        let files = vec![long];
        let lists = Lists::Unsaved {
            panes: Vec::new(),
            files,
            buffers: Vec::new(),
            since: 0.0,
        };
        let asks = Panel::new(&[], lists, &Keys::read(START).unwrap()).asks();
        assert!(asks.ends_with("schiffä.txt before it closes?"), "{asks}");
        assert!(asks.chars().count() < 65, "{asks}");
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
        let mut panel = Panel::new(&[], Lists::Everything, &before);
        let place = |panel: &Panel, name: &str| {
            let line = panel.lines.iter().find(|line| line.name == name);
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
}
