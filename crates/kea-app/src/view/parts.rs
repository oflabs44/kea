//! What a view drew, as data. `parts.js` says what a view can write, and `draw.rs` how each part looks.

use serde::{Deserialize, Deserializer};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "tag", rename_all = "snake_case")]
pub enum Part {
    /// Only within others.
    Words {
        #[serde(deserialize_with = "safe")]
        words: String,
    },
    Text {
        #[serde(default)]
        color: Color,
        #[serde(default)]
        strong: bool,
        children: Vec<Part>,
    },
    /// Beside each other.
    Row {
        children: Vec<Part>,
    },
    /// All that is left of a row, so what comes after it is at the right end.
    Space {},
    Section {
        #[serde(deserialize_with = "safe")]
        title: String,
        children: Vec<Part>,
    },
    List {
        children: Vec<Part>,
    },
    Item {
        key: Option<String>,
        press: Option<u64>,
        children: Vec<Part>,
    },
    Button {
        key: Option<String>,
        press: u64,
        /// What one mostly wants here.
        #[serde(default)]
        main: bool,
        children: Vec<Part>,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    #[default]
    Ink,
    Quiet,
    Active,
    Done,
    Warning,
    Failed,
}

/// As each text of a plugin.
fn safe<'de, D: Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    String::deserialize(from).map(|text| super::safe(&text))
}

/// For a person who reads it, or an agent: each row is a line.
pub fn words(parts: &[Part]) -> String {
    let mut lines = Vec::new();
    write(parts, &mut lines);
    lines.join("\n")
}

fn write(parts: &[Part], lines: &mut Vec<String>) {
    for part in parts {
        match part {
            Part::Section { title, children } => {
                lines.push(title.clone());
                write(children, lines);
            }
            Part::List { children } => write(children, lines),
            Part::Row { children } | Part::Item { children, .. } => {
                let cells = children.iter().map(line).filter(|cell| !cell.is_empty());
                lines.push(cells.collect::<Vec<_>>().join("  "));
            }
            _ => lines.push(line(part)),
        }
    }
}

/// What a part in a row says.
pub fn line(part: &Part) -> String {
    match part {
        Part::Words { words } => words.clone(),
        Part::Button { children, .. } => format!("[{}]", said(children)),
        Part::Text { children, .. } => said(children),
        _ => String::new(),
    }
}

pub fn said(children: &[Part]) -> String {
    children.iter().map(line).collect()
}

/// All elements. Words are none.
pub fn count(parts: &[Part]) -> usize {
    let own = |part: &Part| match part {
        Part::Words { .. } => 0,
        Part::Space {} => 1,
        Part::Text { children, .. }
        | Part::Row { children }
        | Part::Section { children, .. }
        | Part::List { children }
        | Part::Item { children, .. }
        | Part::Button { children, .. } => 1 + count(children),
    };
    parts.iter().map(own).sum()
}

/// What the keys can be on: an item, or a button. In the order in which they stand.
pub struct Spot<'a> {
    pub key: Option<&'a str>,
    pub press: Option<u64>,
}

pub fn spots(parts: &[Part]) -> Vec<Spot<'_>> {
    let mut spots = Vec::new();
    find(parts, &mut spots);
    spots
}

fn find<'a>(parts: &'a [Part], spots: &mut Vec<Spot<'a>>) {
    for part in parts {
        match part {
            Part::Item { key, press, .. } => spots.push(Spot {
                key: key.as_deref(),
                press: *press,
            }),
            Part::Button { key, press, .. } => spots.push(Spot {
                key: key.as_deref(),
                press: Some(*press),
            }),
            Part::Section { children, .. } | Part::List { children } | Part::Row { children } => {
                find(children, spots);
            }
            Part::Words { .. } | Part::Text { .. } | Part::Space {} => {}
        }
    }
}
