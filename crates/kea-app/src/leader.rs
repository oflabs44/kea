//! The leader key: after it, the next key does something in Kea, and the hints say what each one does.
//! See "The leader, without modes" in `docs/architecture.md`. Sizes and spaces are those of
//! `docs/design/app.css`.

use kea_term::Key;
use rune::text::advance;
use rune::{El, KeyEvent, Mods, ScrollSpec, TextStyle, col, el, row, text};

use crate::command::Action;
use crate::draw::rgb;
use crate::keys::key;
use crate::layout::LINE;
use crate::shortcuts::{Keys, Next};
use crate::theme::{ROUND, SHADOW, Theme};
use crate::window::Window;

/// Where the leader is.
#[derive(Debug, Clone, Default)]
pub enum Leader {
    /// Keys go to the program.
    #[default]
    Off,
    /// The hints show, and the next key is for Kea. These came after the leader.
    Waits(Vec<Key>),
    /// A key ended it and may still be held. The program does not get its repeats.
    Ended,
}

/// What becomes of a key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Then {
    /// It goes to the program.
    Program,
    Nothing,
    Act(Action),
}

/// A key as it came, and what it depends on.
#[derive(Clone, Copy)]
pub struct Press<'a> {
    pub event: &'a KeyEvent,
    /// The system says again that the last key is held.
    pub is_repeat: bool,
    /// Whether what has the focus does, so that a plain Space is text.
    pub takes_text: bool,
}

impl Leader {
    /// Every change that a key makes.
    pub fn press(self, press: Press, keys: &Keys) -> (Leader, Then) {
        let event = press.event;
        match self {
            Leader::Off if press.is_repeat => (Leader::Off, Then::Program),
            Leader::Waits(_) | Leader::Ended if press.is_repeat => (self, Then::Nothing),
            Leader::Off | Leader::Ended => {
                let Some(key) = key(event) else {
                    return (Leader::Off, Then::Program);
                };
                if keys.is_leader(&key, press.takes_text) {
                    return (Leader::Waits(Vec::new()), Then::Nothing);
                }
                match keys.direct(&key) {
                    Some(action) => (Leader::Ended, Then::Act(action)),
                    None => (Leader::Off, Then::Program),
                }
            }
            Leader::Waits(before) => {
                let Some(pressed) = key(event) else {
                    return (Leader::Ended, Then::Nothing);
                };
                // Twice: a program that uses this key itself gets it.
                if before.is_empty() && keys.is_leader(&pressed, press.takes_text) {
                    return (Leader::Ended, Then::Program);
                }
                // Ctrl can still be down from the leader. With Shift too, it is a key for copy or paste.
                let held = event.mods;
                let is_ctrl = held.ctrl && !held.shift && !held.alt && !held.logo;
                let alone = is_ctrl.then(|| {
                    let mods = Mods::NONE;
                    let key = event.key.clone();
                    self::key(&KeyEvent { key, mods })
                });
                for key in [Some(pressed), alone.flatten()].into_iter().flatten() {
                    let mut all = before.clone();
                    all.push(key);
                    match keys.after(&all) {
                        Next::Does(action) => return (Leader::Ended, Then::Act(action)),
                        Next::Waits => return (Leader::Waits(all), Then::Nothing),
                        Next::Nothing => {}
                    }
                }
                // Also Esc.
                (Leader::Ended, Then::Nothing)
            }
        }
    }
}

/// The room of the hints from the edges of the window, and their width.
const LEFT: f32 = 8.0;
const BOTTOM: f32 = 40.0;
const WIDTH: f32 = 460.0;
const ROOM: f32 = 10.0;
const ROW: f32 = 24.0;
const BETWEEN: (f32, f32) = (20.0, 2.0);

/// Whether it has several keys, the keys, and what they do.
type Hint = (bool, String, &'static str);

/// What can follow the keys that came after the leader. Over the window, which has this size.
pub fn hints(keys: &Keys, before: &[Key], (w, h): (f32, f32), theme: &Theme) -> El {
    let font = TextStyle {
        weight: 600.0,
        line_height: 18.0,
        ..theme.mono
    };
    let hints = keys.hints(before).into_iter();
    // Several keys that do the same kind of thing take a whole row.
    let (wide, narrow): (Vec<Hint>, Vec<Hint>) = hints
        .map(|(keys, says)| {
            // "p r, s" is two ways, and "h j k l" is four.
            let has_sequence = keys.iter().any(|keys| keys.contains(' '));
            let between = if has_sequence { ", " } else { " " };
            (keys.len() > 1, keys.join(between), says)
        })
        .partition(|(is_wide, ..)| *is_wide);
    // All words of a column start at the same place, also beside a long key.
    let line = |(_, keys, says): &Hint, hints: &[Hint], least| {
        let widths = hints.iter().map(|(_, keys, _)| advance(keys, font).ceil());
        line(keys, says, widths.fold(least, f32::max), font, theme)
    };
    let pairs = narrow.chunks(2).map(|pair| {
        let half = |at: usize| match pair.get(at) {
            Some(hint) => line(hint, &narrow, 16.0),
            None => el(),
        };
        row()
            .w_full()
            .gap(BETWEEN.0)
            .child(half(0).grow(1.0).flex_basis(0.0))
            .child(half(1).grow(1.0).flex_basis(0.0))
    });
    let wide = wide.iter().map(|hint| line(hint, &wide, 64.0));
    let mut lines: Vec<_> = wide.chain(pairs).collect();
    if lines.is_empty() {
        let says = text("Your keys file has nothing after the leader.").font(theme.font);
        lines.push(
            row()
                .h(ROW)
                .items_center()
                .child(says.color(rgb(theme.ink))),
        );
    }
    let count = lines.len() as f32;
    let all = count * ROW + (count - 1.0) * BETWEEN.1;
    let height = all.min(h - BOTTOM - 2.0 * ROOM - LEFT);
    let list = col().key("keys").w_full().h(height).gap(BETWEEN.1);
    let list = list.children(lines);
    let list = match height < all {
        true => list.scroll(ScrollSpec::default()),
        false => list,
    };
    let height = 2.0 * ROOM + height;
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
        .radius(ROUND + LINE)
        .fill(rgb(theme.surface))
        .border(LINE, rgb(theme.line))
        .shadow(SHADOW.0, SHADOW.1, rgb(theme.shadow).alpha(SHADOW.2))
        // A click here is not for the pane below.
        .on_press(|_: &mut Window| {})
        .child(list)
}

/// `width`: of the keys.
fn line(keys: &str, says: &'static str, width: f32, font: TextStyle, theme: &Theme) -> El {
    let keys = text(keys.to_owned()).font(font).color(rgb(theme.active));
    row()
        .h(ROW)
        .px(4.0)
        .gap(10.0)
        .items_center()
        .child(el().w(width).child(keys))
        .child(text(says).font(theme.font).color(rgb(theme.ink)).truncate())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::START;

    const CTRL: Mods = Mods {
        ctrl: true,
        cmd: !cfg!(target_os = "macos"),
        ..Mods::NONE
    };

    fn text(text: &str) -> rune::Key {
        rune::Key::Text(text.to_owned())
    }

    fn press(leader: &Leader, keys: &Keys, key: rune::Key, mods: Mods) -> (Leader, Then) {
        let event = &KeyEvent { key, mods };
        let press = Press {
            event,
            is_repeat: false,
            takes_text: true,
        };
        leader.clone().press(press, keys)
    }

    fn repeat(leader: &Leader, keys: &Keys) -> Then {
        let mods = Mods::NONE;
        let event = &KeyEvent {
            key: text("x"),
            mods,
        };
        let press = Press {
            event,
            is_repeat: true,
            takes_text: true,
        };
        leader.clone().press(press, keys).1
    }

    #[test]
    fn a_key_goes_to_kea_or_to_the_program_and_never_to_both() {
        let keys = &Keys::read(START).unwrap();
        let off = &Leader::Off;
        assert_eq!(press(off, keys, text("x"), Mods::NONE).1, Then::Program);
        assert_eq!(repeat(off, keys), Then::Program);
        let (waits, then) = press(off, keys, text("b"), CTRL);
        assert!(matches!(waits, Leader::Waits(_)));
        assert_eq!(then, Then::Nothing);
        // Still held.
        assert_eq!(repeat(&waits, keys), Then::Nothing);
        let paste = Mods {
            shift: true,
            ..CTRL
        };
        let command = rune::Key::Command;
        // Each of them ends it. A held key does not run into the program, and the next one does.
        for (key, mods, expected) in [
            (text("x"), Mods::NONE, Then::Act(Action::Close)),
            // Ctrl is still down, or Caps Lock is on.
            (command('x'), CTRL, Then::Act(Action::Close)),
            (text("X"), Mods::NONE, Then::Act(Action::Close)),
            (text("q"), Mods::NONE, Then::Nothing),
            (rune::Key::Escape, Mods::NONE, Then::Nothing),
            (rune::Key::CapsLock, Mods::NONE, Then::Nothing),
            // The keys for paste and copy do nothing here.
            (text("V"), paste, Then::Nothing),
            (command('v'), paste, Then::Nothing),
            (command('b'), CTRL, Then::Program),
        ] {
            let (after, then) = press(&waits, keys, key.clone(), mods);
            assert_eq!(then, expected, "{key:?}");
            assert!(matches!(after, Leader::Ended));
            assert_eq!(repeat(&after, keys), Then::Nothing);
            assert_eq!(press(&after, keys, text("x"), Mods::NONE).1, Then::Program);
            let (again, _) = press(&after, keys, text("b"), CTRL);
            assert!(matches!(again, Leader::Waits(_)));
        }
    }

    #[test]
    fn a_sequence_and_a_direct_shortcut_do_what_the_file_says() {
        let keys = &Keys::read(
            "leader_anywhere = 'ctrl+a'
            [leader_map]
            'g x' = 'pane.close'
            'g shift+x' = 'pane.zoom'
            '?' = 'panel.open'
            [shortcuts]
            'ctrl+shift+right' = 'tab.next'
            'cmd+t' = 'tab.new'",
        )
        .unwrap();
        let types = |typed: &[(&str, Mods)]| {
            let (waits, _) = press(&Leader::Off, keys, text("a"), CTRL);
            typed.iter().fold((waits, Then::Nothing), |(leader, _), t| {
                press(&leader, keys, text(t.0), t.1)
            })
        };
        let none = Mods::NONE;
        let (between, then) = types(&[("g", none)]);
        assert!(matches!(between, Leader::Waits(_)));
        assert_eq!(then, Then::Nothing);
        assert_eq!(keys.hints(&[]).len(), 3);
        let Leader::Waits(before) = &between else {
            unreachable!()
        };
        let left: Vec<_> = keys
            .hints(before)
            .into_iter()
            .map(|(keys, _)| keys)
            .collect();
        assert_eq!(left, [["x"], ["shift+x"]]);
        let does = |typed: &[_]| types(typed).1;
        assert_eq!(does(&[("g", none), ("x", none)]), Then::Act(Action::Close));
        let shifted = [("g", none), ("X", Mods::SHIFT)];
        assert_eq!(does(&shifted), Then::Act(Action::Zoom));
        assert_eq!(does(&[("?", Mods::SHIFT)]), Then::Act(Action::Find));
        assert_eq!(does(&[("g", none), ("?", none)]), Then::Nothing);

        let ctrl_shift = CTRL | Mods::SHIFT;
        let (after, then) = press(&Leader::Off, keys, rune::Key::Right, ctrl_shift);
        assert_eq!(then, Then::Act(Action::NextTab));
        assert_eq!(repeat(&after, keys), Then::Nothing);
        let cmd = Mods {
            logo: true,
            cmd: cfg!(target_os = "macos"),
            ..none
        };
        let (_, then) = press(&Leader::Off, keys, rune::Key::Command('t'), cmd);
        assert_eq!(then, Then::Act(Action::NewTab));
    }
}
