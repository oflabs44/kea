//! How the window looks and moves, as the person wants it: the parts of the settings, what each one can be, and how
//! one is changed in the file.
//!
//! The names, ranges, and defaults are from Kea v1 (`settings.example.toml` and `src/settings.rs`, see `NOTICE.md`).

use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use toml::Spanned;
use toml::de::DeTable;

use crate::Settings;
use crate::settings::check_name;

/// What marks the line with the cursor in an editor, when Neovim's `cursorline` is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CurrentLine {
    None,
    /// Its number.
    Gutter,
    /// The band from one edge to the other.
    Line,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReduceMotion {
    /// As the system says.
    System,
    On,
    Off,
}

/// How a cursor that is a block is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorStyle {
    Solid,
    Outline,
    Soft,
    Underline,
}

/// Of code and terminals.
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Font {
    /// One name, or several with commas between them. The first one that is installed counts.
    pub family: String,
    pub size: f64,
    pub weight: f64,
}

/// Of Kea's own words.
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiFont {
    pub family: String,
    pub size: f64,
}

#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Terminal {
    pub line_height: f64,
}

#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cursor {
    pub style: CursorStyle,
    pub blink: bool,
}

/// A part of the window that can be hidden.
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bar {
    pub show: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scroll {
    pub sensitivity: f64,
}

/// The live link of Claude Code, which the server has.
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Claude {
    pub link: bool,
}

impl Default for Claude {
    fn default() -> Claude {
        Claude { link: true }
    }
}

impl Default for Font {
    fn default() -> Font {
        Font {
            family: "JetBrains Mono".to_owned(),
            size: 14.0,
            weight: 400.0,
        }
    }
}

impl Default for UiFont {
    fn default() -> UiFont {
        UiFont {
            family: "Instrument Sans".to_owned(),
            size: 12.5,
        }
    }
}

impl Default for Terminal {
    fn default() -> Terminal {
        Terminal { line_height: 1.4 }
    }
}

impl Default for Cursor {
    fn default() -> Cursor {
        Cursor {
            style: CursorStyle::Solid,
            blink: false,
        }
    }
}

impl Default for Bar {
    fn default() -> Bar {
        Bar { show: true }
    }
}

impl Default for Scroll {
    fn default() -> Scroll {
        Scroll { sensitivity: 1.0 }
    }
}

/// One setting, for a list and for a change.
pub struct Setting {
    /// With a dot between the table and the key.
    pub name: &'static str,
    pub says: &'static str,
    pub takes: Takes,
}

/// What a setting can be.
pub enum Takes {
    /// From the first number to the second.
    Number(f64, f64),
    Switch,
    One(&'static [&'static str]),
    Fonts,
    Theme,
}

const fn setting(name: &'static str, takes: Takes, says: &'static str) -> Setting {
    Setting { name, says, takes }
}

/// Every setting, but the machines and the variables.
pub const ALL: &[Setting] = &[
    setting(
        "theme",
        Takes::Theme,
        "The colours of the whole window, with the code and the terminals",
    ),
    setting(
        "line_height",
        Takes::Number(1.0, 3.0),
        "A row of an editor, as so many times the size of its font",
    ),
    setting(
        "current_line",
        Takes::One(&["none", "gutter", "line", "all"]),
        "What marks the line with the cursor in an editor: its number, the band, or both",
    ),
    setting(
        "reduce_motion",
        Takes::One(&["system", "on", "off"]),
        "Less motion: a notch of the wheel does not slide the text",
    ),
    setting(
        "font.family",
        Takes::Fonts,
        "The font of code and terminals",
    ),
    setting("font.size", Takes::Number(6.0, 72.0), "Its size in points"),
    setting(
        "font.weight",
        Takes::Number(100.0, 900.0),
        "How strong it is",
    ),
    setting(
        "ui_font.family",
        Takes::Fonts,
        "The font of the sidebar, the titles, and the status bar",
    ),
    setting(
        "ui_font.size",
        // The rows of the sidebar and the bars have a fixed height.
        Takes::Number(6.0, 18.0),
        "Its size in points",
    ),
    setting(
        "terminal.line_height",
        Takes::Number(1.0, 3.0),
        "A row of a terminal, as so many times the size of its font",
    ),
    setting(
        "cursor.style",
        Takes::One(&["solid", "outline", "soft", "underline"]),
        "How a cursor that is a block looks",
    ),
    setting(
        "cursor.blink",
        Takes::Switch,
        "Whether the cursor may blink",
    ),
    setting(
        "sidebar.show",
        Takes::Switch,
        "The sidebar, when the window opens",
    ),
    setting("status_bar.show", Takes::Switch, "The bar at the bottom"),
    setting(
        "scroll.sensitivity",
        Takes::Number(0.1, 10.0),
        "How far the wheel scrolls, as so many times the usual",
    ),
    setting(
        "claude.link",
        Takes::Switch,
        "Whether a Claude Code in a pane of this machine sees your selection live and sends it to Anthropic with your next message, from the next start of the server",
    ),
];

impl fmt::Display for Takes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Takes::Number(least, most) => write!(f, "a number from {least} to {most}"),
            Takes::Switch => write!(f, "true or false"),
            Takes::One(names) => write!(f, "one of {}", names.join(", ")),
            Takes::Fonts => write!(f, "a font, or several with commas between them"),
            Takes::Theme => write!(f, "the name of a theme: see 'kea theme list'"),
        }
    }
}

impl Takes {
    /// Whether it can be this. `serde` has checked the rest.
    fn allows(&self, value: &Value) -> bool {
        match self {
            // `null` is what JSON has for a number like `nan`.
            Takes::Number(least, most) => {
                (value.as_f64()).is_some_and(|n| (*least..=*most).contains(&n))
            }
            Takes::Fonts => value.as_str().is_some_and(|names| !names.trim().is_empty()),
            Takes::Theme => value.as_str().is_some_and(|name| check_name(name).is_ok()),
            Takes::Switch | Takes::One(_) => true,
        }
    }

    /// The word of a command, as the file has it.
    fn written(&self, word: &str) -> Option<String> {
        let value = match self {
            Takes::Number(..) => Value::from(word.parse::<f64>().ok()?),
            Takes::Switch => Value::from(word.parse::<bool>().ok()?),
            Takes::One(names) => Value::from(*names.iter().find(|name| **name == word)?),
            Takes::Fonts | Takes::Theme => Value::from(word),
        };
        // JSON writes all of these as TOML does.
        self.allows(&value).then(|| match value.as_f64() {
            Some(number) => number.to_string(),
            None => value.to_string(),
        })
    }
}

impl Setting {
    /// `None`: there is no such setting.
    pub fn named(name: &str) -> Option<&'static Setting> {
        ALL.iter().find(|setting| setting.name == name)
    }

    /// What it is there.
    pub fn of(&self, settings: &Settings) -> Value {
        let all = serde_json::to_value(settings).unwrap_or_default();
        let path = format!("/{}", self.name.replace('.', "/"));
        all.pointer(&path).cloned().unwrap_or_default()
    }

    /// The table that it is in, and its key there.
    fn path(&self) -> (Option<&'static str>, &'static str) {
        match self.name.split_once('.') {
            Some((table, key)) => (Some(table), key),
            None => (None, self.name),
        }
    }

    /// Where its value is in the file.
    fn place(&self, file: &DeTable) -> Option<Range<usize>> {
        let (table, key) = self.path();
        let table = match table {
            Some(table) => file.get(table)?.get_ref().as_table()?,
            None => file,
        };
        table.get(key).map(Spanned::span)
    }

    /// The text of the file with this value. All else in it stays as it is. The caller reads the new text before it
    /// writes it: a table such as `font = { size = 14 }` has no line for one more key.
    pub(crate) fn put(&self, text: &str, word: &str) -> Result<String, String> {
        let value = (self.takes.written(word))
            .ok_or_else(|| format!("{} must be {}", self.name, self.takes))?;
        let file = DeTable::parse(text).map_err(|e| e.message().to_owned())?;
        let file = file.get_ref();
        let (table, key) = self.path();
        let (at, new) = match (self.place(file), table) {
            (Some(at), _) => (at, value),
            (None, Some(table)) => match file.get_key_value(table) {
                Some((header, _)) => below(text, header.span().end, &format!("{key} = {value}")),
                None => {
                    let gap = if text.is_empty() { "" } else { "\n" };
                    below(
                        text,
                        text.len(),
                        &format!("{gap}[{table}]\n{key} = {value}"),
                    )
                }
            },
            // After a table, it would be a part of that.
            (None, None) => {
                let others = ALL.iter().filter(|other| other.path().0.is_none());
                match others
                    .filter_map(|other| other.place(file))
                    .map(|at| at.end)
                    .max()
                {
                    Some(end) => below(text, end, &format!("{key} = {value}")),
                    None => {
                        // A mark of Windows comes before everything.
                        let start = text.len() - text.trim_start_matches('\u{feff}').len();
                        (start..start, format!("{key} = {value}\n"))
                    }
                }
            }
        };
        // The value itself has no line end.
        let new = match text.contains("\r\n") {
            true => new.replace('\n', "\r\n"),
            false => new,
        };
        Ok([&text[..at.start], &new, &text[at.end..]].concat())
    }
}

/// A new line below the one with this place.
fn below(text: &str, at: usize, line: &str) -> (Range<usize>, String) {
    match text[at..].find('\n') {
        Some(end) => {
            let at = at + end + 1;
            (at..at, format!("{line}\n"))
        }
        None if text.is_empty() || text.ends_with('\n') => (at..at, format!("{line}\n")),
        None => (text.len()..text.len(), format!("\n{line}\n")),
    }
}

/// What `serde` cannot check: the ranges. `text`: what the settings were read from.
pub(crate) fn check(settings: &Settings, text: &str) -> Result<(), String> {
    let wrong = ALL.iter().find(|s| !s.takes.allows(&s.of(settings)));
    let Some(setting) = wrong else {
        return Ok(());
    };
    let file = DeTable::parse(text).ok();
    let at = file.and_then(|file| setting.place(file.get_ref()));
    let line = 1 + text[..at.map_or(0, |at| at.start)].matches('\n').count();
    Err(format!(
        "line {line}: {} must be {}",
        setting.name, setting.takes
    ))
}
