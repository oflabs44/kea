//! What a key of the window does in a terminal.
//!
//! Adapted from Kea v1 (`src/keys.rs`, see `NOTICE.md`).

use rune::{Key, KeyEvent, Mods};

#[derive(Debug, PartialEq)]
pub enum Typed {
    /// The terminal encodes it by the modes of its program.
    Key(kea_term::Key),
    /// Text as it is, such as a character that AltGr makes.
    Text(String),
    /// Cmd+V on a Mac, Ctrl+Shift+V elsewhere.
    Paste,
    /// Cmd+C on a Mac, Ctrl+Shift+C elsewhere. Also when nothing is selected, it must not become the Ctrl+C that
    /// ends a program.
    Copy,
}

/// Empties the prompt of an agent, or the line of a shell: Cmd+Backspace on a Mac, Ctrl+Shift+Backspace
/// elsewhere. A terminal pane gets Ctrl+U for it.
pub fn empties(key: &kea_term::Key) -> bool {
    let name = match cfg!(target_os = "macos") {
        true => "super+backspace",
        false => "ctrl+shift+backspace",
    };
    name.parse().as_ref() == Ok(key)
}

/// `None`: it is not for a terminal, such as Caps Lock or a key of the system.
pub fn typed(event: &KeyEvent) -> Option<Typed> {
    let held = event.mods;
    let shortcut = match cfg!(target_os = "macos") {
        true => held.logo && !held.ctrl,
        false => held.ctrl && held.shift && !held.logo,
    };
    match event.key {
        Key::Command('v') if shortcut => return Some(Typed::Paste),
        Key::Command('c') if shortcut => return Some(Typed::Copy),
        // The one key with Cmd that goes on, for [`empties`].
        Key::Backspace if held.logo && cfg!(target_os = "macos") => {}
        // Those of the system and its menus, such as Cmd+Q. `held.cmd` says nothing new: it comes with
        // Cmd on a Mac, and with Ctrl elsewhere.
        _ if held.logo => return None,
        _ => {}
    }
    if let Key::Text(text) = &event.key {
        let mut chars = text.chars();
        return match (chars.next(), chars.next()) {
            (None, _) => None,
            // With Shift, a space is still a space. "A" and "?" have the Shift in them.
            (Some(c), None) if !made_by_alt(held) => {
                let shift = held.shift && c == ' ';
                named(&c.to_string(), Mods { shift, ..held }).map(Typed::Key)
            }
            _ => Some(Typed::Text(text.clone())),
        };
    }
    key(event).map(Typed::Key)
}

/// Ctrl and Alt together are AltGr, which was used to make this character. On a Mac, Option was: a German
/// keyboard has `@`, `[`, and `|` there.
fn made_by_alt(held: Mods) -> bool {
    held.alt && (held.ctrl || cfg!(target_os = "macos"))
}

/// The key for the shortcuts of the window: the same with Caps Lock, and with all that is held.
pub fn key(event: &KeyEvent) -> Option<kea_term::Key> {
    let held = event.mods;
    let (name, held) = match &event.key {
        Key::Text(text) => {
            let mut chars = text.chars();
            let c = chars.next().filter(|_| chars.next().is_none())?;
            let held = match made_by_alt(held) {
                true => Mods::NONE,
                // Others have the Shift in them: "?".
                false => Mods {
                    shift: held.shift && (c == ' ' || c.is_ascii_alphabetic()),
                    ..held
                },
            };
            (c.to_ascii_lowercase().to_string(), held)
        }
        Key::Command(c) => (c.to_string(), held),
        Key::Function(n) => (format!("f{n}"), held),
        key => {
            let name = match key {
                Key::Enter => "enter",
                Key::Escape => "escape",
                Key::Tab => "tab",
                Key::Backspace => "backspace",
                Key::Delete => "delete",
                Key::Insert => "insert",
                Key::Left => "left",
                Key::Right => "right",
                Key::Up => "up",
                Key::Down => "down",
                Key::Home => "home",
                Key::End => "end",
                Key::PageUp => "pageup",
                Key::PageDown => "pagedown",
                _ => return None,
            };
            (name.to_owned(), held)
        }
    };
    named(&name, held)
}

fn named(name: &str, held: Mods) -> Option<kea_term::Key> {
    let mut whole = String::new();
    for (is_held, word) in [
        (held.ctrl, "ctrl+"),
        (held.alt, "alt+"),
        (held.shift, "shift+"),
        (held.logo, "super+"),
    ] {
        if is_held {
            whole += word;
        }
    }
    (whole + name).parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Mods = Mods {
        ctrl: true,
        // As Rune says it on each system.
        cmd: !cfg!(target_os = "macos"),
        ..Mods::NONE
    };

    /// What a program gets, or the other thing that it is.
    fn sent(key: Key, mods: Mods) -> Result<String, Option<Typed>> {
        match typed(&KeyEvent { key, mods }) {
            Some(Typed::Key(key)) => {
                let screen = kea_term::Screen::new(80, 24).unwrap();
                Ok(String::from_utf8(screen.press(&[key]).unwrap()).unwrap())
            }
            other => Err(other),
        }
    }

    #[test]
    fn a_program_gets_what_was_typed() {
        let text = |text: &str| Key::Text(text.to_owned());
        let ctrl_shift = CTRL | Mods::SHIFT;
        let with_alt = match cfg!(target_os = "macos") {
            true => Err(Some(Typed::Text("x".to_owned()))),
            false => Ok("\x1bx".to_owned()),
        };
        assert_eq!(sent(text("x"), Mods::ALT), with_alt);
        for (key, mods, bytes) in [
            (text("a"), Mods::NONE, "a"),
            (text("A"), Mods::SHIFT, "A"),
            (text("?"), Mods::SHIFT, "?"),
            (text("+"), Mods::NONE, "+"),
            (text(" "), Mods::SHIFT, " "),
            (text("é"), Mods::NONE, "é"),
            (Key::Command('c'), CTRL, "\x03"),
            // Rune gives it as text on a Mac.
            (text("c"), CTRL, "\x03"),
            (text(" "), CTRL, "\0"),
            (Key::Enter, Mods::NONE, "\r"),
            (Key::Tab, Mods::SHIFT, "\x1b[Z"),
            (Key::Right, ctrl_shift, "\x1b[1;6C"),
            (Key::Function(5), Mods::NONE, "\x1b[15~"),
        ] {
            assert_eq!(
                sent(key.clone(), mods),
                Ok(bytes.to_owned()),
                "{key:?} {mods:?}"
            );
        }
    }

    #[test]
    fn altgr_makes_text_and_the_keys_of_the_system_are_not_for_programs() {
        let at = || "@".to_owned();
        assert_eq!(
            sent(Key::Text(at()), CTRL | Mods::ALT),
            Err(Some(Typed::Text(at())))
        );
        assert_eq!(sent(Key::Text("q".into()), Mods::LOGO), Err(None));
        assert_eq!(sent(Key::CapsLock, Mods::NONE), Err(None));
        let shortcut = match cfg!(target_os = "macos") {
            true => Mods::LOGO | Mods::CMD,
            false => CTRL | Mods::SHIFT,
        };
        assert_eq!(sent(Key::Command('v'), shortcut), Err(Some(Typed::Paste)));
        let empty = match cfg!(target_os = "macos") {
            true => Mods::LOGO | Mods::CMD,
            false => CTRL | Mods::SHIFT,
        };
        let is_emptying = |mods| match typed(&KeyEvent {
            key: Key::Backspace,
            mods,
        }) {
            Some(Typed::Key(key)) => empties(&key),
            _ => false,
        };
        assert!(is_emptying(empty));
        assert!(!is_emptying(Mods::NONE) && !is_emptying(CTRL));
        assert_eq!(sent(Key::Command('c'), shortcut), Err(Some(Typed::Copy)));
    }
}
