//! The leader key: after it, the next key does something in Kea, and the hints say what each one does.
//! See "The leader, without modes" in `docs/architecture.md`. Sizes and spaces are those of
//! `docs/design/app.css`.

use kea_nvim::hints::Hint;
use kea_term::Key;
use rune::text::advance;
use rune::{El, KeyEvent, Mods, ScrollSpec, col, el, row, text};

use crate::call::Call;
use crate::draw::{floating, rgb};
use crate::keys::key;
use crate::layout::{LINE, TITLE};
use crate::panel::PAD;
use crate::shortcuts::{Keys, Next};
use crate::theme::Theme;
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
#[derive(Debug, Clone, PartialEq)]
pub enum Then {
    /// It goes to the program.
    Program,
    Nothing,
    Does(Call),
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
                    Some(call) => (Leader::Ended, Then::Does(call)),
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
                        Next::Does(call) => return (Leader::Ended, Then::Does(call)),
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

const ROW: f32 = 24.0;
/// Above the first row and below the last one.
const ROOM: f32 = 7.0;
/// Between the keys and what they do.
const GAP: f32 = 16.0;

/// What can follow the keys that came after the leader.
pub fn after(keys: &Keys, before: &[Key]) -> Vec<Hint> {
    let hints = keys.hints(before).into_iter();
    let hints = hints.map(|(keys, says)| {
        // "p r, s" is two ways, and "h j k l" is four.
        let has_sequence = keys.iter().any(|keys| keys.contains(' '));
        Hint {
            keys: keys.join(if has_sequence { ", " } else { " " }),
            says: says.to_owned(),
            is_quiet: false,
        }
    });
    hints.collect()
}

/// The hints of the leader, and those of a half-typed command in an editor. In the corner at the right of this room,
/// which is all above the footer.
pub fn hints(hints: &[Hint], (w, h): (f32, f32), theme: &Theme) -> El {
    let widest = |widths: &mut dyn Iterator<Item = f32>| widths.fold(0.0, f32::max).ceil();
    // All words start at the same place, also beside a long key.
    let of_keys = widest(&mut hints.iter().map(|hint| advance(&hint.keys, theme.key)));
    let of_words = widest(&mut hints.iter().map(|hint| advance(&hint.says, theme.font)));
    let mut lines: Vec<_> = (hints.iter())
        .map(|hint| {
            let keys = text(hint.keys.clone())
                .font(theme.key)
                .color(rgb(theme.active));
            let ink = if hint.is_quiet {
                theme.quiet
            } else {
                theme.ink
            };
            let says = text(hint.says.clone()).font(theme.font).color(rgb(ink));
            let line = row().w_full().h(ROW).px(PAD).gap(GAP).items_center();
            line.child(el().w(of_keys).child(keys))
                .child(says.min_w(0.0).truncate())
        })
        .collect();
    let mut width = of_keys + GAP + of_words;
    if lines.is_empty() {
        let says = "Your keys file has nothing after the leader.";
        width = advance(says, theme.font).ceil();
        let says = text(says).font(theme.font).color(rgb(theme.ink));
        lines.push(row().h(ROW).px(PAD).items_center().child(says));
    }
    // One point more, since a text that just fits can lose its end.
    let width = (width + 2.0 * PAD + 1.0).min(w - LINE);
    // The titles of the panes stay free, and no row is cut. What is too long goes on in columns beside.
    let room = ((h - TITLE - 2.0 * ROOM - LINE) / ROW).floor().max(1.0) as usize;
    let columns = (lines.len().div_ceil(room)).min(((w - LINE) / width) as usize);
    let tall = lines.len().div_ceil(columns);
    let mut lines = lines.into_iter();
    let parts = (0..columns).map(|_| col().w(width).children(lines.by_ref().take(tall)));
    let list = tall.min(room) as f32 * ROW;
    let rows = row()
        .key("keys")
        .w_full()
        .h(list)
        .items_start()
        .children(parts.collect::<Vec<_>>());
    let rows = match tall > room {
        // The text fades where more of it is.
        true => rows.scroll(ScrollSpec::default()).scroll_edge_fade(ROW),
        false => rows,
    };
    let width = width * columns as f32 + LINE;
    let height = list + 2.0 * ROOM + LINE;
    let card = col()
        .key("hints")
        .role("menu")
        .label("Keys")
        .absolute(w - width, h - height)
        .size(width, height)
        .pt(ROOM + LINE)
        .pl(LINE)
        // A click here is not for the pane below.
        .on_press(|_: &mut Window| {})
        .child(rows);
    // The edge of the window and the line of the footer are its other sides.
    floating(card, [LINE, 0.0, 0.0, LINE], theme)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Action;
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
            (text("x"), Mods::NONE, Then::Does(Call::Act(Action::Close))),
            // Ctrl is still down, or Caps Lock is on.
            (command('x'), CTRL, Then::Does(Call::Act(Action::Close))),
            (text("X"), Mods::NONE, Then::Does(Call::Act(Action::Close))),
            (text("u"), Mods::NONE, Then::Nothing),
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
        assert_eq!(
            does(&[("g", none), ("x", none)]),
            Then::Does(Call::Act(Action::Close))
        );
        let shifted = [("g", none), ("X", Mods::SHIFT)];
        assert_eq!(does(&shifted), Then::Does(Call::Act(Action::Zoom)));
        assert_eq!(
            does(&[("?", Mods::SHIFT)]),
            Then::Does(Call::Act(Action::Find))
        );
        assert_eq!(does(&[("g", none), ("?", none)]), Then::Nothing);

        let ctrl_shift = CTRL | Mods::SHIFT;
        let (after, then) = press(&Leader::Off, keys, rune::Key::Right, ctrl_shift);
        assert_eq!(then, Then::Does(Call::Act(Action::NextTab)));
        assert_eq!(repeat(&after, keys), Then::Nothing);
        let cmd = Mods {
            logo: true,
            cmd: cfg!(target_os = "macos"),
            ..none
        };
        let (_, then) = press(&Leader::Off, keys, rune::Key::Command('t'), cmd);
        assert_eq!(then, Then::Does(Call::Act(Action::NewTab)));
    }
}
