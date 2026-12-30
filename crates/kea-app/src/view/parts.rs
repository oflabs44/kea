//! What a view drew, as data. The names with a capital are Kea's, and `draw.rs` gives them their look. The others are
//! Rune's, and `look.rs` has their properties.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

use serde::Deserialize;
use serde_json::{Map, Value};

use super::diff::{self, Diff, Under};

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
    /// A long text of somebody, drawn as the Board draws it. `name`: its own, for the width that it got.
    Markdown {
        name: String,
        source: String,
    },
    /// The text belongs to the app, by its name. `<Field>` and `<TextArea>`.
    Field {
        id: Option<String>,
        name: String,
        placeholder: String,
        /// Without its own frame, for one that the view draws.
        plain: bool,
        /// A `<TextArea>`.
        lines: bool,
        /// It takes the keys when it comes.
        auto_focus: bool,
        /// `onEnter` of a field, `onSubmit` of a text area.
        enter: Option<u64>,
        text: String,
    },
    Diff(Box<Diff>),
    /// Only in a diff.
    Under(Under),
    Own(Own),
}

/// One of Rune's, or a shape or a picture.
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
    /// Lines and grounds from the path of an SVG.
    Shape,
    /// From the folder of the plugin.
    Picture,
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

/// The text of each field.
pub type Texts = BTreeMap<String, String>;

/// Of the name of a field, in bytes.
const MOST_NAME: usize = 200;
/// Of one text, in letters. Without a space, twice as many take four times as long to draw.
const MOST_LETTERS: usize = 20_000;
const TOO_LONG: &str = "one text has at most 20,000 letters. Show a part of it";
/// Of all texts of a view.
const MOST_ALL_LETTERS: usize = 200_000;
/// What only the window itself could say of a place, such as words with no element around them.
const NOWHERE: u64 = u64::MAX;

/// Reads what a view drew.
pub fn read(all: Vec<Child>, with: &With) -> Result<Vec<Part>, Wrong> {
    let all = children(all, "", NOWHERE, with)?;
    match only_in_a_diff(&all) {
        Ok(()) => Ok(all),
        Err(why) => Err(Wrong { nth: NOWHERE, why }),
    }
}

fn only_in_a_diff(children: &[Part]) -> Result<(), String> {
    match children.iter().any(|part| matches!(part, Part::Under(_))) {
        true => Err("<Under> stands only in a <Diff>".to_owned()),
        false => Ok(()),
    }
}

pub struct With<'a> {
    /// Whether the properties of one of Rune's are right.
    pub checks: &'a dyn Fn(&Own) -> Result<(), String>,
    pub texts: &'a Texts,
    pub seen: Seen,
}

/// What it read of a view until now.
#[derive(Default)]
pub struct Seen {
    letters: Cell<usize>,
    /// The names of the fields.
    fields: RefCell<BTreeSet<String>>,
    diff: Cell<bool>,
}

impl Seen {
    /// A long text holds the window while it is drawn.
    fn fits(&self, text: &str) -> Result<(), String> {
        let own = text.chars().count();
        self.letters.set(self.letters.get() + own);
        if own > MOST_LETTERS {
            return Err(TOO_LONG.to_owned());
        }
        match self.letters.get() > MOST_ALL_LETTERS {
            true => Err("a view has at most 200,000 letters. Show fewer rows".to_owned()),
            false => Ok(()),
        }
    }
}

/// `within`: the name of what is around it, so that each name is there once. A name is as short for a long key, and for
/// one that is deep inside. `around`: the element that these are in.
fn children(all: Vec<Child>, within: &str, around: u64, with: &With) -> Result<Vec<Part>, Wrong> {
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut parts = Vec::with_capacity(all.len());
    for (at, child) in all.into_iter().enumerate() {
        let mut raw = match child {
            Child::Words(words) => {
                (with.seen.fits(&words)).map_err(|why| Wrong { nth: around, why })?;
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
        let name = |own: &dyn Fn(&mut DefaultHasher)| {
            let mut hasher = DefaultHasher::new();
            within.hash(&mut hasher);
            own(&mut hasher);
            format!("/{:016x}", hasher.finish())
        };
        let id = key.map(|key| {
            let times = names.entry(key.clone()).or_default();
            *times += 1;
            name(&|hasher| (&key, *times).hash(hasher))
        });
        let own = id
            .clone()
            .unwrap_or_else(|| name(&|hasher| at.hash(hasher)));
        let made = match &raw.tag[..] {
            // Its line breaks mean something, so its words are not those of other elements.
            "Markdown" => markdown(raw, own, with),
            _ => {
                let inside = children(std::mem::take(&mut raw.children), &own, nth, with)?;
                part(raw, id, inside, with)
            }
        };
        parts.push(made.map_err(|why| Wrong { nth, why })?);
    }
    Ok(parts)
}

fn markdown(raw: Raw, name: String, with: &With) -> Result<Part, String> {
    if let Some(name) = raw.props.keys().next() {
        return Err(format!("<Markdown> has no '{name}'. It has key"));
    }
    let mut source = String::new();
    for child in raw.children {
        match child {
            Child::Words(words) => source.push_str(&words),
            Child::Node(_) => return Err("<Markdown> takes only words and numbers".to_owned()),
        }
    }
    with.seen.fits(&source)?;
    let source = super::safe_lines(&source);
    Ok(Part::Markdown { name, source })
}

fn part(raw: Raw, id: Option<String>, children: Vec<Part>, with: &With) -> Result<Part, String> {
    let Raw { tag, mut props, .. } = raw;
    if tag != "Diff" {
        only_in_a_diff(&children)?;
    }
    let kind = match &tag[..] {
        "row" => Some(Kind::Row),
        "col" => Some(Kind::Col),
        "box" => Some(Kind::Box),
        "spacer" => Some(Kind::Spacer),
        "text" => Some(Kind::Text),
        "rich" => Some(Kind::Rich),
        "shape" => Some(Kind::Shape),
        "picture" => Some(Kind::Picture),
        _ => None,
    };
    if let Some(kind) = kind {
        return own(kind, &tag, props, id, children, with);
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
                with.seen.fits(&title)?;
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
        "Field" | "TextArea" => {
            let lines = tag == "TextArea";
            let submit = if lines { "onSubmit" } else { "onEnter" };
            let mut words = |name: &str| match takes(name) {
                None => Ok(None),
                Some(Value::String(own)) if own.len() <= MOST_NAME => Ok(Some(own)),
                Some(_) => Err(format!(
                    "'{name}' of <{tag}> is a text of at most 200 bytes"
                )),
            };
            let name = words("name")?.filter(|name| !name.is_empty());
            let placeholder = super::safe(&words("placeholder")?.unwrap_or_default());
            let Some(name) = name else {
                return Err(format!(
                    "<{tag}> needs 'name', a text. field(name) gives what is in it"
                ));
            };
            // field(name) would look for another one than the app has.
            if super::safe(&name) != name {
                return Err(format!(
                    "'name' of <{tag}> has a tab, a line break, or something else in it that nobody sees"
                ));
            }
            if !with.seen.fields.borrow_mut().insert(name.clone()) {
                return Err(format!(
                    "two <{tag}> have the name '{name}'. Each one needs its own"
                ));
            }
            let plain = flag("plain", takes("plain"))?;
            let auto_focus = lines && flag("autoFocus", takes("autoFocus"))?;
            let enter = takes(submit)
                .map(|value| handler(&value).ok_or(()))
                .transpose();
            let enter = enter.map_err(|()| format!("'{submit}' of <{tag}> is a function"))?;
            if !children.is_empty() {
                return Err(format!(
                    "<{tag}> has nothing in it. To change its text: setField(name, text)"
                ));
            }
            let text = with.texts.get(&name).cloned().unwrap_or_default();
            let part = Part::Field {
                id,
                name,
                placeholder,
                plain,
                lines,
                auto_focus,
                enter,
                text,
            };
            let has = match lines {
                true => "name, placeholder, onSubmit, autoFocus, plain, key",
                false => "name, placeholder, onEnter, plain, key",
            };
            (part, has)
        }
        // It takes the room that is left, and its keys go by its lines.
        "Diff" if with.seen.diff.replace(true) => {
            return Err("a view has one <Diff>, which can have many files".to_owned());
        }
        "Diff" => (diff::read(&mut props, children)?, diff::HAS),
        "Under" => (diff::read_under(&mut props, id, children)?, diff::UNDER_HAS),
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
    with: &With,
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
        Kind::Text | Kind::Rich => only_words(tag, &children)?,
        Kind::Spacer | Kind::Shape | Kind::Picture if !children.is_empty() => {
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
    // `kea.js` gives the same words as its children, but only these are drawn.
    let items = own.props.get("items").and_then(Value::as_array);
    let letters = items
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("text")?.as_str());
    if letters.map(|text| text.chars().count()).sum::<usize>() > MOST_LETTERS {
        return Err(TOO_LONG.to_owned());
    }
    (with.checks)(&own).map_err(|why| format!("<{tag}>: {why}"))?;
    Ok(Part::Own(own))
}

fn only_words(tag: &str, children: &[Part]) -> Result<(), String> {
    match children.iter().all(|child| matches!(child, Part::Words(_))) {
        true => Ok(()),
        false => Err(format!("<{tag}> takes only words and numbers")),
    }
}

/// What `kea.js` puts in the place of a function.
pub fn handler(value: &Value) -> Option<u64> {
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
        Part::Diff(diff) => {
            lines.push(diff.says());
            inside(&diff.under, lines);
        }
        Part::Under(under) => {
            lines.push(format!("{}:{}", under.file, under.line));
            inside(&under.children, lines);
        }
        Part::Words(_) | Part::Text { .. } | Part::Button { .. } | Part::Field { .. } => {
            lines.push(line(part));
        }
        Part::Markdown { source, .. } => {
            lines.push(source.clone());
        }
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
        Part::Field { name, text, .. } => format!("{name}: [{text}]"),
        Part::Markdown { source, .. } => source.clone(),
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

    /// Whether it moves when it comes or goes.
    pub fn moves(&self) -> bool {
        self.props.contains_key("enter") || self.props.contains_key("exit")
    }

    /// What it is, for who cannot see it.
    pub fn label(&self) -> Option<&str> {
        self.props.get("label")?.as_str()
    }
}

/// The name of the first field that wants the keys when it comes, and that `before` did not have.
pub fn comes_for_keys(before: &[Part], now: &[Part]) -> Option<String> {
    let had = spots(before);
    let wants = fields_for_keys(now).into_iter();
    let mut new = wants.filter(|name| {
        !had.iter()
            .any(|spot| matches!(spot.does, Does::Types { name: own, .. } if own == *name))
    });
    new.next().map(str::to_owned)
}

fn fields_for_keys(parts: &[Part]) -> Vec<&str> {
    let mut all = Vec::new();
    for part in parts {
        match part {
            Part::Field {
                name,
                auto_focus: true,
                ..
            } => all.push(&name[..]),
            Part::Own(Own { children, .. })
            | Part::Item { children, .. }
            | Part::Section { children, .. }
            | Part::List { children }
            | Part::Row { children } => all.extend(fields_for_keys(children)),
            _ => {}
        }
    }
    all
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
    pub does: Does<'a>,
    /// Which one of a diff it stands in.
    pub under: Option<usize>,
}

/// What Enter does there, and a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Does<'a> {
    Nothing,
    /// The number of a function in the view.
    Press(u64),
    /// Somebody writes in the field with this name. `lines`: a text area.
    Types {
        name: &'a str,
        lines: bool,
    },
}

pub fn spots(parts: &[Part]) -> Vec<Spot<'_>> {
    let mut spots = Vec::new();
    find(parts, None, &mut spots);
    spots
}

fn find<'a>(parts: &'a [Part], under: Option<usize>, spots: &mut Vec<Spot<'a>>) {
    let find = |parts, spots: &mut _| find(parts, under, spots);
    for part in parts {
        match part {
            Part::Item {
                id,
                press,
                children,
            } => {
                let does = press.map_or(Does::Nothing, Does::Press);
                let id = id.as_deref();
                spots.push(Spot { id, does, under });
                find(children, spots);
            }
            Part::Button { id, press, .. } => spots.push(Spot {
                id: id.as_deref(),
                does: Does::Press(*press),
                under,
            }),
            Part::Field {
                id, name, lines, ..
            } => spots.push(Spot {
                id: id.as_deref(),
                does: Does::Types {
                    name,
                    lines: *lines,
                },
                under,
            }),
            Part::Own(own) => {
                if let Some(press) = own.press() {
                    spots.push(Spot {
                        id: own.id.as_deref(),
                        does: Does::Press(press),
                        under,
                    });
                }
                find(&own.children, spots);
            }
            Part::Section { children, .. } | Part::List { children } | Part::Row { children } => {
                find(children, spots);
            }
            Part::Diff(diff) => {
                for (nth, own) in diff.unders().enumerate() {
                    self::find(&own.children, Some(nth), spots);
                }
            }
            Part::Under(_)
            | Part::Words(_)
            | Part::Text { .. }
            | Part::Space
            | Part::Markdown { .. } => {}
        }
    }
}

/// The diff of the view.
pub fn diff(parts: &[Part]) -> Option<&Diff> {
    parts.iter().find_map(|part| match part {
        Part::Diff(own) => Some(&**own),
        Part::Own(Own { children, .. })
        | Part::Item { children, .. }
        | Part::Section { children, .. }
        | Part::List { children }
        | Part::Row { children } => diff(children),
        _ => None,
    })
}

/// Whether one of Rune's elements in it is so.
pub fn any(parts: &[Part], is: &dyn Fn(&Own) -> bool) -> bool {
    parts.iter().any(|part| match part {
        Part::Own(own) => is(own) || any(&own.children, is),
        Part::Item { children, .. }
        | Part::Section { children, .. }
        | Part::List { children }
        | Part::Row { children }
        | Part::Under(Under { children, .. }) => any(children, is),
        Part::Diff(diff) => any(&diff.under, is),
        _ => false,
    })
}

/// The names of the pictures in it.
pub fn pictures(parts: &[Part]) -> Vec<&str> {
    let mut all = Vec::new();
    for part in parts {
        match part {
            Part::Own(own) => {
                let src = own.props.get("src").and_then(Value::as_str);
                all.extend(src.filter(|_| own.kind == Kind::Picture));
                all.extend(pictures(&own.children));
            }
            Part::Item { children, .. }
            | Part::Section { children, .. }
            | Part::List { children }
            | Part::Row { children }
            | Part::Under(Under { children, .. }) => all.extend(pictures(children)),
            Part::Diff(diff) => all.extend(pictures(&diff.under)),
            _ => {}
        }
    }
    all
}
