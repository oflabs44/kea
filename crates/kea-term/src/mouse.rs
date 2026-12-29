//! The mouse, as the bytes that a program expects from its terminal now. Only the app uses it.
//!
//! The library knows the modes and the forms. How it is called is adapted from Kea v1 (`src/vt.rs`, see `NOTICE.md`).

use std::ptr;

use libghostty_vt_sys as ffi;

use crate::{Error, Screen, check};

/// Each way of the wheel is a button too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// Also one step of the wheel, which has no release.
    Press(MouseButton),
    Release(MouseButton),
    /// With the button that is down.
    Move(Option<MouseButton>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseEvent {
    pub action: MouseAction,
    /// How many cells it is from the left and from the top of the screen. Outside, it is at the edge.
    pub at: (f32, f32),
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl Screen {
    /// What the program gets of these. Nothing of what it did not ask for.
    pub fn mouse(&self, events: &[MouseEvent]) -> Result<Vec<u8>, Error> {
        let (mut encoder, mut event) = (ptr::null_mut(), ptr::null_mut());
        // SAFETY: The pointers to write to are valid. Both are freed below, once, and NULL is allowed there.
        let made = unsafe {
            check(
                "ghostty_mouse_encoder_new",
                ffi::ghostty_mouse_encoder_new(ptr::null(), &raw mut encoder),
            )
            .and_then(|()| {
                let made = ffi::ghostty_mouse_event_new(ptr::null(), &raw mut event);
                check("ghostty_mouse_event_new", made)
            })
        };
        let out = made.and_then(|()| self.report(encoder, event, events));
        // SAFETY: Nothing uses them after this.
        unsafe {
            ffi::ghostty_mouse_event_free(event);
            ffi::ghostty_mouse_encoder_free(encoder);
        }
        out
    }

    fn report(
        &self,
        encoder: ffi::MouseEncoder,
        event: ffi::MouseEvent,
        events: &[MouseEvent],
    ) -> Result<Vec<u8>, Error> {
        let (cols, rows) = self.size()?;
        // SAFETY: Both are a `uint32_t`.
        let (width, height) = unsafe {
            (
                self.terminal.get::<u32>(ffi::TerminalData::WIDTH_PX)?,
                self.terminal.get::<u32>(ffi::TerminalData::HEIGHT_PX)?,
            )
        };
        // The library counts in pixels. Without a size in pixels, a cell is one.
        let cell_width = (width / u32::from(cols).max(1)).max(1);
        let cell_height = (height / u32::from(rows).max(1)).max(1);
        let size = ffi::MouseEncoderSize {
            size: size_of::<ffi::MouseEncoderSize>(),
            screen_width: cell_width * u32::from(cols),
            screen_height: cell_height * u32::from(rows),
            cell_width,
            cell_height,
            ..Default::default()
        };
        // SAFETY: All handles are valid, and SIZE takes a `GhosttyMouseEncoderSize`, which lives for the call.
        unsafe {
            let set = ffi::ghostty_mouse_encoder_set_from_terminal(encoder, self.terminal.0);
            check("ghostty_mouse_encoder_set_from_terminal", set)?;
            let option = ffi::MouseEncoderOption::SIZE;
            let set = ffi::ghostty_mouse_encoder_set(encoder, option, (&raw const size).cast());
            check("ghostty_mouse_encoder_set", set)?;
        }
        // In the last cell, and not at its end.
        let within = |at: f32, count: u16| at.clamp(0.0, (f32::from(count) - 0.01).max(0.0));
        let mut out = Vec::new();
        for of in events {
            let (action, button) = match of.action {
                MouseAction::Press(button) => (ffi::MouseAction::PRESS, Some(button)),
                MouseAction::Release(button) => (ffi::MouseAction::RELEASE, Some(button)),
                MouseAction::Move(button) => (ffi::MouseAction::MOTION, button),
            };
            let held = [
                (of.shift, ffi::MODS_SHIFT),
                (of.ctrl, ffi::MODS_CTRL),
                (of.alt, ffi::MODS_ALT),
            ];
            let mods = (held.iter()).fold(0, |all, (is_held, one)| match is_held {
                true => all | one,
                false => all,
            });
            let position = ffi::MousePosition {
                x: within(of.at.0, cols) * cell_width as f32,
                y: within(of.at.1, rows) * cell_height as f32,
            };
            let (mut bytes, mut len) = ([0; 128], 0);
            // SAFETY: Both handles are valid, and the buffer has its length.
            unsafe {
                let set = [
                    ffi::ghostty_mouse_event_set_action(event, action),
                    match button {
                        Some(button) => ffi::ghostty_mouse_event_set_button(event, code(button)),
                        None => ffi::ghostty_mouse_event_clear_button(event),
                    },
                    ffi::ghostty_mouse_event_set_mods(event, mods),
                    ffi::ghostty_mouse_event_set_position(event, position),
                    ffi::ghostty_mouse_encoder_encode(
                        encoder,
                        event,
                        bytes.as_mut_ptr().cast(),
                        bytes.len(),
                        &raw mut len,
                    ),
                ];
                for result in set {
                    check("ghostty_mouse_encoder_encode", result)?;
                }
            }
            out.extend(&bytes[..len]);
        }
        Ok(out)
    }
}

fn code(button: MouseButton) -> ffi::MouseButton::Type {
    match button {
        MouseButton::Left => ffi::MouseButton::LEFT,
        MouseButton::Middle => ffi::MouseButton::MIDDLE,
        MouseButton::Right => ffi::MouseButton::RIGHT,
        MouseButton::Back => ffi::MouseButton::EIGHT,
        MouseButton::Forward => ffi::MouseButton::NINE,
        MouseButton::WheelUp => ffi::MouseButton::FOUR,
        MouseButton::WheelDown => ffi::MouseButton::FIVE,
        MouseButton::WheelLeft => ffi::MouseButton::SIX,
        MouseButton::WheelRight => ffi::MouseButton::SEVEN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Has, Images};

    /// A press, a drag, a release, a movement without a button, and the wheel, in the third column of the second row.
    const ALL: [MouseAction; 5] = [
        MouseAction::Press(MouseButton::Left),
        MouseAction::Move(Some(MouseButton::Left)),
        MouseAction::Release(MouseButton::Left),
        MouseAction::Move(None),
        MouseAction::Press(MouseButton::WheelUp),
    ];

    fn event(action: MouseAction, at: (f32, f32)) -> MouseEvent {
        MouseEvent {
            action,
            at,
            shift: false,
            ctrl: false,
            alt: false,
        }
    }

    fn gets(modes: &str) -> [String; 5] {
        let mut screen = Screen::new(300, 10).unwrap();
        screen.write(modes.as_bytes());
        ALL.map(|action| {
            let bytes = screen.mouse(&[event(action, (2.5, 1.5))]).unwrap();
            String::from_utf8(bytes).unwrap()
        })
    }

    /// The bytes are those of the xterm documentation of control sequences, "Mouse Tracking".
    #[test]
    fn a_program_gets_what_it_asked_for_in_its_form() {
        let none = "";
        assert_eq!(gets(""), [none; 5]);
        assert_eq!(gets("\x1b[?9h"), ["\x1b[M #\"", none, none, none, none]);
        let old = ["\x1b[M #\"", none, "\x1b[M##\"", none, "\x1b[M`#\""];
        assert_eq!(gets("\x1b[?1000h"), old);
        let all = [
            "\x1b[<0;3;2M",
            "\x1b[<32;3;2M",
            "\x1b[<0;3;2m",
            "\x1b[<35;3;2M",
            "\x1b[<64;3;2M",
        ];
        let [press, drag, release, _, wheel] = all;
        let sgr = |mode| gets(&format!("\x1b[?{mode}h\x1b[?1006h"));
        assert_eq!(sgr(1000), [press, none, release, none, wheel]);
        assert_eq!(sgr(1002), [press, drag, release, none, wheel]);
        assert_eq!(sgr(1003), all);
        let numbers = ["\x1b[32;3;2M", none, "\x1b[35;3;2M", none, "\x1b[96;3;2M"];
        assert_eq!(gets("\x1b[?1000h\x1b[?1015h"), numbers);
        assert_eq!(gets("\x1b[?1003h\x1b[?1003l"), [none; 5]);
    }

    #[test]
    fn the_cell_the_keys_and_the_edges() {
        let mut screen = Screen::new(300, 10).unwrap();
        screen.write(b"\x1b[?1002h\x1b[?1005h");
        let press = MouseAction::Press(MouseButton::Right);
        let says = |screen: &Screen, event| String::from_utf8(screen.mouse(&[event]).unwrap());
        // Column 201 as one character.
        let far = says(&screen, event(press, (200.0, 0.0))).unwrap();
        assert_eq!(far, "\x1b[M\"\u{e9}!");
        // The old form has no room for it.
        screen.write(b"\x1b[?1005l");
        assert_eq!(says(&screen, event(press, (250.0, 0.0))).unwrap(), "");
        // With cells that have pixels.
        screen.resize(80, 24, (9, 21)).unwrap();
        screen.write(b"\x1b[?1006h");
        let mut with = event(MouseAction::Press(MouseButton::WheelDown), (79.9, 23.9));
        (with.ctrl, with.alt) = (true, true);
        assert_eq!(says(&screen, with).unwrap(), "\x1b[<89;80;24M");
        let release = MouseAction::Release(MouseButton::Left);
        let outside = says(&screen, event(release, (-5.0, 90.0))).unwrap();
        assert_eq!(outside, "\x1b[<0;1;24m");
    }

    /// Many programs ask for each form, and the best one last. A window that comes later gets a picture.
    #[test]
    fn a_picture_keeps_the_form() {
        let asks = "\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1015h\x1b[?1006h";
        let mut screen = Screen::new(300, 10).unwrap();
        screen.write(asks.as_bytes());
        let mut picture = Vec::new();
        assert!((screen.picture(Has::All, Images::None, usize::MAX, &mut picture)).unwrap());
        assert_eq!(gets(&String::from_utf8(picture).unwrap()), gets(asks));
    }
}
