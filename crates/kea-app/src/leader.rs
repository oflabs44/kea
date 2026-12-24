//! The leader key: after it, the next key does something in Kea, and the hints say what each one does.
//! See "The leader, without modes" in `docs/architecture.md`. Sizes and spaces are those of
//! `docs/design/app.css`.

use kea_client::Direction;
use rune::{El, Key, KeyEvent, TextStyle, col, el, row, text};

use crate::draw::rgb;
use crate::layout::LINE;
use crate::theme::Theme;
use crate::window::Window;

/// What a person can do with the leader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Split(Direction),
    Focus(Direction),
    Close,
    NewTab,
    NextTab,
    PreviousTab,
}

/// What can come next, as the hints list it.
pub type Menu = &'static [Hint];

/// One line of the hints: keys, and what they do.
#[derive(Debug)]
pub struct Hint {
    says: &'static str,
    keys: &'static [(char, Does)],
}

#[derive(Debug)]
enum Does {
    Act(Action),
    /// More keys follow.
    Open(Menu),
}

const fn hint(says: &'static str, keys: &'static [(char, Does)]) -> Hint {
    Hint { says, keys }
}

/// The leader with Ctrl, which works everywhere.
const ANYWHERE: char = ' ';
/// The leader alone, where nothing takes text.
const PLAIN: char = ' ';

/// All keys after the leader. Each letter is in the same place on a German and on a US keyboard.
pub const KEYS: Menu = &[
    hint(
        "Move between panes",
        &[
            ('h', Does::Act(Action::Focus(Direction::Left))),
            ('j', Does::Act(Action::Focus(Direction::Down))),
            ('k', Does::Act(Action::Focus(Direction::Up))),
            ('l', Does::Act(Action::Focus(Direction::Right))),
        ],
    ),
    hint("Split this pane…", &[('s', Does::Open(SPLIT))]),
    hint("Close this pane", &[('x', Does::Act(Action::Close))]),
    hint("Next tab", &[('n', Does::Act(Action::NextTab))]),
    hint("Previous tab", &[('p', Does::Act(Action::PreviousTab))]),
    hint("New tab", &[('c', Does::Act(Action::NewTab))]),
];

const SPLIT: Menu = &[
    hint(
        "Split to the right",
        &[('r', Does::Act(Action::Split(Direction::Right)))],
    ),
    hint(
        "Split down",
        &[('d', Does::Act(Action::Split(Direction::Down)))],
    ),
];

/// Where the leader is.
#[derive(Debug, Clone, Copy, Default)]
pub enum Leader {
    /// Keys go to the program.
    #[default]
    Off,
    /// The hints show, and the next key is for Kea.
    Waits(Menu),
    /// A key ended it and may still be held. The program does not get its repeats.
    Ended,
}

/// A key, as the leader sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Press {
    Leader,
    Letter(char),
    Other,
    /// The system says again that the last key is held.
    Repeat,
}

/// What becomes of a key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Then {
    /// It goes to the program.
    Program,
    Nothing,
    Act(Action),
}

impl Leader {
    /// Every change that a key makes.
    pub fn press(self, press: Press) -> (Leader, Then) {
        match (self, press) {
            (Leader::Off, Press::Leader) => (Leader::Waits(KEYS), Then::Nothing),
            (Leader::Off, _) => (Leader::Off, Then::Program),
            (Leader::Waits(_) | Leader::Ended, Press::Repeat) => (self, Then::Nothing),
            (Leader::Ended, _) => Leader::Off.press(press),
            // Twice: a program that uses this key itself gets it.
            (Leader::Waits(_), Press::Leader) => (Leader::Ended, Then::Program),
            (Leader::Waits(menu), Press::Letter(letter)) => {
                let mut keys = menu.iter().flat_map(|hint| hint.keys);
                match keys.find(|(key, _)| *key == letter) {
                    Some((_, Does::Open(menu))) => (Leader::Waits(menu), Then::Nothing),
                    Some((_, Does::Act(action))) => (Leader::Ended, Then::Act(*action)),
                    None => (Leader::Ended, Then::Nothing),
                }
            }
            // Also Esc.
            (Leader::Waits(_), Press::Other) => (Leader::Ended, Then::Nothing),
        }
    }

    pub fn waits(self) -> Option<Menu> {
        match self {
            Leader::Waits(menu) => Some(menu),
            Leader::Off | Leader::Ended => None,
        }
    }
}

/// `takes_text`: whether what has the focus does, so that a plain Space is text.
pub fn pressed(event: &KeyEvent, is_repeat: bool, takes_text: bool) -> Press {
    if is_repeat {
        return Press::Repeat;
    }
    let held = event.mods;
    let letter = match &event.key {
        Key::Text(text) => {
            let mut chars = text.chars();
            chars.next().filter(|_| chars.next().is_none())
        }
        // Ctrl can still be down from the leader.
        Key::Command(c) => Some(*c),
        _ => None,
    };
    match letter {
        _ if held.alt || held.logo => Press::Other,
        Some(ANYWHERE) if held.ctrl && !held.shift => Press::Leader,
        Some(PLAIN) if !held.ctrl && !held.shift && !takes_text => Press::Leader,
        // With Caps Lock, too.
        Some(c) => Press::Letter(c.to_ascii_lowercase()),
        None => Press::Other,
    }
}

/// The room of the hints from the edges of the window, and their width.
const LEFT: f32 = 8.0;
const BOTTOM: f32 = 40.0;
const WIDTH: f32 = 460.0;
const ROOM: f32 = 10.0;
const ROW: f32 = 24.0;
const BETWEEN: (f32, f32) = (20.0, 2.0);

/// Over the window, which has this size.
pub fn hints(menu: Menu, (w, h): (f32, f32), theme: &Theme) -> El {
    // Several keys that do the same kind of thing take a whole row.
    let (wide, narrow): (Vec<_>, Vec<_>) = menu.iter().partition(|hint| hint.keys.len() > 1);
    let wide = wide.into_iter().map(|hint| line(hint, 64.0, theme));
    let pairs = narrow.chunks(2).map(|pair| {
        let half = |at: usize| match pair.get(at) {
            Some(hint) => line(hint, 16.0, theme),
            None => el(),
        };
        row()
            .w_full()
            .gap(BETWEEN.0)
            .child(half(0).grow(1.0).flex_basis(0.0))
            .child(half(1).grow(1.0).flex_basis(0.0))
    });
    let lines: Vec<_> = wide.chain(pairs).collect();
    let count = lines.len() as f32;
    let height = 2.0 * ROOM + count * ROW + (count - 1.0) * BETWEEN.1;
    let width = WIDTH.min(w - 2.0 * LEFT);
    col()
        .key("hints")
        .role("menu")
        .label("Keys")
        // The line is around it, as in the design.
        .absolute(LEFT - LINE, h - BOTTOM - height - LINE)
        .size(width + 2.0 * LINE, height + 2.0 * LINE)
        .px(ROOM + LINE)
        .py(ROOM + LINE)
        .gap(BETWEEN.1)
        .radius(10.0 + LINE)
        .fill(rgb(theme.surface))
        .border(LINE, rgb(theme.line))
        .shadow(14.0, 40.0, rgb(theme.shadow).alpha(0.3))
        // A click here is not for the pane below.
        .on_press(|_: &mut Window| {})
        .children(lines)
}

fn line(hint: &Hint, width: f32, theme: &Theme) -> El {
    let keys: Vec<_> = hint.keys.iter().map(|(key, _)| key.to_string()).collect();
    let font = TextStyle {
        weight: 600.0,
        line_height: 18.0,
        ..theme.mono
    };
    let keys = text(keys.join(" ")).font(font).color(rgb(theme.active));
    row()
        .h(ROW)
        .px(4.0)
        .gap(10.0)
        .items_center()
        .child(el().w(width).child(keys))
        .child(text(hint.says).font(theme.font).color(rgb(theme.ink)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    /// Each way through the menus.
    fn ways(menu: Menu, before: &str, to: &mut Vec<(String, Action)>) {
        for (key, does) in menu.iter().flat_map(|hint| hint.keys) {
            let way = format!("{before}{key}");
            match does {
                Does::Act(action) => to.push((way, *action)),
                Does::Open(menu) => ways(menu, &way, to),
            }
        }
    }

    fn types(leader: Leader, keys: &str) -> (Leader, Then) {
        keys.chars()
            .fold((leader, Then::Nothing), |(leader, _), key| {
                leader.press(Press::Letter(key))
            })
    }

    #[test]
    fn no_two_keys_clash_and_each_action_has_one() {
        let mut all = Vec::new();
        ways(KEYS, "", &mut all);
        for (way, action) in &all {
            // With a clash, the first one would win.
            let (_, then) = types(Leader::Waits(KEYS), way);
            assert_eq!(then, Then::Act(*action), "{way}");
            // These have another place, or need another key, on a German keyboard.
            assert!(
                way.chars()
                    .all(|c| c.is_ascii_lowercase() && !"yz".contains(c))
            );
        }
        let sides = [
            Direction::Left,
            Direction::Down,
            Direction::Up,
            Direction::Right,
        ];
        let focus = sides.map(Action::Focus);
        let splits = [Direction::Right, Direction::Down].map(Action::Split);
        let others = [
            Action::Close,
            Action::NewTab,
            Action::NextTab,
            Action::PreviousTab,
        ];
        for action in focus.iter().chain(&splits).chain(&others) {
            assert!(all.iter().any(|(_, has)| has == action), "{action:?}");
        }
    }

    #[test]
    fn a_key_goes_to_kea_or_to_the_program_and_never_to_both() {
        let off = Leader::Off;
        assert_eq!(off.press(Press::Letter('x')).1, Then::Program);
        assert_eq!(off.press(Press::Repeat).1, Then::Program);
        let (waits, then) = off.press(Press::Leader);
        assert!(waits.waits().is_some());
        assert_eq!(then, Then::Nothing);
        // Still held.
        assert!(waits.press(Press::Repeat).0.waits().is_some());
        // Each of them ends it, also in the second menu. A held key does not run into the program, and
        // the next one does.
        let (deeper, _) = types(waits, "s");
        assert!(deeper.waits().is_some());
        for (leader, press, expected) in [
            (waits, Press::Letter('x'), Then::Act(Action::Close)),
            (waits, Press::Letter('q'), Then::Nothing),
            (waits, Press::Other, Then::Nothing),
            (waits, Press::Leader, Then::Program),
            (deeper, Press::Letter('x'), Then::Nothing),
            (deeper, Press::Other, Then::Nothing),
        ] {
            let (after, then) = leader.press(press);
            assert_eq!(then, expected, "{press:?}");
            assert!(after.waits().is_none());
            assert_eq!(after.press(Press::Repeat).1, Then::Nothing);
            assert_eq!(after.press(Press::Letter('x')).1, Then::Program);
            assert!(after.press(Press::Leader).0.waits().is_some());
        }
    }

    #[test]
    fn a_space_is_text_where_something_takes_text() {
        let ctrl = Mods {
            ctrl: true,
            cmd: !cfg!(target_os = "macos"),
            ..Mods::NONE
        };
        let press = |key: &Key, mods, takes_text| {
            let key = key.clone();
            pressed(&KeyEvent { key, mods }, false, takes_text)
        };
        let text = |text: &str| Key::Text(text.to_owned());
        let space = text(" ");
        assert_eq!(press(&space, Mods::NONE, true), Press::Letter(' '));
        assert_eq!(press(&space, Mods::NONE, false), Press::Leader);
        assert_eq!(press(&space, Mods::SHIFT, false), Press::Letter(' '));
        for key in [space, Key::Command(' ')] {
            assert_eq!(press(&key, ctrl, true), Press::Leader);
        }
        // Ctrl is still down, or Caps Lock is on.
        for (key, mods) in [(Key::Command('x'), ctrl), (text("X"), Mods::NONE)] {
            assert_eq!(press(&key, mods, true), Press::Letter('x'));
        }
        for (key, mods) in [(text("x"), Mods::ALT), (Key::Escape, Mods::NONE)] {
            assert_eq!(press(&key, mods, true), Press::Other);
        }
    }
}
