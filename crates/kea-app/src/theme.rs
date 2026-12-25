//! The look of the app: a colour for each role. Nothing else in the app names a colour.

use kea_term::{Colors, Rgb};
use rune::{Family, TextStyle};

pub struct Theme {
    /// Behind everything.
    pub surface: Rgb,
    /// Behind what one chose, or is about to press.
    pub selected: Rgb,
    /// The lines between the parts.
    pub line: Rgb,
    /// Under what floats over the window.
    pub shadow: Rgb,
    pub ink: Rgb,
    /// Text that is not important now.
    pub quiet: Rgb,
    /// The line around the active pane, and the keys in the hints.
    pub active: Rgb,
    /// What an agent does. Nothing else of Kea has the first of them.
    pub needs_you: Rgb,
    pub done: Rgb,
    pub failed: Rgb,
    /// A cursor whose colour the program did not set.
    pub cursor: Rgb,
    /// The 16 colours that programs name: black, red, green, yellow, blue, magenta, cyan, white, and
    /// the same brighter.
    pub ansi: [Rgb; 16],
    pub code: Code,
    /// For Kea's own words, and for the name of what is active.
    pub font: TextStyle,
    pub strong: TextStyle,
    /// For the name of what one chose in a list.
    pub medium: TextStyle,
    /// For terminals.
    pub mono: TextStyle,
    /// For editors: the same with more room between the rows.
    pub text: TextStyle,
}

/// The colours of code that are not of the window. Its other ones are made from those of the window
/// (`editor/look.rs`).
pub struct Code {
    pub keyword: Rgb,
    pub function: Rgb,
    pub kind: Rgb,
    pub string: Rgb,
    pub constant: Rgb,
}

/// The corners: of a card (the panel, the hints, a float in a pane), and of a row or a small control inside something.
/// Only a dot and the scroll bar are round all the way.
pub const ROUND: f32 = 10.0;
pub const ROUND_ROW: f32 = 6.0;

/// The one shadow, for what lies over the whole window: its distance down, its blur, and how dark it is. Quiet on
/// purpose; the border carries the edge.
pub const SHADOW: (f32, f32, f32) = (4.0, 16.0, 0.18);

/// The fonts of the design come with the app (see `NOTICE.md`).
pub const FONTS: &[&[u8]] = &[
    include_bytes!("../fonts/InstrumentSans.ttf"),
    include_bytes!("../fonts/JetBrainsMono.ttf"),
    include_bytes!("../fonts/JetBrainsMono-Italic.ttf"),
];

/// The first one comes with the app. The others have the icons that prompts use, where one is installed.
const MONO: &str = "JetBrains Mono, JetBrainsMono Nerd Font Mono, JetBrainsMono NFM, \
    JetBrainsMono Nerd Font, JetBrainsMono NF, Symbols Nerd Font Mono";

const fn hex(color: u32) -> Rgb {
    let [_, r, g, b] = color.to_be_bytes();
    [r, g, b]
}

/// "Kea dark" of the design (`docs/design/app.css`). It has no blue and no magenta, and only one of
/// each other colour, so the rest of the 16 is made to go with them.
impl Default for Theme {
    fn default() -> Theme {
        let font = TextStyle {
            line_height: 18.0,
            ..TextStyle::new(13.0, 400.0).family(Family::Named("Instrument Sans"))
        };
        // Its ligatures are as wide as their characters, so each stays in its cells.
        let mono = |line_height| TextStyle {
            line_height,
            ..TextStyle::new(13.0, 400.0).family(Family::Named(MONO))
        };
        Theme {
            surface: hex(0x1b1f18),
            selected: hex(0x33392c),
            line: hex(0x393e33),
            shadow: hex(0x000000),
            ink: hex(0xe8e9e0),
            quiet: hex(0x9ca193),
            active: hex(0xa1b473),
            needs_you: hex(0xfd9149),
            done: hex(0x9cc685),
            failed: hex(0xf47b74),
            cursor: hex(0xe8e9e0),
            ansi: [
                0x33392c, 0xf47b74, 0x9cc685, 0xd6c480, 0x7fafe2, 0xcf9ed1, 0x7cced2, 0xd1d2c9,
                0x72776a, 0xff9e96, 0xb5e09e, 0xead793, 0x9dc9f7, 0xe6b9e8, 0x9de3e6, 0xf5f6f0,
            ]
            .map(hex),
            // The design has no colour for numbers and other fixed values. It is the magenta of above.
            code: Code {
                keyword: hex(0xd6c480),
                function: hex(0x7cced2),
                kind: hex(0x98be84),
                string: hex(0x98be84),
                constant: hex(0xcf9ed1),
            },
            font,
            strong: TextStyle {
                weight: 600.0,
                ..font
            },
            medium: TextStyle {
                weight: 500.0,
                ..font
            },
            mono: mono(20.0),
            text: mono(21.0),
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
            text: self.ink,
            background: self.surface,
            palette,
        }
    }
}
