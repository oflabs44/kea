//! The look of the app: a colour for each role. Nothing else in the app names a colour.

use kea_term::{Colors, Rgb};
use rune::{Family, TextStyle};

pub struct Theme {
    pub text: Rgb,
    pub background: Rgb,
    /// What Kea itself says, such as that the connection is gone.
    pub notice_text: Rgb,
    pub notice_background: Rgb,
    /// A cursor whose colour the program did not set.
    pub cursor: Rgb,
    /// The 16 colours that programs name: black, red, green, yellow, blue, magenta, cyan, white, and
    /// the same brighter.
    pub ansi: [Rgb; 16],
    pub font: TextStyle,
    /// The room around the terminal, in points.
    pub margin: f32,
}

/// JetBrains Mono where it is installed, first the ones with the icons that prompts use. Else the
/// one of the system: SF Mono or Menlo on a Mac.
const MONO: &str = "JetBrainsMono NFM, JetBrainsMono Nerd Font Mono, JetBrainsMono NF, \
    JetBrainsMono Nerd Font, JetBrains Mono, ui-monospace";

const fn hex(color: u32) -> Rgb {
    let [_, r, g, b] = color.to_be_bytes();
    [r, g, b]
}

impl Default for Theme {
    fn default() -> Theme {
        Theme {
            text: hex(0xd6d9de),
            background: hex(0x15171b),
            notice_text: hex(0xf0d9a8),
            notice_background: hex(0x2b2720),
            cursor: hex(0xd6d9de),
            ansi: [
                0x2c3038, 0xe0707a, 0x8dbd7c, 0xdcb168, 0x78a5e4, 0xbd8ad2, 0x6cbaba, 0xc6cad1,
                0x6b727e, 0xee929a, 0xa8d298, 0xeac888, 0x9bbff2, 0xd1a5e3, 0x8ed1d1, 0xf3f4f6,
            ]
            .map(hex),
            font: TextStyle {
                line_height: 19.0,
                ..TextStyle::new(14.0, 400.0).family(Family::Named(MONO))
            },
            margin: 8.0,
        }
    }
}

impl Theme {
    /// The colours of a terminal. After the first 16 come the cube and the greys that every
    /// terminal has.
    pub fn terminal(&self) -> Colors {
        let level = |n: usize| if n == 0 { 0 } else { 55 + n as u8 * 40 };
        let palette = std::array::from_fn(|n| match n {
            0..16 => self.ansi[n],
            16..232 => [(n - 16) / 36, (n - 16) / 6 % 6, (n - 16) % 6].map(level),
            _ => [8 + 10 * (n - 232) as u8; 3],
        });
        Colors {
            text: self.text,
            background: self.background,
            palette,
        }
    }
}
