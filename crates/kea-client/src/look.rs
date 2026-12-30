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

/// The live link of Pi, which the extension that `kea guide pi` writes has.
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pi {
    pub link: bool,
}

impl Default for Pi {
    fn default() -> Pi {
        Pi { link: true }
    }
}

/// The conversation of the orchestrator of a project.
#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Orchestrator {
    /// The plugin `refresh` asks for it with `kea settings get`.
    pub refresh_at: RefreshAt,
}

/// How full a conversation gets before a fresh one takes its place.
#[derive(Serialize, Deserialize)]
#[serde(
    untagged,
    expecting = "orchestrator.refresh_at must be a number from 5 to 95, or \"off\""
)]
pub enum RefreshAt {
    Percent(f64),
    Never(Never),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Never {
    Off,
}

impl Default for RefreshAt {
    fn default() -> RefreshAt {
        RefreshAt::Percent(60.0)
    }
}

/// What the box for a new project begins with: the last choice there. Only words, because a model can be gone, or come
/// from another Kea: a word that the box does not know must not make the whole file wrong.
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NewProject {
    /// One of [`AGENTS`].
    pub agent: String,
    /// One of [`CLAUDE_MODELS`].
    pub claude_model: String,
    pub pi_model: String,
}

/// The words of the agents.
pub const AGENTS: &[&str] = &["claude", "pi"];
/// The agent takes its own model.
pub const OWN_DEFAULT: &str = "default";
/// The short names that Claude Code itself resolves, so no version is written here.
pub const CLAUDE_MODELS: &[&str] = &[OWN_DEFAULT, "opus", "sonnet", "haiku", "fable"];

impl Default for NewProject {
    fn default() -> NewProject {
        NewProject {
            agent: AGENTS[0].to_owned(),
            claude_model: OWN_DEFAULT.to_owned(),
            pi_model: OWN_DEFAULT.to_owned(),
        }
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
            size: 14.0,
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

/// One setting, for a list, for a change, and for the page of the window.
pub struct Setting {
    /// With a dot between the table and the key.
    pub name: &'static str,
    /// Where a person looks for it, and its name there.
    pub group: Group,
    pub title: &'static str,
    pub says: &'static str,
    pub takes: Takes,
    /// `None`: a window has a change at once.
    pub from: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Code,
    Interface,
    Cursor,
    Scrolling,
    Window,
}

pub const OFF: &str = "off";

/// What a setting can be.
pub enum Takes {
    /// From the first number to the second. The third one is a step of a button.
    Number(f64, f64, f64),
    /// The same in percent, or [`OFF`], which comes after the largest number.
    PercentOrOff(f64, f64, f64),
    Switch,
    One(&'static [&'static str]),
    Fonts,
    Theme,
    Folder,
    /// The last choice in a box, which the window writes. One of these, or without any of them a model of Pi. A file
    /// with another word is right all the same.
    Last(&'static [&'static str]),
}

const fn setting(
    name: &'static str,
    group: Group,
    title: &'static str,
    takes: Takes,
    says: &'static str,
) -> Setting {
    Setting {
        name,
        group,
        title,
        says,
        takes,
        from: None,
    }
}

/// Every setting, but the machines and the variables. In the order of the page, so each group is in one piece.
pub const ALL: &[Setting] = &[
    setting(
        "font.family",
        Group::Code,
        "Font",
        Takes::Fonts,
        "The font of code and terminals",
    ),
    setting(
        "font.size",
        Group::Code,
        "Size",
        Takes::Number(6.0, 72.0, 1.0),
        "Its size in points",
    ),
    setting(
        "font.weight",
        Group::Code,
        "Weight",
        Takes::Number(100.0, 900.0, 100.0),
        "How strong it is",
    ),
    setting(
        "line_height",
        Group::Code,
        "Line height",
        Takes::Number(1.0, 3.0, 0.05),
        "A row of an editor, as so many times the size of its font",
    ),
    setting(
        "terminal.line_height",
        Group::Code,
        "Line height in terminals",
        Takes::Number(1.0, 3.0, 0.05),
        "A row of a terminal, as so many times the size of its font",
    ),
    setting(
        "current_line",
        Group::Code,
        "Current line",
        Takes::One(&["none", "gutter", "line", "all"]),
        "What marks the line with the cursor in an editor: its number, the band, or both",
    ),
    setting(
        "theme",
        Group::Interface,
        "Theme",
        Takes::Theme,
        "The colours of the whole window, with the code and the terminals",
    ),
    setting(
        "ui_font.family",
        Group::Interface,
        "Font",
        Takes::Fonts,
        "The font of the sidebar, the headers, and the lists",
    ),
    setting(
        "ui_font.size",
        Group::Interface,
        "Size",
        // The rows of the sidebar and the bars have a fixed height.
        Takes::Number(6.0, 18.0, 0.5),
        "Its size in points",
    ),
    setting(
        "cursor.style",
        Group::Cursor,
        "Shape",
        Takes::One(&["solid", "outline", "soft", "underline"]),
        "How a cursor that is a block looks",
    ),
    setting(
        "cursor.blink",
        Group::Cursor,
        "Blinking",
        Takes::Switch,
        "Whether the cursor may blink",
    ),
    setting(
        "scroll.sensitivity",
        Group::Scrolling,
        "Speed",
        Takes::Number(0.1, 10.0, 0.1),
        "How far the wheel scrolls, as so many times the usual",
    ),
    setting(
        "reduce_motion",
        Group::Scrolling,
        "Less motion",
        Takes::One(&["system", "on", "off"]),
        "Less motion: a notch of the wheel does not slide the text",
    ),
    setting(
        "sidebar.show",
        Group::Window,
        "Sidebar",
        Takes::Switch,
        "The sidebar, when the window opens",
    ),
    Setting {
        from: Some("Counts from the next start of the server"),
        ..setting(
            "claude.link",
            Group::Window,
            "Claude Code sees your selection",
            Takes::Switch,
            "Whether a Claude Code in a pane of this machine sees your selection live and sends it to Anthropic with your next message, from the next start of the server, and whether it gets messages from other agents",
        )
    },
    Setting {
        from: Some("Counts from the next start of Pi"),
        ..setting(
            "pi.link",
            Group::Window,
            "Pi sees your selection",
            Takes::Switch,
            "Whether a Pi in a pane of this machine sees your selection live and sends it to its model with your next message, and gets messages from other agents, from the next start of Pi. Needs 'kea guide pi'",
        )
    },
    setting(
        "orchestrator.refresh_at",
        Group::Window,
        "Refresh the orchestrator at",
        Takes::PercentOrOff(5.0, 95.0, 5.0),
        "How full the conversation of an orchestrator on this machine gets before a fresh one takes its place by itself. Needs the plugin 'refresh', and Claude Code",
    ),
    setting(
        "project_folder",
        Group::Window,
        "Folder for new projects",
        Takes::Folder,
        "Where each new project of this machine gets a small folder with a README for its goal, decisions, and notes",
    ),
    // The last ones, because they have no row on the page of the settings.
    setting(
        "new_project.agent",
        Group::Window,
        "Agent of a new project",
        Takes::Last(AGENTS),
        "What the box for a new project begins with: your last choice there",
    ),
    setting(
        "new_project.claude_model",
        Group::Window,
        "Its model with Claude",
        Takes::Last(CLAUDE_MODELS),
        "The model that the box begins with for Claude: your last choice there",
    ),
    setting(
        "new_project.pi_model",
        Group::Window,
        "Its model with Pi",
        Takes::Last(&[]),
        "The model that the box begins with for Pi: your last choice there",
    ),
];

impl fmt::Display for Takes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Takes::Number(least, most, _) => write!(f, "a number from {least} to {most}"),
            Takes::PercentOrOff(least, most, _) => {
                write!(f, "a number from {least} to {most}, or \"{OFF}\"")
            }
            Takes::Switch => write!(f, "true or false"),
            Takes::One(names) => write!(f, "one of {}", names.join(", ")),
            Takes::Fonts => write!(f, "a font, or several with commas between them"),
            Takes::Theme => write!(f, "the name of a theme: see 'kea theme list'"),
            Takes::Folder => write!(f, "a whole path, or one that begins with '~/'"),
            Takes::Last([]) => write!(f, "'default', or a model as 'provider/id'"),
            Takes::Last(names) => write!(f, "one of {}", names.join(", ")),
        }
    }
}

impl Takes {
    /// Whether it can be this. `serde` has checked the rest.
    fn allows(&self, value: &Value) -> bool {
        match self {
            // `null` is what JSON has for a number like `nan`.
            Takes::Number(least, most, _) => {
                (value.as_f64()).is_some_and(|n| (*least..=*most).contains(&n))
            }
            Takes::PercentOrOff(least, most, _) => {
                value == OFF || (value.as_f64()).is_some_and(|n| (*least..=*most).contains(&n))
            }
            Takes::Fonts => value.as_str().is_some_and(|names| !names.trim().is_empty()),
            Takes::Theme => value.as_str().is_some_and(|name| check_name(name).is_ok()),
            Takes::Folder => (value.as_str())
                .is_some_and(|path| path.starts_with('/') || path == "~" || path.starts_with("~/")),
            Takes::Last(_) => (value.as_str()).is_some_and(|name| !name.contains(char::is_control)),
            Takes::Switch | Takes::One(_) => true,
        }
    }

    /// What the word of a command means. `None`: it cannot be this.
    fn read(&self, word: &str) -> Option<Value> {
        let value = match self {
            Takes::PercentOrOff(..) if word == OFF => Value::from(OFF),
            Takes::Number(..) | Takes::PercentOrOff(..) => Value::from(word.parse::<f64>().ok()?),
            Takes::Switch => Value::from(word.parse::<bool>().ok()?),
            Takes::One(names) => Value::from(*names.iter().find(|name| **name == word)?),
            Takes::Last(names) if !names.is_empty() && !names.contains(&word) => return None,
            Takes::Fonts | Takes::Theme | Takes::Folder | Takes::Last(_) => Value::from(word),
        };
        self.allows(&value).then_some(value)
    }
}

/// A value as a person writes it, and as the word of a command.
pub fn word(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.as_f64().map_or(String::new(), |n| n.to_string()),
        value => value.to_string(),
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
        all.pointer(&self.pointer()).cloned().unwrap_or_default()
    }

    pub(crate) fn read(&self, word: &str) -> Result<Value, String> {
        let value = self.takes.read(word);
        value.ok_or_else(|| format!("{} must be {}", self.name, self.takes))
    }

    pub(crate) fn pointer(&self) -> String {
        format!("/{}", self.name.replace('.', "/"))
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
        let value = self.read(word)?;
        // JSON writes all of these as TOML does.
        let value = match value.as_f64() {
            Some(number) => number.to_string(),
            None => value.to_string(),
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_is_in_one_piece() {
        // Else the page of the window shows its name twice.
        let mut groups: Vec<_> = ALL.iter().map(|setting| setting.group as u8).collect();
        groups.dedup();
        assert!(groups.is_sorted_by(|a, b| a < b), "{groups:?}");
    }
}
