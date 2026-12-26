//! What a view drew, as data. The names with a capital are Kea's, and `draw.rs` gives them their look. The others are
//! Rune's, and `look.rs` has their properties.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{Map, Value};

/// As `kea.js` gives it. `nth`: the elements are counted as the code of the view makes them, so that an error finds its
/// line.
#[derive(Deserialize)]
pub struct Raw {
    tag: String,
    nth: u64,
    #[serde(default)]
    props: Map<String, Value>,
    #[serde(default)]
    children: Vec<Child>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Child {
    Words(String),
    Node(Raw),
}

/// What is wrong, and with which element.
#[derive(Debug, PartialEq)]
pub struct Wrong {
    pub nth: u64,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// Only within others.
    Words(String),
    Text {
        color: Color,
        strong: bool,
        children: Vec<Part>,
    },
    /// Beside each other.
    Row {
        children: Vec<Part>,
    },
    /// All that is left of a row, so what comes after it is at the right end.
    Space,
    Section {
        title: String,
        children: Vec<Part>,
    },
    List {
        children: Vec<Part>,
    },
    Item {
        id: Option<String>,
        press: Option<u64>,
        children: Vec<Part>,
    },
    Button {
        id: Option<String>,
        press: u64,
        /// What one mostly wants here.
        main: bool,
        children: Vec<Part>,
    },
    Own(Own),
}

/// One of Rune's.
#[derive(Debug, Clone, PartialEq)]
pub struct Own {
    pub kind: Kind,
    pub id: Option<String>,
    /// `look.rs` read them once without a fault.
    pub props: Map<String, Value>,
    pub events: Vec<(Event, u64)>,
    pub children: Vec<Part>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Row,
    Col,
    Box,
    Spacer,
    Text,
    /// Words with a look of their own, in one text.
    Rich,
}

impl Kind {
    pub fn is_text(self) -> bool {
        matches!(self, Kind::Text | Kind::Rich)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Press,
    MiddlePress,
    Hover,
    Drag,
    Link,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Color {
    #[default]
    Ink,
    Quiet,
    Active,
    Done,
    Warning,
    Failed,
}

const EVENTS: [(&str, Event); 5] = [
    ("onPress", Event::Press),
    ("onMiddlePress", Event::MiddlePress),
    ("onHover", Event::Hover),
    ("onDrag", Event::Drag),
    ("onLink", Event::Link),
];

/// Reads what a view drew. `checks`: whether Rune's properties are right.
pub fn read(
    all: Vec<Child>,
    checks: &dyn Fn(&Own) -> Result<(), String>,
) -> Result<Vec<Part>, Wrong> {
    children(all, "", checks)
}

type Checks<'a> = &'a dyn Fn(&Own) -> Result<(), String>;

/// `within`: the names of what is around it, so that each name is there once.
fn children(all: Vec<Child>, within: &str, checks: Checks) -> Result<Vec<Part>, Wrong> {
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut parts = Vec::with_capacity(all.len());
    for (at, child) in all.into_iter().enumerate() {
        let mut raw = match child {
            Child::Words(words) => {
                parts.push(Part::Words(super::safe(&words)));
                continue;
            }
            Child::Node(raw) => raw,
        };
        let nth = raw.nth;
        let key = match raw.props.remove("key") {
            None => None,
            Some(Value::String(key)) => Some(key),
            Some(Value::Number(key)) => Some(key.to_string()),
            Some(_) => {
                let why = format!("the 'key' of <{}> is a text or a number", raw.tag);
                return Err(Wrong { nth, why });
            }
        };
        let id = key.map(|key| {
            let times = names.entry(key.clone()).or_default();
            *times += 1;
            match *times {
                1 => format!("{within}/{key}"),
                times => format!("{within}/{key}#{times}"),
            }
        });
        let around = id.clone().unwrap_or_else(|| format!("{within}/:{at}"));
        let inside = children(std::mem::take(&mut raw.children), &around, checks)?;
        parts.push(part(raw, id, inside, checks).map_err(|why| Wrong { nth, why })?);
    }
    Ok(parts)
}

fn part(raw: Raw, id: Option<String>, children: Vec<Part>, checks: Checks) -> Result<Part, String> {
    let Raw { tag, mut props, .. } = raw;
    let kind = match &tag[..] {
        "row" => Some(Kind::Row),
        "col" => Some(Kind::Col),
        "box" => Some(Kind::Box),
        "spacer" => Some(Kind::Spacer),
        "text" => Some(Kind::Text),
        "rich" => Some(Kind::Rich),
        _ => None,
    };
    if let Some(kind) = kind {
        return own(kind, &tag, props, id, children, checks);
    }
    let mut takes = |name: &str| props.remove(name);
    let flag = |name: &str, value: Option<Value>| match value {
        None => Ok(false),
        Some(Value::Bool(is)) => Ok(is),
        Some(_) => Err(format!("'{name}' of <{tag}> is true or false")),
    };
    let press = |value: Option<Value>| {
        let press = value.map(|value| handler(&value).ok_or(()));
        (press.transpose()).map_err(|()| format!("'onPress' of <{tag}> is a function"))
    };
    let (part, has) = match &tag[..] {
        "Text" => {
            let color = match takes("color") {
                None => Color::Ink,
                Some(color) => color_of(&color).ok_or_else(|| {
                    format!("'color' of <{tag}> is one of quiet, active, done, warning, failed")
                })?,
            };
            let strong = flag("strong", takes("strong"))?;
            only_words(&tag, &children)?;
            let part = Part::Text {
                color,
                strong,
                children,
            };
            (part, "color, strong, key")
        }
        "Row" => (Part::Row { children }, "key"),
        "Space" => (Part::Space, "key"),
        "Section" => match takes("title") {
            Some(Value::String(title)) => {
                let title = super::safe(&title);
                (Part::Section { title, children }, "title, key")
            }
            _ => return Err(format!("<{tag}> needs 'title', a text")),
        },
        "List" => (Part::List { children }, "key"),
        "Item" => {
            let press = press(takes("onPress"))?;
            (
                Part::Item {
                    id,
                    press,
                    children,
                },
                "onPress, key",
            )
        }
        "Button" => {
            let Some(press) = press(takes("onPress"))? else {
                return Err(format!("<{tag}> needs 'onPress'"));
            };
            let main = flag("main", takes("main"))?;
            only_words(&tag, &children)?;
            let part = Part::Button {
                id,
                press,
                main,
                children,
            };
            (part, "onPress, main, key")
        }
        _ => return Err(format!("Kea has no <{tag}>")),
    };
    match props.keys().next() {
        None => Ok(part),
        Some(name) => Err(format!(
            "<{tag}> has no '{name}'. It has {has}. Kea gives it its look. For a look of your own, use <box>, <row>, <col>, and <text>"
        )),
    }
}

fn own(
    kind: Kind,
    tag: &str,
    mut props: Map<String, Value>,
    id: Option<String>,
    children: Vec<Part>,
    checks: Checks,
) -> Result<Part, String> {
    let mut events = Vec::new();
    for (name, event) in EVENTS {
        if let Some(value) = props.remove(name) {
            let at = handler(&value).ok_or_else(|| format!("'{name}' of <{tag}> is a function"))?;
            if event == Event::Link && kind != Kind::Rich {
                return Err(format!("'{name}' is only for <rich>"));
            }
            events.push((event, at));
        }
    }
    if props.get("disabled") == Some(&Value::Bool(true)) {
        events.retain(|(event, _)| *event == Event::Hover);
    }
    match kind {
        Kind::Text => only_words(tag, &children)?,
        Kind::Spacer if !children.is_empty() => {
            return Err(format!("<{tag}> has nothing in it"));
        }
        _ => {}
    }
    let own = Own {
        kind,
        id,
        props,
        events,
        children,
    };
    checks(&own).map_err(|why| format!("<{tag}>: {why}"))?;
    Ok(Part::Own(own))
}

fn only_words(tag: &str, children: &[Part]) -> Result<(), String> {
    match children.iter().all(|child| matches!(child, Part::Words(_))) {
        true => Ok(()),
        false => Err(format!("<{tag}> takes only words and numbers")),
    }
}

/// What `kea.js` puts in the place of a function.
fn handler(value: &Value) -> Option<u64> {
    value.get("handler")?.as_u64()
}

fn color_of(value: &Value) -> Option<Color> {
    Some(match value.as_str()? {
        "ink" => Color::Ink,
        "quiet" => Color::Quiet,
        "active" => Color::Active,
        "done" => Color::Done,
        "warning" => Color::Warning,
        "failed" => Color::Failed,
        _ => return None,
    })
}

/// For a person who reads it, or an agent: each row is a line.
pub fn words(parts: &[Part]) -> String {
    let mut lines = Vec::new();
    for part in parts {
        write(part, &mut lines);
    }
    lines.join("\n")
}

fn write(part: &Part, lines: &mut Vec<String>) {
    let inside = |children: &[Part], lines: &mut Vec<String>| {
        children.iter().for_each(|child| write(child, lines));
    };
    match part {
        Part::Section { title, children } => {
            lines.push(title.clone());
            inside(children, lines);
        }
        Part::List { children } => inside(children, lines),
        Part::Row { children } | Part::Item { children, .. } => beside(children, lines),
        Part::Own(own) if own.kind.is_text() => lines.push(line(part)),
        Part::Own(own) => {
            let mut all = Vec::new();
            match own.kind {
                Kind::Row => beside(&own.children, &mut all),
                _ => inside(&own.children, &mut all),
            }
            // Something that one can press, and that is no more than a line, reads as a button.
            if let ([says], Some(_)) = (&mut all[..], own.press()) {
                *says = format!("[{says}]");
            }
            if all.is_empty() {
                all.extend(own.label().map(str::to_owned));
            }
            lines.extend(all);
        }
        Part::Space => {}
        Part::Words(_) | Part::Text { .. } | Part::Button { .. } => lines.push(line(part)),
    }
}

/// On one line, when each of them is no more than that.
fn beside(children: &[Part], lines: &mut Vec<String>) {
    let all: Vec<Vec<String>> = (children.iter())
        .map(|child| {
            let mut own = Vec::new();
            write(child, &mut own);
            own.retain(|line| !line.is_empty());
            own
        })
        .collect();
    let is_line = all.iter().all(|own| own.len() < 2);
    let all = all.into_iter().flatten();
    match is_line {
        true => lines.push(all.collect::<Vec<_>>().join("  ")),
        false => lines.extend(all),
    }
}

/// What a part in a row says.
pub fn line(part: &Part) -> String {
    match part {
        Part::Words(words) => words.clone(),
        Part::Button { children, .. } => format!("[{}]", said(children)),
        Part::Text { children, .. } => said(children),
        Part::Own(own) if own.kind.is_text() => said(&own.children),
        Part::Own(_) => {
            let mut lines = Vec::new();
            write(part, &mut lines);
            lines.join("  ")
        }
        _ => String::new(),
    }
}

pub fn said(children: &[Part]) -> String {
    children.iter().map(line).collect()
}

impl Own {
    pub fn press(&self) -> Option<u64> {
        self.hears(Event::Press)
    }

    pub fn hears(&self, event: Event) -> Option<u64> {
        let own = self.events.iter().find(|(own, _)| *own == event);
        own.map(|(_, at)| *at)
    }

    /// What it is, for who cannot see it.
    pub fn label(&self) -> Option<&str> {
        self.props.get("label")?.as_str()
    }
}

/// All elements. Words are none.
pub fn count(all: &[Child]) -> usize {
    let own = |child: &Child| match child {
        Child::Words(_) => 0,
        Child::Node(raw) => 1 + count(&raw.children),
    };
    all.iter().map(own).sum()
}

/// What the keys can be on: an item, a button, or whatever hears a press. In the order in which they stand.
pub struct Spot<'a> {
    pub id: Option<&'a str>,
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
            Part::Item {
                id,
                press,
                children,
            } => {
                let (id, press) = (id.as_deref(), *press);
                spots.push(Spot { id, press });
                find(children, spots);
            }
            Part::Button { id, press, .. } => spots.push(Spot {
                id: id.as_deref(),
                press: Some(*press),
            }),
            Part::Own(own) => {
                if let Some(press) = own.press() {
                    spots.push(Spot {
                        id: own.id.as_deref(),
                        press: Some(press),
                    });
                }
                find(&own.children, spots);
            }
            Part::Section { children, .. } | Part::List { children } | Part::Row { children } => {
                find(children, spots);
            }
            Part::Words(_) | Part::Text { .. } | Part::Space => {}
        }
    }
}
