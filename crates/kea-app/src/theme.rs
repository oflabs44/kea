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
    /// The styles of Kea's own words, from small to large: see [`size`]. This one is for all that is not below.
    pub font: TextStyle,
    pub strong: TextStyle,
    /// For what stands out from the words around it: the title of a pane or a card, and a button.
    pub medium: TextStyle,
    /// For what is quiet beside a text that one reads, such as a time in a thread.
    pub aside: TextStyle,
    /// For the name of a row that one goes to.
    pub name: TextStyle,
    /// For the name of a group of rows.
    pub group: TextStyle,
    /// For a field that one looks for something with.
    pub field: TextStyle,
    /// For what one asks a person, and who wrote a text.
    pub title: TextStyle,
    /// For what a whole page is about, such as a task.
    pub head: TextStyle,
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

/// The sizes of Kea's own words, in points more than the size of the person, which is 14 by default. There are no
/// others: `docs/design/README.md` says why.
pub mod size {
    /// Nothing is smaller: its letters are as high as those of the text of macOS.
    pub const BODY: f32 = 0.0;
    pub const NAME: f32 = 1.0;
    /// Also the text of a Markdown page.
    pub const TITLE: f32 = 2.0;
    /// The third heading of a Markdown page.
    pub const HEAD: f32 = 4.0;
    /// The second and the first heading of a Markdown page. The second is also what a page is about.
    pub const CHAPTER: f32 = 8.0;
    pub const PAGE: f32 = 15.0;
}

/// Code in a text, to the size of that text: so the small letters of both fonts are equally high.
pub const CODE: f32 = 0.93;

/// As in the design: a text of 13 has rows of 18.
const ROWS: f64 = 18.0 / 13.0;

/// The rows of a text of the UI in this size.
pub fn row_of(size: f32) -> f32 {
    row(f64::from(size), ROWS)
}

/// For words in a row of code, which can be too low for them.
pub fn in_row(style: TextStyle, height: f32) -> TextStyle {
    TextStyle {
        size: style.size.min(height * 0.7),
        ..style
    }
}

/// Every row begins on a whole point, so that lines stay sharp.
fn row(size: f64, line_height: f64) -> f32 {
    (size * line_height).floor() as f32
}

impl Theme {
    pub fn new(settings: &Settings, colours: Colours) -> Theme {
        let family = Family::intern(&settings.ui_font.family);
        let ui = |more: f32, weight| {
            let size = settings.ui_font.size + f64::from(more);
            let style = TextStyle::new(size as f32, weight).family(family);
            style.lh(row(size, ROWS))
        };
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
            font: ui(size::BODY, 400.0),
            strong: ui(size::BODY, 600.0),
            medium: ui(size::BODY, 500.0),
            aside: ui(size::NAME, 400.0),
            name: ui(size::NAME, 500.0),
            group: ui(size::NAME, 600.0),
            field: ui(size::TITLE, 400.0),
            title: ui(size::TITLE, 600.0),
            head: ui(size::CHAPTER, 600.0),
            key: ui(size::BODY, 600.0).family(code),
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
