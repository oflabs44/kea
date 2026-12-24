//! The panel that finds a tab, a hidden pane, or an action by a few letters of its name, and goes to it
//! or does it. Sizes and spaces are those of `docs/design/app.css`.

use std::cmp::Reverse;

use kea_client::{Direction, HiddenPane, PaneId, ProgramStatus, Project, ProjectId, TabId};
use rune::{
    El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, text, text_input,
};

use crate::agent::{self, Sign, word};
use crate::draw::rgb;
use crate::keys::{Typed, typed};
use crate::layout::LINE;
use crate::leader::{self, Action};
use crate::link::Work;
use crate::sidebar;
use crate::theme::Theme;
use crate::window::Window;

pub struct Panel {
    lists: Lists,
    /// As it was when the panel opened, so nothing moves under the hand of a person.
    lines: Vec<Line>,
    typed: TextEdit,
    /// The chosen one of the lines that were found.
    at: usize,
}

/// What it looks through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Lists {
    Everything,
    /// The hidden panes of a project.
    Hidden(ProjectId),
}

#[derive(Debug, Clone, PartialEq)]
struct Line {
    /// Of a tab or a pane only.
    sign: Option<Sign>,
    name: String,
    status: Option<ProgramStatus>,
    /// Where it is, or the keys that do it too.
    place: String,
    does: Choice,
}

/// What happens to a line that a person chose.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Choice {
    /// With the pane of the agent that the line names, which gets the keys.
    Show(TabId, Option<PaneId>),
    BringBack(PaneId),
    Act(Action),
}

fn lines(work: &Work, lists: Lists) -> Vec<Line> {
    if let Lists::Hidden(id) = lists {
        let project = work.projects.iter().find(|project| project.id == id);
        let hidden = project.into_iter().flat_map(|project| &project.hidden);
        return hidden.map(|pane| hidden_pane(work, pane, "")).collect();
    }
    let mut lines: Vec<_> = work.projects.iter().flat_map(|p| places(work, p)).collect();
    // What waits for a person is first.
    lines.sort_by_key(|line| !matches!(line.status, Some(ProgramStatus::Blocked { .. })));
    let actions = leader::KEYS.iter().flat_map(|hint| {
        let keys = hint.keys.iter();
        keys.map(|(key, action)| (hint.says, *key, *action))
    });
    let actions = actions.filter(|(.., action)| *action != Action::Find);
    // Nobody looks for these here, so they come last.
    let (moves, others): (Vec<_>, Vec<_>) =
        actions.partition(|(.., action)| matches!(action, Action::Focus(_)));
    let actions = others.into_iter().chain(moves);
    lines.extend(actions.map(|(says, key, action)| Line {
        sign: None,
        name: match action {
            Action::Focus(Direction::Left) => "Go to the pane on the left".to_owned(),
            Action::Focus(Direction::Right) => "Go to the pane on the right".to_owned(),
            Action::Focus(Direction::Up) => "Go to the pane above".to_owned(),
            Action::Focus(Direction::Down) => "Go to the pane below".to_owned(),
            _ => says.to_owned(),
        },
        status: None,
        place: leader::written(key),
        does: Choice::Act(action),
    }));
    lines
}

/// The tabs of a project and its hidden panes, as the sidebar has them.
fn places<'a>(work: &'a Work, project: &'a Project) -> impl Iterator<Item = Line> + 'a {
    let tabs = project.tabs.iter().map(move |tab| {
        let agent = sidebar::most(work, [&tab.layout], &[]);
        Line {
            sign: Some(Sign::of(agent.map(|agent| &agent.reported))),
            name: sidebar::name(tab, agent).into_owned(),
            status: agent.map(|agent| agent.reported.status),
            place: project.name.clone(),
            does: Choice::Show(tab.id, agent.map(|agent| agent.pane)),
        }
    });
    let hidden = project.hidden.iter();
    tabs.chain(
        hidden.map(move |pane| hidden_pane(work, pane, &format!("{}, hidden", project.name))),
    )
}

fn hidden_pane(work: &Work, hidden: &HiddenPane, place: &str) -> Line {
    let agent = sidebar::most(work, [], std::slice::from_ref(hidden));
    let agent = agent.map(|agent| &agent.reported);
    Line {
        sign: Some(Sign::of(agent)),
        name: agent::title(&hidden.pane.content, agent),
        status: agent.map(|agent| agent.status),
        place: place.to_owned(),
        does: Choice::BringBack(hidden.pane.id),
    }
}

/// The lines that have the letters of each word in this order, the best ones first.
fn found<'a>(lines: &'a [Line], typed: &str) -> Vec<&'a Line> {
    let lower = |text: &str| text.to_lowercase().chars().collect::<Vec<_>>();
    let words: Vec<_> = typed.split_whitespace().map(lower).collect();
    let scored = lines.iter().filter_map(|line| {
        // Not the keys: many of them have the same letters.
        let place = line.sign.map_or("", |_| &line.place);
        let text = lower(&format!("{} {place}", line.said()));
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

impl Line {
    fn said(&self) -> String {
        match self.status {
            Some(status) => format!("{}, {}", self.name, word(status)),
            None => self.name.clone(),
        }
    }
}

const WIDTH: f32 = 600.0;
/// Its top edge, in the height of the window.
const TOP: f32 = 0.12;
const ROOM: f32 = 6.0;
const FIELD: f32 = 46.0;
const LINE_HEIGHT: f32 = 36.0;
/// So many lines have a place. The others come with the arrow keys or the wheel.
const MOST: usize = 9;

impl Panel {
    /// Nothing is typed.
    pub fn is_empty(&self) -> bool {
        self.typed.text.is_empty()
    }

    pub fn new(work: &Work, lists: Lists) -> Panel {
        let mut typed = TextEdit::new("");
        typed.focused = true;
        Panel {
            lists,
            lines: lines(work, lists),
            typed,
            at: 0,
        }
    }

    pub fn chosen(&self) -> Option<Choice> {
        let found = found(&self.lines, &self.typed.text);
        found.get(self.at).map(|line| line.does)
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
    pub fn view(&self, (w, h): (f32, f32), theme: &Theme) -> El {
        let width = WIDTH.min(w * 0.8);
        let top = (h * TOP).round();
        let found = found(&self.lines, &self.typed.text);
        let list = match (found.is_empty(), self.lists) {
            (true, lists) => {
                let says = match lists {
                    Lists::Everything => {
                        "Nothing has this name. Try a project, a tab, or a word such as split."
                    }
                    Lists::Hidden(_) => "Nothing has this name.",
                };
                let says = text(says).font(theme.font).color(rgb(theme.quiet));
                el().w_full().px(12.0).pt(8.0).pb(12.0).child(says)
            }
            (false, _) => {
                let all = found.len() as f32 * LINE_HEIGHT;
                let most = MOST as f32 * LINE_HEIGHT;
                let room = h - top - 2.0 * ROOM - FIELD - 16.0;
                let height = all.min(most).min(room.max(LINE_HEIGHT));
                let lines = found.iter().enumerate();
                let lines = lines.map(|(at, line)| line.view(at, at == self.at, width, theme));
                let list = col().key("found").role("listbox").label("Found").w_full();
                let list = list.h(height).children(lines);
                match height < all {
                    true => list.scroll(ScrollSpec::default()),
                    false => list,
                }
            }
        };
        col()
            .key("panel")
            .role("dialog")
            .label("Find anything")
            // The line is around it, as in the design.
            .absolute(((w - width) / 2.0).round() - LINE, top - LINE)
            .w(width + 2.0 * LINE)
            .padding(ROOM + LINE)
            .radius(12.0 + LINE)
            .fill(rgb(theme.surface))
            .border(LINE, rgb(theme.line))
            .shadow(14.0, 40.0, rgb(theme.shadow).alpha(0.3))
            // Esc, and a click beside it.
            .modal(true, Window::close_panel)
            .child(self.field(theme))
            .child(list)
    }

    fn field(&self, theme: &Theme) -> El {
        let asks = match self.lists {
            Lists::Everything => "Find an agent, a tab, or a command",
            Lists::Hidden(_) => "Bring back a hidden pane",
        };
        let font = TextStyle {
            size: 16.0,
            line_height: 24.0,
            ..theme.font
        };
        let field = text_input(&self.typed, font)
            .key("find")
            .label(asks)
            .single_line()
            .w_full()
            .color(rgb(theme.ink))
            .caret_color(rgb(theme.ink))
            .selection_color(rgb(theme.selected))
            .placeholder(asks, rgb(theme.quiet))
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
    /// `width`: of the panel.
    fn view(&self, at: usize, is_chosen: bool, width: f32, theme: &Theme) -> El {
        let does = self.does;
        let line = row()
            .key(format!("found-{at}"))
            .role("option")
            .label(format!("{}, {}", self.said(), self.place))
            .w_full()
            .h(LINE_HEIGHT)
            .px(12.0)
            .gap(10.0)
            .items_center()
            .radius(6.0)
            .focusable(false)
            .on_press(move |s: &mut Window, tx: &mut Tx| s.pick(does, tx));
        let line = match is_chosen {
            true => line.fill(rgb(theme.selected)),
            false => line.hover_fill(rgb(theme.selected).alpha(0.5)),
        };
        let sign = match self.sign {
            Some(sign) => sign.view(self.status, false, theme),
            None => el().size(20.0, 20.0),
        };
        let name = text(self.said()).font(theme.font).color(rgb(theme.ink));
        let place = text(self.place.clone()).font(theme.font);
        let place = place.color(rgb(theme.quiet)).max_w(width * 0.45);
        let dot = self.status.and_then(|status| agent::dot(status, theme));
        line.child(sign)
            .child(name.grow(1.0).min_w(0.0).truncate())
            .child(place.truncate())
            .children(dot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::tests::{hidden, project, tab};
    use serde_json::json;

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
            statuses: vec![status(5, "blocked"), status(3, "working")],
        }
    }

    fn said(lines: &[&Line]) -> Vec<String> {
        let said = lines.iter();
        said.map(|line| format!("{} | {}", line.said(), line.place))
            .collect()
    }

    #[test]
    fn it_lists_the_tabs_the_hidden_panes_and_every_other_action() {
        let all = lines(&work(), Lists::Everything);
        let (places, actions): (Vec<_>, Vec<_>) = all.iter().partition(|line| line.sign.is_some());
        let expected = [
            // It waits for the person.
            "Pi, Needs you | shop, hidden",
            "Split view | shop",
            "Pi, Working | shop",
            "sh | shop, hidden",
            "sh | bar",
        ];
        assert_eq!(said(&places), expected);
        assert_eq!(places[0].does, Choice::BringBack(PaneId(5)));
        assert_eq!(places[2].does, Choice::Show(TabId(11), Some(PaneId(3))));
        let keys = leader::KEYS.iter().flat_map(|hint| hint.keys);
        // All but the one that opens the panel, and no two with one name.
        assert_eq!(actions.len(), keys.count() - 1);
        let names: std::collections::HashSet<_> = actions.iter().map(|line| &line.name).collect();
        assert_eq!(names.len(), actions.len());

        let hidden = lines(&work(), Lists::Hidden(ProjectId(1)));
        let hidden: Vec<_> = hidden.iter().map(|line| line.does).collect();
        assert_eq!(hidden, [4, 5].map(|id| Choice::BringBack(PaneId(id))));
        assert_eq!(lines(&work(), Lists::Hidden(ProjectId(2))), []);
    }

    #[test]
    fn the_best_match_is_first() {
        let line = |name: &str, place: &str| Line {
            sign: (!place.contains('+')).then_some(Sign::Terminal),
            name: name.to_owned(),
            status: None,
            place: place.to_owned(),
            does: Choice::Act(Action::Close),
        };
        let lines = [
            line("Tab size, Asks permission", "kea"),
            line("Grün", "website"),
            line("Split to the right", "ctrl+b v"),
            line("Split down", "ctrl+b s"),
            line("New tab", "ctrl+b c"),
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
