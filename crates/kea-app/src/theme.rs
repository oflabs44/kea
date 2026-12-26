//! The look of the app: the colours of a theme, and the fonts of the settings. Nothing else in the app names a colour.

use std::ops::Deref;

use kea_client::Settings;
use kea_client::look::{CurrentLine, CursorStyle};
use kea_client::theme::Colours;
use kea_term::Colors;
use rune::{Family, TextStyle};

pub struct Theme {
    pub colours: Colours,
    /// For Kea's own words, and for the name of what is active.
    pub font: TextStyle,
    pub strong: TextStyle,
    /// For the name of what one chose in a list.
    pub medium: TextStyle,
    /// For what one asks a person, larger than the rest.
    pub question: TextStyle,
    /// For the name of a key.
    pub key: TextStyle,
    /// For terminals.
    pub mono: TextStyle,
    /// For editors: the same with other room between the rows.
    pub text: TextStyle,
    pub current_line: CurrentLine,
    pub block: CursorStyle,
}

impl Deref for Theme {
    type Target = Colours;

    fn deref(&self) -> &Colours {
        &self.colours
    }
}

/// The fonts of the design come with the app (see `NOTICE.md`).
pub const FONTS: &[&[u8]] = &[
    include_bytes!("../fonts/InstrumentSans.ttf"),
    include_bytes!("../fonts/JetBrainsMono.ttf"),
    include_bytes!("../fonts/JetBrainsMono-Italic.ttf"),
];

/// After the font of the person. The first one comes with the app. The others have the icons that prompts use, where
/// one is installed.
const MONO: &str = "JetBrains Mono, JetBrainsMono Nerd Font Mono, JetBrainsMono NFM, \
    JetBrainsMono Nerd Font, JetBrainsMono NF, Symbols Nerd Font Mono";

#[cfg(test)]
impl Default for Theme {
    fn default() -> Theme {
        Theme::new(&Settings::default(), Colours::of_kea())
    }
}

/// Every row begins on a whole point, so that lines stay sharp.
fn row(size: f64, line_height: f64) -> f32 {
    (size * line_height).floor() as f32
}

impl Theme {
    pub fn new(settings: &Settings, colours: Colours) -> Theme {
        let family = Family::intern(&settings.ui_font.family);
        let ui = |more, weight| {
            let size = settings.ui_font.size + more;
            // As in the design: 13 has rows of 18.
            let style = TextStyle::new(size as f32, weight).family(family);
            style.lh(row(size, 18.0 / 13.0))
        };
        let font = ui(0.0, 400.0);
        // The ligatures of the font that comes with the app are as wide as their characters, so each stays in its
        // cells.
        let code = Family::intern(&format!("{}, {MONO}", settings.font.family));
        let mono = |line_height| {
            let size = settings.font.size;
            let style = TextStyle::new(size as f32, settings.font.weight as f32).family(code);
            style.lh(row(size, line_height))
        };
        Theme {
            colours,
            font,
            strong: ui(0.0, 600.0),
            medium: ui(0.0, 500.0),
            question: ui(2.0, 600.0),
            key: ui(0.0, 600.0).family(code),
            mono: mono(settings.terminal.line_height),
            text: mono(settings.line_height),
            current_line: settings.current_line,
            block: settings.cursor.style,
        }
    }

    /// The colours of a terminal. After the first 16 come the cube and the greys that every
    /// terminal has.
    pub fn terminal(&self) -> Colors {
        let level = |n: usize| if n == 0 { 0 } else { 55 + n as u8 * 40 };
        let palette = std::array::from_fn(|n| match n {
            0..16 => self.colours.terminal[n],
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
