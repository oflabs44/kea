//! Keys and pasted text, as the bytes that a program expects from its terminal now.

use std::ffi::c_void;
use std::fmt;
use std::ptr;
use std::str::FromStr;

use libghostty_vt_sys as ffi;

use crate::{Error, Screen, check};

/// A key that somebody presses, by its name: `enter`, `ctrl+c`, `shift+tab`, `a`, `?`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    code: ffi::Key::Type,
    modifiers: ffi::Mods,
    /// The character that it types without Ctrl and Alt.
    text: Option<char>,
}

/// A text to paste, with a space for each control character that is a key: U+0010 is Ctrl+P.
pub fn without_keys(text: &str) -> String {
    text.replace(
        |c: char| c.is_control() && !matches!(c, '\t' | '\n' | '\r'),
        " ",
    )
}

/// The keys that type no character, and their names. The first name of each is the one to show.
const NAMED: [(&str, ffi::Key::Type); 16] = [
    ("enter", ffi::Key::ENTER),
    ("tab", ffi::Key::TAB),
    ("escape", ffi::Key::ESCAPE),
    ("esc", ffi::Key::ESCAPE),
    ("backspace", ffi::Key::BACKSPACE),
    ("delete", ffi::Key::DELETE),
    ("insert", ffi::Key::INSERT),
    ("home", ffi::Key::HOME),
    ("end", ffi::Key::END),
    ("pageup", ffi::Key::PAGE_UP),
    ("pagedown", ffi::Key::PAGE_DOWN),
    ("up", ffi::Key::ARROW_UP),
    ("down", ffi::Key::ARROW_DOWN),
    ("left", ffi::Key::ARROW_LEFT),
    ("right", ffi::Key::ARROW_RIGHT),
    ("space", ffi::Key::SPACE),
];

impl FromStr for Key {
    type Err = ();

    fn from_str(name: &str) -> Result<Key, ()> {
        let mut modifiers = 0;
        let mut rest = name;
        // A `+` at the end is the key itself, as in `ctrl++`.
        while let Some((first, after)) = rest.split_once('+').filter(|(_, after)| !after.is_empty())
        {
            let modifier = match &*first.to_ascii_lowercase() {
                "ctrl" => ffi::MODS_CTRL,
                "alt" => ffi::MODS_ALT,
                "shift" => ffi::MODS_SHIFT,
                "super" => ffi::MODS_SUPER,
                _ => return Err(()),
            };
            if modifiers & modifier != 0 {
                return Err(());
            }
            modifiers |= modifier;
            rest = after;
        }
        let mut chars = rest.chars();
        if let (Some(character), None) = (chars.next(), chars.next()) {
            return Key::typing(character, modifiers);
        }
        let name = rest.to_ascii_lowercase();
        if let Some((_, code)) = NAMED.iter().find(|(known, _)| *known == name) {
            let text = (*code == ffi::Key::SPACE).then_some(' ');
            let code = *code;
            return Ok(Key {
                code,
                modifiers,
                text,
            });
        }
        let number = name.strip_prefix('f').filter(|n| !n.starts_with('0'));
        match number.and_then(|number| number.parse().ok()) {
            Some(number @ 1..=24) => Ok(Key {
                code: ffi::Key::F1 + number - 1,
                modifiers,
                text: None,
            }),
            _ => Err(()),
        }
    }
}

/// The name that it is read from.
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // "A" and "?" have the Shift in them.
        if let Some(text) = self.types().filter(|c| *c != ' ')
            && (self.modifiers == 0 || text.is_ascii_uppercase())
        {
            return write!(f, "{text}");
        }
        for (modifier, name) in [
            (ffi::MODS_CTRL, "ctrl+"),
            (ffi::MODS_ALT, "alt+"),
            (ffi::MODS_SHIFT, "shift+"),
            (ffi::MODS_SUPER, "super+"),
        ] {
            if self.modifiers & modifier != 0 {
                f.write_str(name)?;
            }
        }
        if let Some((name, _)) = NAMED.iter().find(|(_, code)| *code == self.code) {
            return f.write_str(name);
        }
        match self.text {
            Some(text) => write!(f, "{}", text.to_ascii_lowercase()),
            None => write!(f, "f{}", self.code - ffi::Key::F1 + 1),
        }
    }
}

impl Key {
    pub const ENTER: Key = Key {
        code: ffi::Key::ENTER,
        modifiers: 0,
        text: None,
    };

    pub const ESCAPE: Key = Key {
        code: ffi::Key::ESCAPE,
        ..Key::ENTER
    };
    pub const BACKSPACE: Key = Key {
        code: ffi::Key::BACKSPACE,
        ..Key::ENTER
    };

    /// The character that it types.
    pub fn types(&self) -> Option<char> {
        self.text.filter(|_| self.is_for_writing())
    }

    /// Whether a person presses it while writing: it types a character, or it is one such as Enter,
    /// without Ctrl, Alt, or Super. A window that takes such a key for itself takes it from every program.
    pub fn is_for_writing(&self) -> bool {
        let is_alone = self.modifiers & !ffi::MODS_SHIFT == 0;
        let is_function = (ffi::Key::F1..=ffi::Key::F1 + 23).contains(&self.code);
        let is_shifted = self.modifiers != 0 && self.text.is_none();
        is_alone && !is_function && !is_shifted
    }

    /// Ctrl+[ is Escape, Ctrl+I is Tab, and Ctrl+M is Enter: in the old bytes they are the same key.
    /// The library sends `ESC [ 91 ; 5 u` and the like even to a program that did not ask for it, as
    /// Ghostty does. Vim, for one, needs the Escape.
    fn old_name(&self) -> Option<Key> {
        if self.modifiers & !ffi::MODS_ALT != ffi::MODS_CTRL {
            return None;
        }
        let code = match self.text? {
            '[' => ffi::Key::ESCAPE,
            'i' => ffi::Key::TAB,
            'm' => ffi::Key::ENTER,
            _ => return None,
        };
        Some(Key {
            code,
            modifiers: self.modifiers & !ffi::MODS_CTRL,
            text: None,
        })
    }

    fn typing(character: char, mut modifiers: ffi::Mods) -> Result<Key, ()> {
        if character.is_control() {
            return Err(());
        }
        // Many write `Ctrl+C` and mean no Shift.
        let is_ctrl = modifiers & (ffi::MODS_CTRL | ffi::MODS_SHIFT) == ffi::MODS_CTRL;
        let character = match is_ctrl {
            true => character.to_ascii_lowercase(),
            false => character,
        };
        let mut text = character;
        if character.is_ascii_uppercase() {
            modifiers |= ffi::MODS_SHIFT;
        } else if modifiers & ffi::MODS_SHIFT != 0 {
            // For others, nobody knows the keyboard: is Shift+2 `@` or `"`?
            text = character.to_ascii_uppercase();
        }
        let from = |first: u8, code: ffi::Key::Type, c: char| code + (c as u8 - first) as i32;
        let code = match character.to_ascii_lowercase() {
            c @ 'a'..='z' => from(b'a', ffi::Key::A, c),
            c @ '0'..='9' => from(b'0', ffi::Key::DIGIT_0, c),
            ' ' => ffi::Key::SPACE,
            _ => ffi::Key::UNIDENTIFIED,
        };
        let text = Some(text);
        Ok(Key {
            code,
            modifiers,
            text,
        })
    }
}

impl Screen {
    /// What a program gets when somebody presses these keys, one after the other.
    pub fn press(&self, keys: &[Key]) -> Result<Vec<u8>, Error> {
        let mut encoder = ptr::null_mut();
        // SAFETY: The pointer to write to is valid. The encoder is freed below, once.
        check("ghostty_key_encoder_new", unsafe {
            ffi::ghostty_key_encoder_new(ptr::null(), &raw mut encoder)
        })?;
        let mut out = Vec::new();
        // SAFETY: Both handles are valid.
        let set = unsafe { ffi::ghostty_key_encoder_set_from_terminal(encoder, self.terminal.0) };
        let pressed = check("ghostty_key_encoder_set_from_terminal", set).and_then(|()| {
            // `alt` here is the word of a command, never the Option key of a Mac. Without this, the
            // library on macOS takes it for the key that types special characters, and `alt+x`
            // loses its escape.
            let alt = ffi::OptionAsAlt::TRUE;
            // SAFETY: The encoder is valid, and the value is of the type that this option takes
            // and lives for the call.
            check("ghostty_key_encoder_set", unsafe {
                ffi::ghostty_key_encoder_set(
                    encoder,
                    ffi::KeyEncoderOption::MACOS_OPTION_AS_ALT,
                    (&raw const alt).cast(),
                )
            })?;
            let asks_for_nothing = self.asks_for_no_keyboard()?;
            for key in keys {
                let old = key.old_name().filter(|_| asks_for_nothing);
                let key = old.as_ref().unwrap_or(key);
                // Only programs that ask for it hear of the release.
                for action in [ffi::KeyAction::PRESS, ffi::KeyAction::RELEASE] {
                    out.extend(encode(encoder, key, action)?);
                }
            }
            Ok(())
        });
        // SAFETY: It is valid, and nothing uses it after this.
        unsafe { ffi::ghostty_key_encoder_free(encoder) };
        pressed.map(|()| out)
    }

    /// The program has not asked for a protocol that tells more of a key than the old bytes: that of
    /// Kitty, `modifyOtherKeys`, or that of Windows (mode 9001).
    fn asks_for_no_keyboard(&self) -> Result<bool, Error> {
        use ffi::TerminalData as Data;
        // SAFETY: KITTY_KEYBOARD_FLAGS is a `uint8_t`, and MODIFY_OTHER_KEYS_STATE_2 a `bool`.
        let (kitty, others) = unsafe {
            (
                self.terminal.get::<u8>(Data::KITTY_KEYBOARD_FLAGS)?,
                self.terminal.get::<bool>(Data::MODIFY_OTHER_KEYS_STATE_2)?,
            )
        };
        Ok(kitty == 0 && !others && !self.mode(9001)?)
    }

    /// Whether a mode of the DEC kind (`ESC [ ? … h`) is on.
    pub(crate) fn mode(&self, mode: ffi::Mode) -> Result<bool, Error> {
        let mut mode = ffi::TerminalModeConfig { mode, value: false };
        // SAFETY: MODE reads and writes a `GhosttyTerminalModeConfig` whose `mode` is set.
        check("ghostty_terminal_get", unsafe {
            let to = (&raw mut mode).cast::<c_void>();
            ffi::ghostty_terminal_get(self.terminal.0, ffi::TerminalData::MODE, to)
        })?;
        Ok(mode.value)
    }

    /// What a program gets when somebody pastes this text. Control characters become spaces, but for
    /// the tab, and the end of a line is Enter for a program that does not know of pastes.
    pub fn paste(&self, text: &str) -> Result<Vec<u8>, Error> {
        let brackets = self.mode(2004)?;
        // The library lets some control characters through.
        let mut text = without_keys(text).into_bytes();
        // The brackets take 12 bytes, and nothing else gets longer.
        let mut out = vec![0; text.len() + 32];
        let mut len = 0;
        // SAFETY: Both buffers have the lengths that are said.
        check("ghostty_paste_encode", unsafe {
            ffi::ghostty_paste_encode(
                text.as_mut_ptr().cast(),
                text.len(),
                brackets,
                out.as_mut_ptr(),
                out.len(),
                &raw mut len,
            )
        })?;
        out.truncate(len);
        Ok(out)
    }
}

fn encode(
    encoder: ffi::KeyEncoder,
    key: &Key,
    action: ffi::KeyAction::Type,
) -> Result<Vec<u8>, Error> {
    let text = key.text.map(String::from).unwrap_or_default();
    let plain = key.text.map_or(0, |c| c.to_ascii_lowercase().into());
    let shift = match key.text {
        Some(_) => key.modifiers & ffi::MODS_SHIFT,
        None => 0,
    };
    let (mut event, mut out, mut len) = (ptr::null_mut(), [0; 128], 0);
    // SAFETY: The event is made and freed here, `text` lives longer, and the buffer has its length.
    unsafe {
        let made = ffi::ghostty_key_event_new(ptr::null(), &raw mut event);
        check("ghostty_key_event_new", made)?;
        let text = ffi::String {
            ptr: text.as_ptr(),
            len: text.len(),
        };
        let set = [
            ffi::ghostty_key_event_set_action(event, action),
            ffi::ghostty_key_event_set_key(event, key.code),
            ffi::ghostty_key_event_set_mods(event, key.modifiers),
            ffi::ghostty_key_event_set_consumed_mods(event, shift),
            ffi::ghostty_key_event_set_utf8(event, text),
            ffi::ghostty_key_event_set_unshifted_codepoint(event, plain),
            ffi::ghostty_key_encoder_encode(
                encoder,
                event,
                out.as_mut_ptr(),
                out.len(),
                &raw mut len,
            ),
        ];
        ffi::ghostty_key_event_free(event);
        set.into_iter()
            .try_for_each(|code| check("ghostty_key_encoder_encode", code))?;
    }
    Ok(out[..len].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(modes: &str, keys: &str) -> String {
        let mut screen = Screen::new(80, 24).unwrap();
        screen.write(modes.as_bytes());
        let keys = keys.split(' ').map(|key| key.parse().expect(key));
        let bytes = screen.press(&keys.collect::<Vec<Key>>()).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn a_key_has_a_name_that_gives_the_same_key() {
        for name in [
            "a",
            "A",
            "?",
            "ä",
            "+",
            "space",
            "enter",
            "escape",
            "ctrl+c",
            "ctrl++",
            "alt+shift+a",
            "ctrl+shift+a",
            "shift+tab",
            "shift+space",
            "shift+2",
            "ctrl+alt+f12",
            "super+right",
        ] {
            let key: Key = name.parse().unwrap();
            assert_eq!(key.to_string(), name);
        }
    }

    #[test]
    fn keys_are_what_a_program_gets_from_a_keyboard() {
        for (keys, bytes) in [
            ("enter tab escape esc backspace space", "\r\t\x1b\x1b\x7f "),
            ("a A shift+a ? ä + 5", "aAA?ä+5"),
            (
                "ctrl+c CTRL+D ctrl+a alt+x ctrl+space",
                "\x03\x04\x01\x1bx\0",
            ),
            (
                "up down right left home end",
                "\x1b[A\x1b[B\x1b[C\x1b[D\x1b[H\x1b[F",
            ),
            (
                "delete insert pageup pagedown",
                "\x1b[3~\x1b[2~\x1b[5~\x1b[6~",
            ),
            (
                "shift+tab ctrl+right f1 f12",
                "\x1b[Z\x1b[1;5C\x1bOP\x1b[24~",
            ),
        ] {
            assert_eq!(pressed("", keys), bytes, "{keys}");
        }
    }

    #[test]
    fn a_program_that_asks_for_nothing_gets_escape_tab_and_enter_from_ctrl() {
        assert_eq!(pressed("", "ctrl+[ ctrl+i ctrl+m ctrl+h"), "\x1b\t\r\x08");
        assert_eq!(pressed("", "ctrl+alt+["), "\x1b\x1b");
        assert_eq!(pressed("\x1b[>1u", "ctrl+["), "\x1b[91;5u");
    }

    #[test]
    fn keys_follow_the_modes_of_the_program() {
        assert_eq!(pressed("\x1b[?1h", "up"), "\x1bOA");
        // The Kitty keyboard, and with the releases.
        assert_eq!(
            pressed("\x1b[>1u", "ctrl+c escape a"),
            "\x1b[99;5u\x1b[27ua"
        );
        let both = pressed("\x1b[>3u", "ctrl+c");
        assert_eq!(both, "\x1b[99;5u\x1b[99;5:3u");
        assert_eq!(pressed("\x1b[>4;2m", "ctrl+i"), "\x1b[27;5;105~");
    }

    #[test]
    fn a_paste_has_brackets_only_when_the_program_wants_them() {
        let mut screen = Screen::new(80, 24).unwrap();
        let text = "a\nb \x1b[201~";
        assert_eq!(screen.paste(text).unwrap(), b"a\rb  [201~");
        screen.write(b"\x1b[?2004h");
        assert_eq!(
            screen.paste(text).unwrap(),
            b"\x1b[200~a\nb  [201~\x1b[201~"
        );
        assert_eq!(screen.paste("").unwrap(), b"\x1b[200~\x1b[201~");
    }

    #[test]
    fn no_control_character_in_a_paste_presses_a_key() {
        for (modes, begin, end) in [("", "", ""), ("\x1b[?2004h", "\x1b[200~", "\x1b[201~")] {
            let mut screen = Screen::new(80, 24).unwrap();
            screen.write(modes.as_bytes());
            for c in ('\0'..='\u{9f}').filter(|c| c.is_control()) {
                let left = match c {
                    '\t' | '\r' => c,
                    '\n' if modes.is_empty() => '\r',
                    '\n' => c,
                    _ => ' ',
                };
                let pasted = screen.paste(&format!("a{c}b")).unwrap();
                let wanted = format!("{begin}a{left}b{end}");
                assert_eq!(String::from_utf8(pasted).unwrap(), wanted, "{c:?}");
            }
        }
    }

    #[test]
    fn what_is_no_key_is_refused() {
        for name in [
            "",
            "+a",
            "ctrl+",
            "ctrl+ctrl+a",
            "C-c",
            "hyper+a",
            "f0",
            "f25",
            "f01",
            "ab",
            "\n",
        ] {
            assert_eq!(name.parse::<Key>(), Err(()), "{name:?}");
        }
        assert!("ctrl++".parse::<Key>().is_ok() && "+".parse::<Key>().is_ok());
    }
}
