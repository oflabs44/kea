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
        press: Option<Press>,
        shortcut: Option<char>,
        /// The name of an icon of Kea before its words.
        sign: Option<String>,
        /// Whether it has a tick. `None`: also no room for one.
        ticked: Option<bool>,
        children: Vec<Part>,
    },
    Button {
        id: Option<String>,
        press: Press,
        shortcut: Option<char>,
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
        shortcut: Option<char>,
        /// A `<TextArea>`.
        lines: bool,
        /// It takes the keys when it comes.
        auto_focus: bool,
        /// `onEnter` of a field, `onSubmit` of a text area.
        enter: Option<u64>,
        text: String,
    },
    /// A key with nothing to see.
    Key {
        key: char,
        press: u64,
    },
    Head(Head),
    /// Where the name of the account stands, which Kea draws.
    Accounts,
    Float(Float),
    Diff(Box<Diff>),
    /// Only in a diff.
    Under(Under),
    Own(Own),
}

/// What a press on a part does.
#[derive(Debug, Clone, PartialEq)]
pub enum Press {
    /// The number of a function in the view.
    Calls(u64),
    /// The menu or the card with this name.
    Opens(String),
}

/// What stands above a view and does not scroll: in the bar of a page, or in the first row of a pane.
#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    /// It takes the place of the other one while the view is scrolled.
    pub scrolled: bool,
    pub back: Option<u64>,
    pub children: Vec<Part>,
}

/// What stands at a part that opens it, over all others.
#[derive(Debug, Clone, PartialEq)]
pub struct Float {
    pub name: String,
    pub is: Is,
    pub children: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Is {
    Card,
    Menu {
        /// What its field says while it is empty. `None`: it has no field.
        filter: Option<String>,
        /// It stays open when one chose something.
        many: bool,
    },
}

/// One of Rune's, or a shape or a picture.
#[derive(Debug, Clone, PartialEq)]
pub struct Own {
    pub kind: Kind,
    pub id: Option<String>,
    /// `look.rs` read them once without a fault.
    pub props: Map<String, Value>,
    pub events: Vec<(Event, u64)>,
    /// In place of [`Event::Press`].
    pub opens: Option<String>,
    pub shortcut: Option<char>,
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
/// They move the keys in each view, or close it, so nobody would reach a part with them.
const KEPT: &str = "jkqgG ";
/// The name of the `<Key>` that goes back, where the head has no way back.
pub const ESCAPE: char = '\u{1b}';
/// What only the window itself could say of a place, such as words with no element around them.
const NOWHERE: u64 = u64::MAX;

/// Reads what a view drew.
pub fn read(all: Vec<Child>, with: &With) -> Result<Vec<Part>, Wrong> {
    let parts = children(all, "", NOWHERE, with)?;
    let wrong = |why: &str| {
        let why = why.to_owned();
        Err(Wrong { nth: NOWHERE, why })
    };
    if let Err(why) = only_in_a_diff(&parts) {
        return wrong(&why);
    }
    let mut heads = parts.iter().filter_map(|part| match part {
        Part::Head(head) => Some(head.scrolled),
        _ => None,
    });
    let twice = match (heads.next(), heads.next()) {
        (Some(first), Some(second)) => first == second || heads.next().is_some(),
        _ => false,
    };
    if twice {
        return wrong("a view has one <Head>, and one <Head scrolled>");
    }
    let opens = with.seen.opens.take();
    match opens
        .into_iter()
        .find(|(name, _)| float(&parts, name).is_none())
    {
        None => Ok(parts),
        Some((name, nth)) => Err(Wrong {
            nth,
            why: format!("'opens' is '{name}', and no <Menu> or <Card> here has this 'name'"),
        }),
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
    /// Those of the menus and cards.
    floats: RefCell<BTreeSet<String>>,
    /// Which of them a part opens, and the number of that part.
    opens: RefCell<Vec<(String, u64)>>,
    diff: Cell<bool>,
    accounts: Cell<bool>,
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
        let own = made.map_err(|why| Wrong { nth, why })?;
        if let Some(name) = own.opens() {
            with.seen.opens.borrow_mut().push((name.to_owned(), nth));
        }
        // It has its place at the edge of the view.
        if around != NOWHERE && matches!(own, Part::Head(_)) {
            let why = "<Head> is in no other element. Put it into <>…</>".to_owned();
            return Err(Wrong { nth, why });
        }
        parts.push(own);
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
    let does = |name: &str, value: Option<Value>| {
        let does = value.map(|value| handler(&value).ok_or(()));
        (does.transpose()).map_err(|()| format!("'{name}' of <{tag}> is a function"))
    };
    let press = |value: Option<Value>, opens: Option<Value>| {
        Ok::<_, String>(match (does("onPress", value)?, opening(&tag, opens)?) {
            (Some(_), Some(_)) => {
                return Err(format!("<{tag}> has 'onPress' or 'opens', not both"));
            }
            (Some(at), None) => Some(Press::Calls(at)),
            (None, Some(name)) => Some(Press::Opens(name)),
            (None, None) => None,
        })
    };
    let words = |name: &str, value: Option<Value>| match value {
        None => Ok(None),
        Some(Value::String(own)) if own.len() <= MOST_NAME => Ok(Some(own)),
        Some(_) => Err(format!(
            "'{name}' of <{tag}> is a text of at most 200 bytes"
        )),
    };
    // It takes the room that is left in the view, and there is none in these.
    if matches!(&tag[..], "Head" | "Menu" | "Card") && self::diff(&children).is_some() {
        return Err(format!("<Diff> cannot stand in a <{tag}>"));
    }
    // There it can be hidden while the page acts.
    if matches!(&tag[..], "Head" | "Menu" | "Card" | "Under") && has_accounts(&children) {
        return Err(format!("<Accounts> cannot stand in a <{tag}>"));
    }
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
            let press = press(takes("onPress"), takes("opens"))?;
            let shortcut = shortcut(&tag, takes("shortcut"))?;
            let ticked = takes("ticked").map(|own| flag("ticked", Some(own)));
            let ticked = ticked.transpose()?;
            let sign = words("sign", takes("sign"))?;
            if let Some(sign) = &sign
                && super::float::sign(sign).is_none()
            {
                let all = super::float::signs().join(", ");
                return Err(format!("there is no sign '{sign}'. There are: {all}"));
            }
            if shortcut.is_some() && press.is_none() {
                return Err(format!(
                    "'shortcut' of <{tag}> needs 'onPress' or 'opens' beside it"
                ));
            }
            let part = Part::Item {
                id,
                press,
                shortcut,
                sign,
                ticked,
                children,
            };
            (part, "onPress, opens, shortcut, ticked, sign, key")
        }
        "Button" => {
            let Some(press) = press(takes("onPress"), takes("opens"))? else {
                return Err(format!("<{tag}> needs 'onPress' or 'opens'"));
            };
            let shortcut = shortcut(&tag, takes("shortcut"))?;
            let main = flag("main", takes("main"))?;
            only_words(&tag, &children)?;
            let part = Part::Button {
                id,
                press,
                shortcut,
                main,
                children,
            };
            (part, "onPress, opens, main, shortcut, key")
        }
        "Key" => {
            let press = does("onPress", takes("onPress"))?;
            let key = match takes("name") {
                Some(Value::String(name)) if name == "Escape" => Some(ESCAPE),
                name => shortcut(&tag, name)?,
            };
            let (Some(key), Some(press)) = (key, press) else {
                return Err(format!(
                    "<{tag}> needs 'name', one character or \"Escape\", and 'onPress'"
                ));
            };
            (Part::Key { key, press }, "name, onPress, key")
        }
        "Head" => {
            let back = does("onBack", takes("onBack"))?;
            let head = Head {
                scrolled: flag("scrolled", takes("scrolled"))?,
                back,
                children,
            };
            (Part::Head(head), "scrolled, onBack, key")
        }
        "Menu" | "Card" => {
            let name = words("name", takes("name"))?.filter(|name| !name.is_empty());
            let Some(name) = name else {
                return Err(format!(
                    "<{tag}> needs 'name', a text. A part with opens=\"…\" opens it"
                ));
            };
            if !with.seen.floats.borrow_mut().insert(name.clone()) {
                return Err(format!("two menus or cards have the name '{name}'"));
            }
            let (is, has) = match &tag[..] {
                "Menu" => {
                    let filter = words("filter", takes("filter"))?;
                    let filter = filter.map(|filter| super::safe(&filter));
                    let many = flag("many", takes("many"))?;
                    (Is::Menu { filter, many }, "name, filter, many, key")
                }
                _ => (Is::Card, "name, key"),
            };
            if opens_more(&children) {
                return Err(format!("what stands in a <{tag}> cannot open another one"));
            }
            if !only_items(&children) && is != Is::Card {
                return Err(format!(
                    "<{tag}> takes <Item>, and <Section> and <List> with them. For all else there is <Card>"
                ));
            }
            (Part::Float(Float { name, is, children }), has)
        }
        "Field" | "TextArea" => {
            let lines = tag == "TextArea";
            let submit = if lines { "onSubmit" } else { "onEnter" };
            let name = words("name", takes("name"))?.filter(|name| !name.is_empty());
            let placeholder = words("placeholder", takes("placeholder"))?;
            let placeholder = super::safe(&placeholder.unwrap_or_default());
            let shortcut = shortcut(&tag, takes("shortcut"))?;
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
                shortcut,
                lines,
                auto_focus,
                enter,
                text,
            };
            let has = match lines {
                true => "name, placeholder, onSubmit, autoFocus, plain, shortcut, key",
                false => "name, placeholder, onEnter, plain, shortcut, key",
            };
            (part, has)
        }
        // It takes the room that is left, and its keys go by its lines.
        "Diff" if with.seen.diff.replace(true) => {
            return Err("a view has one <Diff>, which can have many files".to_owned());
        }
        "Accounts" if with.seen.accounts.replace(true) => {
            return Err("a view has one <Accounts>".to_owned());
        }
        "Accounts" => (Part::Accounts, "key"),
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
    let mut opens = opening(tag, props.remove("opens"))?;
    let mut shortcut = shortcut(tag, props.remove("shortcut"))?;
    let has_press = events.iter().any(|(event, _)| *event == Event::Press);
    if has_press && opens.is_some() {
        return Err(format!("<{tag}> has 'onPress' or 'opens', not both"));
    }
    if shortcut.is_some() && !has_press && opens.is_none() {
        return Err(format!(
            "'shortcut' of <{tag}> needs 'onPress' or 'opens' beside it"
        ));
    }
    if props.get("disabled") == Some(&Value::Bool(true)) {
        events.retain(|(event, _)| *event == Event::Hover);
        (opens, shortcut) = (None, None);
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
        opens,
        shortcut,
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

fn opens_more(children: &[Part]) -> bool {
    children
        .iter()
        .any(|child| child.opens().is_some() || opens_more(child.inside(true)))
}

fn only_items(children: &[Part]) -> bool {
    children.iter().all(|child| match child {
        Part::Item { .. } | Part::Key { .. } => true,
        Part::Section { children, .. } | Part::List { children } => only_items(children),
        _ => false,
    })
}

/// The name of a menu or a card.
fn opening(tag: &str, value: Option<Value>) -> Result<Option<String>, String> {
    match value {
        None => Ok(None),
        Some(Value::String(name)) => Ok(Some(name)),
        Some(_) => Err(format!(
            "'opens' of <{tag}> is the 'name' of a <Menu> or a <Card>"
        )),
    }
}

/// One character, and none that Kea needs in each view.
fn shortcut(tag: &str, value: Option<Value>) -> Result<Option<char>, String> {
    let Some(value) = value else { return Ok(None) };
    let mut all = value.as_str().unwrap_or_default().chars();
    match (all.next(), all.next()) {
        (Some(key), None) if KEPT.contains(key) => Err(format!(
            "the key '{key}' of <{tag}> is one that Kea needs in each view. These are j, k, q, g, G, and Space"
        )),
        (Some(key), None) if !key.is_control() => Ok(Some(key)),
        _ => Err(format!(
            "a key of <{tag}> is one character, such as \"r\" or \"/\""
        )),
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
        Part::Item {
            ticked: Some(true),
            children,
            ..
        } => {
            let mut all = Vec::new();
            beside(children, &mut all);
            lines.push(format!("✓ {}", all.join("  ")));
        }
        // The other one only takes its place.
        Part::Head(head) if head.scrolled => {}
        Part::Row { children }
        | Part::Item { children, .. }
        | Part::Head(Head { children, .. }) => {
            beside(children, lines);
        }
        Part::Own(own) if own.kind.is_text() => lines.push(line(part)),
        Part::Own(own) => {
            let mut all = Vec::new();
            match own.kind {
                Kind::Row => beside(&own.children, &mut all),
                _ => inside(&own.children, &mut all),
            }
            // Something that one can press, and that is no more than a line, reads as a button.
            if let ([says], true) = (&mut all[..], own.is_pressed()) {
                *says = format!("[{says}]");
            }
            if all.is_empty() {
                all.extend(own.label().map(str::to_owned));
            }
            lines.extend(all);
        }
        // Those who read it hear of the one that is open (`View::says`).
        Part::Space | Part::Key { .. } | Part::Float(_) | Part::Accounts => {}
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

impl Part {
    fn opens(&self) -> Option<&str> {
        match self {
            Part::Item {
                press: Some(Press::Opens(name)),
                ..
            }
            | Part::Button {
                press: Press::Opens(name),
                ..
            } => Some(name),
            Part::Own(own) => own.opens.as_deref(),
            _ => None,
        }
    }

    /// What stands in it. A menu, a card, and a head have a place of their own, and only `with_all` gives theirs.
    fn inside(&self, with_all: bool) -> &[Part] {
        match self {
            Part::Own(Own { children, .. })
            | Part::Item { children, .. }
            | Part::Section { children, .. }
            | Part::List { children }
            | Part::Row { children }
            | Part::Under(Under { children, .. }) => children,
            Part::Diff(diff) => &diff.under,
            Part::Head(Head { children, .. }) | Part::Float(Float { children, .. }) if with_all => {
                children
            }
            _ => &[],
        }
    }
}

impl Press {
    fn does(&self) -> Does<'_> {
        match self {
            Press::Calls(at) => Does::Press(*at),
            Press::Opens(name) => Does::Opens(name),
        }
    }
}

impl Own {
    pub fn is_pressed(&self) -> bool {
        self.hears(Event::Press).is_some() || self.opens.is_some()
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

/// Those that want the keys when they come.
pub fn fields_for_keys(parts: &[Part]) -> Vec<&str> {
    let mut all = Vec::new();
    for part in parts {
        match part {
            Part::Field {
                name,
                auto_focus: true,
                ..
            } => all.push(&name[..]),
            // Below a line, the press on that line gives them.
            Part::Diff(_) => {}
            _ => all.extend(fields_for_keys(part.inside(false))),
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
    /// This key does the same.
    pub shortcut: Option<char>,
    /// Which one of a diff it stands in.
    pub under: Option<usize>,
}

/// What Enter does there, and a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Does<'a> {
    Nothing,
    /// The number of a function in the view.
    Press(u64),
    /// The menu or the card with this name.
    Opens(&'a str),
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
    for part in parts {
        let (id, does, shortcut) = match part {
            Part::Item {
                id,
                press,
                shortcut,
                ..
            } => {
                let does = press.as_ref().map_or(Does::Nothing, Press::does);
                (id, Some(does), shortcut)
            }
            Part::Button {
                id,
                press,
                shortcut,
                ..
            } => (id, Some(press.does()), shortcut),
            Part::Field {
                id,
                name,
                shortcut,
                lines,
                ..
            } => {
                let lines = *lines;
                (id, Some(Does::Types { name, lines }), shortcut)
            }
            Part::Own(own) => {
                let does = own.hears(Event::Press).map(Does::Press);
                let does = does.or_else(|| own.opens.as_deref().map(Does::Opens));
                (&own.id, does, &own.shortcut)
            }
            _ => (&None, None, &None),
        };
        spots.extend(does.map(|does| Spot {
            id: id.as_deref(),
            does,
            shortcut: *shortcut,
            under,
        }));
        match part {
            Part::Diff(diff) => {
                for (nth, own) in diff.unders().enumerate() {
                    find(&own.children, Some(nth), spots);
                }
            }
            _ => find(part.inside(false), under, spots),
        }
    }
}

/// The words of each part that one can press, and its function. Also in what is closed.
#[cfg(test)]
pub fn presses(parts: &[Part]) -> Vec<(String, u64)> {
    let mut all = Vec::new();
    for part in parts {
        let at = match part {
            Part::Button { press, .. } => match press {
                Press::Calls(at) => Some(*at),
                Press::Opens(_) => None,
            },
            Part::Own(own) => own.hears(Event::Press),
            _ => None,
        };
        let says = match part {
            Part::Button { children, .. } => said(children),
            _ => words(part.inside(true)),
        };
        all.extend(at.map(|at| (says, at)));
        all.extend(presses(part.inside(true)));
    }
    all
}

/// What a key does that no spot has.
pub fn key_alone(parts: &[Part], typed: char) -> Option<u64> {
    parts.iter().find_map(|part| match part {
        Part::Key { key, press } if *key == typed => Some(*press),
        _ => key_alone(part.inside(false), typed),
    })
}

/// All fields, also in what is closed: their texts stay. And whether each is a text area.
pub fn fields(parts: &[Part]) -> Vec<(&str, bool)> {
    let mut all = Vec::new();
    for part in parts {
        if let Part::Field { name, lines, .. } = part {
            all.push((&name[..], *lines));
        }
        all.extend(fields(part.inside(true)));
    }
    all
}

pub fn head(parts: &[Part], is_scrolled: bool) -> Option<&Head> {
    let heads = || {
        parts.iter().filter_map(|part| match part {
            Part::Head(head) => Some(head),
            _ => None,
        })
    };
    let other = heads().find(|head| head.scrolled && is_scrolled);
    other.or_else(|| heads().find(|head| !head.scrolled))
}

/// The menu or the card with this name.
pub fn float<'a>(parts: &'a [Part], name: &str) -> Option<&'a Float> {
    parts.iter().find_map(|part| match part {
        Part::Float(float) if float.name == name => Some(float),
        _ => float(part.inside(true), name),
    })
}

/// The names of all menus.
pub fn menus(parts: &[Part]) -> Vec<&str> {
    let mut all = Vec::new();
    for part in parts {
        if let Part::Float(Float {
            name,
            is: Is::Menu { .. },
            ..
        }) = part
        {
            all.push(&name[..]);
        }
        all.extend(menus(part.inside(true)));
    }
    all
}

/// Where a menu begins: at the first item with a tick.
pub fn first_ticked(parts: &[Part]) -> usize {
    fn ticks(parts: &[Part], all: &mut Vec<bool>) {
        for part in parts {
            if let Part::Item { ticked, .. } = part {
                all.push(*ticked == Some(true));
            }
            ticks(part.inside(false), all);
        }
    }
    let mut all = Vec::new();
    ticks(parts, &mut all);
    all.iter().position(|is| *is).unwrap_or(0)
}

/// The items whose words fit, and what they stand in.
pub fn matching(parts: &[Part], fits: &dyn Fn(&str) -> bool) -> Vec<Part> {
    let mut all = Vec::new();
    for part in parts {
        match part {
            Part::Item { children, .. } => {
                let cells: Vec<_> = children.iter().map(line).collect();
                if fits(&cells.join(" ")) {
                    all.push(part.clone());
                }
            }
            Part::Section { title, children } => {
                let children = matching(children, fits);
                if !children.is_empty() {
                    let title = title.clone();
                    all.push(Part::Section { title, children });
                }
            }
            Part::List { children } => {
                let children = matching(children, fits);
                if !children.is_empty() {
                    all.push(Part::List { children });
                }
            }
            _ => {}
        }
    }
    all
}

/// The diff of the view.
pub fn diff(parts: &[Part]) -> Option<&Diff> {
    parts.iter().find_map(|part| match part {
        Part::Diff(own) => Some(&**own),
        _ => diff(part.inside(false)),
    })
}

/// Whether the view says where the name of the account stands.
pub fn has_accounts(parts: &[Part]) -> bool {
    let is = |part: &Part| matches!(part, Part::Accounts) || has_accounts(part.inside(false));
    parts.iter().any(is)
}

/// Whether one of Rune's elements in it is so.
pub fn any(parts: &[Part], is: &dyn Fn(&Own) -> bool) -> bool {
    parts.iter().any(|part| {
        let own = matches!(part, Part::Own(own) if is(own));
        own || any(part.inside(true), is)
    })
}

/// The names of the pictures in it.
pub fn pictures(parts: &[Part]) -> Vec<&str> {
    let mut all = Vec::new();
    for part in parts {
        if let Part::Own(own) = part {
            let src = own.props.get("src").and_then(Value::as_str);
            all.extend(src.filter(|_| own.kind == Kind::Picture));
        }
        all.extend(pictures(part.inside(true)));
    }
    all
}
