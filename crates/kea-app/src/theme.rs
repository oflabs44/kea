//! The look of the app: the colours of a theme, and the fonts of the settings. Nothing else in the app names a colour.

use std::ops::Deref;

use kea_client::look::{CurrentLine, CursorStyle};
use kea_client::theme::Colours;
use kea_client::theme::ground::{Ground, Grounds};
use kea_client::{Look, Settings};
use kea_term::Colors;
use rune::{Family, TextStyle};

#[derive(Clone)]
pub struct Theme {
    /// As the person has them: the window compares them to see whether its look is another one.
    pub colours: Colours,
    pub grounds: Grounds,
    /// The one of [`Theme::grounds`] that the words and layers of this theme are for.
    pub ground: Ground,
    /// For Kea's own words, and for the name of what is active.
    pub font: TextStyle,
    pub strong: TextStyle,
    /// For the name of what one chose in a list.
    pub medium: TextStyle,
    /// For a second line below a name.
    pub small: TextStyle,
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

/// What programs hear of these colours when they ask their terminal.
pub fn look(colours: &Colours) -> Look {
    Look {
        text: colours.ink,
        background: colours.surface,
        cursor: colours.cursor,
        palette: colours.terminal,
        light: colours.is_light(),
    }
}

/// As in the design: a text of 13 has rows of 18.
const ROWS: f64 = 18.0 / 13.0;

/// The rows of a text of the UI in this size.
pub fn row_of(size: f32) -> f32 {
    row(f64::from(size), ROWS)
}

/// A font of the UI in another size, from the one that the person set.
pub fn sized(style: TextStyle, more: f32) -> TextStyle {
    let size = style.size + more;
    let new = TextStyle::new(size, style.weight).family(style.family);
    new.lh(row_of(size))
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
            let style = TextStyle::new(size as f32, weight).family(family);
            style.lh(row(size, ROWS))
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
        let grounds = colours.grounds();
        Theme {
            ground: grounds.content,
            grounds,
            colours,
            font,
            strong: ui(0.0, 600.0),
            medium: ui(0.0, 500.0),
            small: ui(-1.5, 400.0),
            question: ui(2.0, 600.0),
            key: ui(0.0, 600.0).family(code),
            mono: mono(settings.terminal.line_height),
            text: mono(settings.line_height),
            current_line: settings.current_line,
            block: settings.cursor.style,
        }
    }

    /// For what stands on this ground: its words, and its layers. What Kea draws there takes the theme from here.
    pub fn on(&self, ground: &Ground) -> Theme {
        let mut own = self.clone();
        own.ground = *ground;
        (own.colours.ink, own.colours.quiet) = (ground.ink, ground.quiet);
        own
    }

    pub fn terminal(&self) -> Colors {
        Colors::new(self.ink, self.surface, &self.colours.terminal)
    }
}
