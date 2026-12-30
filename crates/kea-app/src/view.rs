//! A pane with the view of a plugin. The server has the code and what the plugin keeps, and says when there is
//! something new. The window draws it, and tells the server which words are there, for `kea pane capture`.

pub mod diff;
mod draw;
mod engine;
mod float;
mod hover;
mod look;
mod parts;
mod picture;
mod process;
pub use process::run;
use process::{Answer as Reply, Ask, Job, Runner, add};
mod still;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use kea_client::{Content, Layout, PaneId, PluginView};
use kea_term::harmless;
use rune::{El, ScrollPos, ScrollSpec, TextEdit, Tx, col, el, memo, row, text};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

use diff::{Holds, Keys};
use draw::{Drawing, key_of};
pub use engine::check;
use engine::{Call, Engine};
use float::{Open, scrolls};
use hover::{Hovers, Over};
use parts::{
    Does, Event, Head, Part, Spot, Texts, any, comes_for_keys, fields, key_alone, menus, spots,
    words,
};
use picture::{Picture, Pictures};
pub use still::still;

use crate::draw::rgb;
use crate::ground;
use crate::layout::{self, EDGE, INNER, TITLE, place};
use crate::leader::Leader;
use crate::link::{Answer, Ended, Wake, about, clean};
use crate::links::Base;
use crate::machine::{HERE, On};
use crate::order::Did;
use crate::panel::step;
use crate::plugin_page::{AccountId, PageId};
use crate::shortcuts::{InDiff, InList};
use crate::theme::Theme;
use crate::window::{FRESH, Hears, Which, Window};

/// The server keeps no more words of a view, in bytes.
const MOST_WORDS: usize = 256 << 10;
/// In one field, in characters.
const MOST_TYPED: usize = 10_000;
/// In a text area: as much as one text of a view, so that it can be shown.
const MOST_WRITTEN: usize = 20_000;
/// A view that gives new names to its fields again and again keeps only those that show.
const MOST_FIELDS: usize = 200;
/// So many programs of one load can end with no draw between. Then only a new load starts one.
const MOST_ENDS: u8 = 3;

/// Where a view stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Where {
    Pane(PaneId),
    /// In the place of the Board, and each account has a view of its own there: its texts and what is open.
    Page(PageId, Option<AccountId>),
}

/// The view of this pane.
pub fn in_pane(pane: On<PaneId>) -> On<Where> {
    pane.machine.on(Where::Pane(pane.id))
}

pub struct View {
    pub id: On<Where>,
    plugin: String,
    /// Of a page. Each question and each press has it, so that they are for the one that the person sees.
    account: Option<String>,
    asks: Asks,
    /// The newest code, and the load that it is from.
    code: Option<(u64, String)>,
    /// What the plugin keeps, and how many times it did.
    state: (u64, String),
    /// What it keeps in memory only. Of another computer only on the page of an account there.
    memory: Arc<str>,
    shows: Shows,
    runner: Runner,
    /// The programs that ended since the last draw.
    ends: u8,
    /// The spot that the keys are on, and its own key. While a menu or a card is open, it is one of those in it.
    at: (usize, Option<String>),
    mark: Mark,
    /// The menu or the card that is open. While there is one, the keys reach nothing else of the view.
    open: Option<Open>,
    /// A press wants that one to close.
    closes: bool,
    /// What a press puts into the clipboard.
    copies: Option<String>,
    /// Something opened, closed, or is another list since the server heard of it.
    is_turned: bool,
    is_scrolled: bool,
    /// Goes up with each draw while somebody writes.
    writes: Cell<u64>,
    /// What presses called, and the texts that each one took out of its fields.
    calls: Vec<(Answer, Texts)>,
    failed: Option<Failed>,
    hovers: Hovers,
    /// By their names. They stay over a load.
    fields: BTreeMap<String, TextEdit>,
    /// The texts that the view drew with.
    texts: Texts,
    pictures: Pictures,
    /// There is one as long as the view has a `<Diff>`.
    diff: Option<diff::Shown>,
    /// The room of it, in points.
    diff_width: f32,
    widths: Rc<Widths>,
    /// A field that came with `autoFocus`, until the window looked at it.
    wants_keys: Option<String>,
    /// What the server knows of it.
    told: Map<String, Value>,
    /// When it asked for fresh data, on the clock of the window.
    refreshed: Option<f64>,
    /// While the key of a link is held.
    pub links: Option<Base>,
}

/// Where a part stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Layer {
    /// In the pane or the page, or in its head.
    View,
    /// In the menu or the card that is open.
    Float,
}

/// What a key of the plugin does.
enum Keyed {
    /// The same as a click on this spot.
    Spot(usize),
    Calls(u64),
}

/// The width that each Markdown got. Its text is laid out for one, which only the layout knows.
#[derive(Default)]
pub struct Widths {
    of: RefCell<HashMap<String, f32>>,
    /// Goes up with each new width, so that Rune draws again.
    changes: Cell<u64>,
}

/// Whether one sees the spot that the keys are on. The first key only shows it, so that Enter does nothing unseen, and
/// a click hides it, so that it is no part of a free design.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Hidden,
    Shown,
    /// The field that somebody wrote in went away, or a command brought the view here. What they still type is for nobody, until a key moves the mark, or
    /// the mouse or another pane is used. Then it is `Hidden` or `Shown` again.
    Lost,
}

/// What went wrong, while the pane shows the newest view.
enum Failed {
    /// What a press did not do, and why.
    Press(String),
    /// It could not take what the version before remembered.
    Memory(String),
    /// So much waited for the view that a press was not taken. An answer does not end this, only a press that is
    /// taken when nothing waits.
    Full,
}

impl Failed {
    /// For the person who looks at the pane.
    fn says(&self) -> String {
        match self {
            Failed::Press(why) => why.clone(),
            Failed::Full => "The view is too busy, so it did not take every press.".to_owned(),
            Failed::Memory(why) => format!(
                "The new version of the view cannot take what the old one remembered, so it began again without that: {why}"
            ),
        }
    }
}

/// What the window asks the server about a view. `Never` and `Knows` become `Waits`, and that becomes `Knows`, or
/// `Never` when the connection ends.
enum Asks {
    Never,
    /// `of`: what the server had then. When that is another one, the window asks again.
    Waits {
        of: Option<PluginView>,
        answer: Answer,
    },
    Knows {
        of: Option<PluginView>,
    },
}

/// Each can become each other one, with what the server answers or with a press.
enum Shows {
    Nothing,
    /// There is no view, and the server says why.
    Gone(String),
    Drawn(Drawn),
    /// The newest does not work. `before`: what the pane showed until then goes on.
    Wrong {
        why: String,
        before: Option<Drawn>,
    },
}

struct Drawn {
    parts: Vec<Part>,
    /// No other one has it, so Rune knows when to draw again.
    number: u64,
}

/// In place of what the field has. It keeps the keys, and one goes on at the end.
fn write_in(field: &mut TextEdit, text: &str) {
    let focused = field.focused;
    *field = TextEdit::new(text);
    field.set_selection(text.len(), text.len());
    field.focused = focused;
}

impl View {
    pub fn new(id: On<Where>, plugin: String) -> View {
        View {
            id,
            plugin,
            account: None,
            asks: Asks::Never,
            code: None,
            state: (0, "null".to_owned()),
            memory: "null".into(),
            shows: Shows::Nothing,
            runner: Runner::Off,
            ends: 0,
            at: (0, None),
            mark: Mark::Hidden,
            open: None,
            closes: false,
            copies: None,
            is_turned: false,
            is_scrolled: false,
            writes: Cell::new(0),
            calls: Vec::new(),
            failed: None,
            hovers: Hovers::default(),
            fields: BTreeMap::new(),
            texts: Texts::new(),
            pictures: Pictures::new(),
            diff: None,
            diff_width: 0.0,
            widths: Rc::default(),
            wants_keys: None,
            told: Map::new(),
            refreshed: None,
            links: None,
        }
    }

    #[cfg(test)]
    pub fn busy(&self) -> bool {
        self.runner.busy() || self.diff.as_ref().is_some_and(diff::Shown::reads)
    }

    #[cfg(test)]
    pub fn spot(&self) -> usize {
        self.at.0
    }

    fn parts(&self) -> &[Part] {
        drawn(&self.shows)
    }

    pub fn head(&self) -> Option<&Head> {
        parts::head(self.parts(), self.is_scrolled)
    }

    /// Those of the view, and then those of the head that shows.
    fn spots(&self) -> Vec<Spot<'_>> {
        all_spots(&self.shows, self.is_scrolled)
    }

    /// What the keys can go to now.
    fn reached(&self) -> Vec<Spot<'_>> {
        match &self.open {
            Some(open) => spots(&open.float.children),
            None => self.spots(),
        }
    }

    fn layer(&self) -> Layer {
        match self.open {
            Some(_) => Layer::Float,
            None => Layer::View,
        }
    }

    /// The head goes first.
    fn keyed(&self, typed: char) -> Option<Keyed> {
        let all = self.reached();
        let (head, parts) = match &self.open {
            Some(open) => (&[][..], &open.float.children[..]),
            None => (
                self.head().map_or(&[][..], |head| &head.children),
                self.parts(),
            ),
        };
        let first = spots(parts).len();
        let spot = (first..all.len())
            .chain(0..first)
            .find(|nth| all[*nth].shortcut == Some(typed));
        spot.map(Keyed::Spot).or_else(|| {
            let alone = key_alone(head, typed).or_else(|| key_alone(parts, typed));
            alone.map(Keyed::Calls)
        })
    }

    /// Of the spot that the keys are on.
    fn key_at(&self) -> String {
        key_of(self.id, self.layer(), self.at.0, self.at.1.as_deref())
    }

    fn opener(&self) -> Option<usize> {
        self.open.as_ref().map(Open::opener)
    }

    /// What the keys scroll.
    fn scrolls(&self) -> String {
        match self.layer() {
            Layer::View => key(self.id),
            Layer::Float => scrolls(self.id),
        }
    }

    /// What tells the server which view it is.
    fn named(&self) -> Map<String, Value> {
        match self.id.id {
            Where::Pane(pane) => about(pane),
            Where::Page(..) => {
                let mut named = Map::from_iter([("plugin".to_owned(), json!(self.plugin))]);
                if let Some(account) = &self.account {
                    named.insert("account".to_owned(), json!(account));
                }
                named
            }
        }
    }

    /// `known`: what the server has now. What to ask it, if anything.
    fn wants(&self, known: Option<&PluginView>) -> Option<Map<String, Value>> {
        let is_known = match &self.asks {
            Asks::Never => false,
            Asks::Waits { .. } => true,
            Asks::Knows { of } => of.as_ref() == known,
        };
        if is_known {
            return None;
        }
        let mut args = self.named();
        if let Some((load, _)) = &self.code {
            args.insert("has".to_owned(), json!(load));
        }
        let is_for_here = self.id.machine == HERE || self.account.is_some();
        if known.is_some_and(|known| known.memory) && is_for_here {
            args.insert("memory".to_owned(), json!(true));
        }
        Some(args)
    }

    /// Whether to ask for fresh data now, and when to do it next.
    fn refresh(&mut self, every: u64, now: f64) -> (bool, f64) {
        let next = |asked: f64| asked + every as f64;
        let is_old = self.refreshed.is_none_or(|asked| now >= next(asked));
        if is_old {
            self.refreshed = Some(now);
        }
        (is_old, next(self.refreshed.unwrap_or(now)))
    }

    /// Takes what came. Whether there is something to draw, and what to tell the server.
    /// `has`: what the pictures of all views need.
    fn take(
        &mut self,
        numbers: &mut u64,
        has: usize,
        wake: &Wake,
        calls: &mut Vec<(Call, Texts)>,
    ) -> bool {
        let mut is_new = std::mem::take(&mut self.is_turned);
        while let Some(answer) = self.runner.take() {
            self.answered(answer, numbers, calls, wake);
            self.go_on(wake);
            is_new = true;
        }
        if let Asks::Waits { answer, .. } = &mut self.asks
            && let Some(ended) = answer.take()
        {
            self.received(ended, wake);
            is_new = true;
        }
        // Each letter draws the view again.
        if matches!(self.runner, Runner::Idle(_) | Runner::Busy(..))
            && self
                .fields
                .iter()
                .any(|(name, typed)| self.texts.get(name) != Some(&typed.text))
        {
            self.queue(Job::Draw, wake);
        }
        if picture::take(&mut self.pictures, has, wake) {
            *numbers += 1;
            if let Shows::Drawn(drawn)
            | Shows::Wrong {
                before: Some(drawn),
                ..
            } = &mut self.shows
            {
                drawn.number = *numbers;
            }
            is_new = true;
        }
        let mut failed = None;
        let mut unsent = Vec::new();
        self.calls.retain_mut(|(call, took)| match call.take() {
            None => true,
            Some(Ended::Did(_)) => false,
            Some(Ended::Refused(why)) => {
                failed = Some(Failed::Press(clean(&why.why)));
                unsent.push(std::mem::take(took));
                false
            }
            Some(Ended::Lost) => {
                let why = "The connection ended, so nobody knows if it was done.";
                failed = Some(Failed::Press(why.to_owned()));
                false
            }
        });
        if failed.is_some() {
            (self.failed, is_new) = (failed, true);
        }
        for took in unsent {
            self.give_back(took, wake);
        }
        is_new
    }

    /// What was in the fields before a press that did nothing. A field that has a new text keeps that.
    fn give_back(&mut self, took: Texts, wake: &Wake) {
        for (name, text) in took {
            let typed = self.fields.entry(name).or_insert_with(|| TextEdit::new(""));
            if typed.text.is_empty() {
                write_in(typed, &text);
            }
        }
        self.queue(Job::Draw, wake);
    }

    fn received(&mut self, ended: Ended, wake: &Wake) {
        let Asks::Waits { of, .. } = &mut self.asks else {
            return;
        };
        let of = of.take();
        self.asks = match ended {
            Ended::Lost => Asks::Never,
            _ => Asks::Knows { of },
        };
        match ended {
            Ended::Lost => (),
            Ended::Refused(why) => self.gone(clean(&why.why)),
            Ended::Did(result) => {
                let text = |name: &str| Some(result.get(name)?.as_str()?.to_owned());
                let number = |name: &str| result.get(name).and_then(Value::as_u64);
                let (Some(load), Some(kept), Some(state)) =
                    (number("load"), number("kept"), text("state"))
                else {
                    return self.gone("This needs a newer Kea.".to_owned());
                };
                // An ended one starts again with a new state or load, not with the same again.
                if matches!(self.runner, Runner::Ended)
                    && self.state.0 == kept
                    && self.code.as_ref().is_some_and(|(old, _)| *old == load)
                {
                    return;
                }
                if let Some(code) = text("code") {
                    self.code = Some((load, code));
                    self.failed = None;
                    self.ends = 0;
                    self.pictures.clear();
                }
                self.state = (kept, state);
                self.memory = text("memory").map_or("null".into(), Arc::from);
                self.queue(Job::Draw, wake);
            }
        }
    }

    fn gone(&mut self, why: String) {
        self.shows = Shows::Gone(why);
        self.code = None;
        self.memory = "null".into();
        self.runner = Runner::Off;
    }

    fn typed(&self) -> Texts {
        self.fields
            .iter()
            .map(|(name, typed)| (name.clone(), typed.text.clone()))
            .collect()
    }

    /// Sends it now, or lets it wait behind what the program does.
    fn queue(&mut self, job: Job, wake: &Wake) {
        match &mut self.runner {
            Runner::Busy(_, waiting) => {
                if !add(waiting, job) {
                    self.failed = Some(Failed::Full);
                }
            }
            Runner::Idle(_) => {
                if matches!(job, Job::Event { .. }) && matches!(self.failed, Some(Failed::Full)) {
                    self.failed = None;
                }
                self.send(job, wake);
            }
            // Nothing has the functions of the picture: a press on it changes nothing.
            Runner::Off | Runner::Ended => {
                if matches!(job, Job::Draw) {
                    self.send(job, wake);
                }
            }
        }
    }

    /// Sends the next job that waits.
    fn go_on(&mut self, wake: &Wake) {
        while let Some(job) = self.runner.next() {
            if self.send(job, wake) {
                return;
            }
        }
    }

    /// Builds the job from what the window has now. False: there is nothing to send.
    fn send(&mut self, job: Job, wake: &Wake) -> bool {
        let ask = match job {
            Job::Draw => {
                let Some((load, code)) = &self.code else {
                    return false;
                };
                if self.ends >= MOST_ENDS {
                    return false;
                }
                self.texts = self.typed();
                Ask::Draw {
                    load: *load,
                    code: code.clone(),
                    state: self.state.1.clone(),
                    memory: self.memory.clone(),
                    texts: self.texts.clone(),
                }
            }
            Job::Event { at, arg, may } => Ask::Event {
                at,
                arg,
                may,
                texts: self.typed(),
            },
            Job::Shown => Ask::Shown,
        };
        if let Err(why) = self.runner.send(ask, wake) {
            self.runner = Runner::Ended;
            self.wrong(why);
        }
        true
    }

    fn wrong(&mut self, why: String) {
        let before = match std::mem::replace(&mut self.shows, Shows::Nothing) {
            Shows::Drawn(drawn) => Some(drawn),
            Shows::Wrong { before, .. } => before,
            Shows::Nothing | Shows::Gone(_) => None,
        };
        self.shows = Shows::Wrong { why, before };
    }

    fn answered(
        &mut self,
        reply: Reply,
        numbers: &mut u64,
        calls: &mut Vec<(Call, Texts)>,
        wake: &Wake,
    ) {
        match reply {
            Reply::Ended(why) => {
                self.ends = self.ends.saturating_add(1);
                self.wrong(why);
            }
            Reply::Wrong { why, ended } => {
                self.ends = self.ends.saturating_add(u8::from(ended));
                self.wrong(why);
            }
            Reply::Shown => (),
            Reply::Drawn {
                parts,
                memory,
                replaces,
            } => {
                // What happened on the old picture meanwhile goes to the old program first. The new one is then drawn
                // again, with what the old one remembers of it.
                if replaces
                    && let Runner::Busy(_, waiting) = &self.runner
                    && waiting.iter().any(|one| matches!(one, Job::Event { .. }))
                {
                    return self.queue(Job::Draw, wake);
                }
                self.ends = 0;
                *numbers += 1;
                self.wants_keys = comes_for_keys(self.parts(), &parts);
                if parts::diff(&parts).is_some() {
                    self.is_scrolled = false;
                }
                self.shows = Shows::Drawn(Drawn {
                    parts,
                    number: *numbers,
                });
                if let Some(why) = memory {
                    self.failed = Some(Failed::Memory(why));
                }
                self.keep_open();
                self.keep_spot();
                self.keep_fields();
                self.keep_pictures();
                self.queue(Job::Shown, wake);
            }
            Reply::Event { result, texts } => {
                self.queue(Job::Draw, wake);
                match result {
                    Ok(did) => {
                        if !matches!(self.failed, Some(Failed::Full)) {
                            self.failed = None;
                        }
                        self.closes |= did.closes;
                        // It can have words of others, such as the name of a branch.
                        let copies = did.copies.map(|text| safe_lines(&text));
                        self.copies = copies.or(self.copies.take());
                        let empty = did.set.iter().filter(|(_, text)| text.is_empty());
                        let took: Texts = empty
                            .filter_map(|(name, _)| Some((name.clone(), texts.get(name)?.clone())))
                            .collect();
                        calls.extend(did.calls.into_iter().map(|call| (call, took.clone())));
                        for (name, text) in did.set {
                            let typed = self
                                .fields
                                .entry(name.clone())
                                .or_insert_with(|| TextEdit::new(""));
                            // A later letter belongs to the person, not to this old answer.
                            if typed.text != texts.get(&name).map_or("", String::as_str) {
                                continue;
                            }
                            // A field of one line that shows it takes the line breaks away (`keep_fields`).
                            let text: String =
                                safe_lines(&text).chars().take(MOST_WRITTEN).collect();
                            write_in(typed, &text);
                        }
                    }
                    Err(why) => self.failed = Some(Failed::Press(why)),
                }
            }
        }
    }

    /// Each field has a text, also one in a card that is closed.
    fn keep_fields(&mut self) {
        let shown = fields(self.parts()).into_iter();
        let shown = shown.map(|(name, lines)| (name.to_owned(), lines));
        let shown: Vec<_> = shown.collect();
        if self.fields.len() > MOST_FIELDS {
            self.fields
                .retain(|name, _| shown.iter().any(|(shown, _)| shown == name));
        }
        for (name, lines) in shown {
            self.texts.entry(name.clone()).or_default();
            let typed = self.fields.entry(name).or_insert_with(|| TextEdit::new(""));
            // `setField` can give a text before the view shows which kind of field it is.
            if !lines && (typed.text.contains('\n') || typed.text.chars().count() > MOST_TYPED) {
                let text: String = safe(&typed.text).chars().take(MOST_TYPED).collect();
                *typed = TextEdit::new(&text);
                typed.set_selection(text.len(), text.len());
            }
        }
    }

    /// Only those that show need memory.
    fn keep_pictures(&mut self) {
        let shown = parts::pictures(self.parts());
        let shown: Vec<_> = shown.into_iter().map(str::to_owned).collect();
        self.pictures.retain(|name, _| shown.contains(name));
    }

    /// Whether something in it moves when it comes or goes.
    fn moves(&self) -> bool {
        any(self.parts(), &|own| own.moves())
    }

    /// The keys do nothing here, also no leader.
    pub fn is_lost(&self) -> bool {
        self.mark == Mark::Lost
    }

    /// The keys stay on the same item, also when others came before it.
    fn keep_spot(&mut self) {
        let (nth, key) = &self.at;
        let spots = self.reached();
        let same = (key.as_deref()).and_then(|key| spots.iter().position(|s| s.id == Some(key)));
        let nth = same.unwrap_or_else(|| (*nth).min(spots.len().saturating_sub(1)));
        let key = spots.get(nth).and_then(|spot| spot.id).map(str::to_owned);
        self.at = (nth, key);
    }

    fn choose(&mut self, nth: usize) {
        self.at = (nth, None);
        self.keep_spot();
    }

    /// For `plugin.shows`, when it is something new.
    fn says(&mut self) -> Option<Map<String, Value>> {
        if self.runner.busy() {
            return None;
        }
        let (load, _) = self.code.as_ref()?;
        let mut args = self.named();
        args.insert("load".to_owned(), json!(load));
        args.insert("kept".to_owned(), json!(self.state.0));
        let (name, mut says) = match &self.shows {
            Shows::Wrong { why, .. } => ("wrong", why.clone()),
            _ => ("words", words(self.parts())),
        };
        if let Some(why) = self.diff.as_ref().and_then(diff::Shown::wrong) {
            says = format!("{says}\nThe diff: {}", safe(why));
        }
        if let Some(open) = self.open.as_ref().filter(|_| name == "words") {
            let filter = open.filter().filter(|typed| !typed.is_empty());
            let filter = filter.map_or(String::new(), |typed| format!(", with '{typed}'"));
            let (name, inside) = (&open.float.name, words(&open.float.children));
            says = format!("{says}\nOpen: {}{filter}\n{inside}", safe(name));
        }
        // Else the agent that wrote it hears nothing of it.
        if let Some(why) = self.failed.as_ref().filter(|_| name == "words") {
            says.truncate(says.floor_char_boundary(MOST_WORDS / 2));
            let why = match why {
                Failed::Press(why) => format!("The last press did not work: {why}"),
                Failed::Memory(_) | Failed::Full => why.says(),
            };
            says = format!("{says}\n{}", safe(&why));
        }
        says.truncate(says.floor_char_boundary(MOST_WORDS));
        args.insert(name.to_owned(), json!(says));
        if args == self.told {
            return None;
        }
        self.told.clone_from(&args);
        Some(args)
    }

    /// What stands at the bottom of the pane.
    pub fn notice(&self) -> Option<String> {
        match &self.shows {
            Shows::Wrong { why, before } => {
                let goes_on = match before {
                    Some(_) => " This is what it showed before.",
                    None => "",
                };
                let plugin = &self.plugin;
                Some(safe(&format!(
                    "The view does not work: {why}.{goes_on} When it is mended: kea plugin load {plugin}"
                )))
            }
            _ => self.failed.as_ref().map(|failed| safe(&failed.says())),
        }
    }

    /// With its head above it in a pane. A page has it in its bar. `is_active`: the keys go to this pane. `typing`: the
    /// field that somebody writes in.
    pub fn view<S: Holds>(
        &self,
        s: &S,
        is_active: bool,
        typing: Option<&str>,
        theme: &Theme,
    ) -> El {
        let head = match self.id.id {
            Where::Pane(_) => self.head_line(is_active, typing, theme),
            Where::Page(..) => None,
        };
        let all = col().w_full().h_full().children(head);
        let body = col().key(key(self.id)).w_full().grow(1.0).min_h(0.0);
        let Some(rows) = self.rows(s, is_active, typing, theme) else {
            return all.child(match &self.shows {
                Shows::Gone(why) => {
                    let says = text(safe(why)).font(theme.font).color(rgb(theme.quiet));
                    body.px(EDGE).py(EDGE).child(says.wrap().w_full())
                }
                _ => body,
            });
        };
        let body = body.child(rows);
        // A diff takes the room that is left, and scrolls itself.
        let body = match self.diff {
            Some(_) => body,
            None => body.scroll(ScrollSpec::default()),
        };
        let pane = self.id;
        let body = match parts::head(self.parts(), true).is_some_and(|head| head.scrolled) {
            true => {
                body.on_scroll_offset_state(move |s: &mut Window, at: ScrollPos, tx: &mut Tx| {
                    let is_scrolled = at.offset[1] > 0.5;
                    match s.view_mut(pane) {
                        Some(view) if view.is_scrolled != is_scrolled => view.scrolled(is_scrolled),
                        _ => tx.live_only(),
                    }
                })
            }
            false => body,
        };
        let hears = any(self.parts(), &|own| own.hears(Event::Hover).is_some());
        all.child(if hears { hovered(body, pane) } else { body })
    }

    pub fn has_accounts(&self) -> bool {
        parts::has_accounts(self.parts())
    }

    /// As high as all of it, for a picture.
    fn whole<S: Holds>(&self, s: &S, theme: &Theme) -> El {
        let all = col().key(format!("{}-whole", key(self.id))).w_full();
        let all = all.children(self.head_line(false, None, theme));
        all.children(self.rows(s, false, None, theme))
    }

    fn rows<S: Holds>(
        &self,
        s: &S,
        is_active: bool,
        typing: Option<&str>,
        theme: &Theme,
    ) -> Option<El> {
        let (Shows::Drawn(drawn)
        | Shows::Wrong {
            before: Some(drawn),
            ..
        }) = &self.shows
        else {
            return None;
        };
        let at = self.at_in_view(is_active);
        let switch = (self.has_accounts().then(|| s.switch(self.id))).flatten();
        let rows = || {
            let mut drawing = Drawing {
                switch: switch.clone(),
                diffs: &|own, drawing, first| diff::draw(s, own, drawing, first),
                ..self.drawing(Layer::View, at, typing, theme)
            };
            // What is there when the pane shows does not come: only what changes later moves.
            let rows = col().w_full().mount_whole();
            let rows = match self.diff {
                Some(_) => rows.h_full(),
                None => rows,
            };
            rows.children(drawing.all(&drawn.parts))
        };
        // Always in a memo: without one, each element would be another one for Rune, and a drag would end.
        let version = (self.version(at, typing, theme), switch.clone());
        Some(memo(format!("{}-rows", key(self.id)), version, rows))
    }

    /// The words and buttons of the head that shows, for the bar of a page.
    pub fn head_view(&self, is_active: bool, typing: Option<&str>, theme: &Theme) -> Option<El> {
        let head = self.head()?;
        let at = self.at_in_view(is_active);
        let version = (self.version(at, typing, theme), self.is_scrolled);
        let line = || {
            let mut drawing = self.drawing(Layer::View, at, typing, theme);
            drawing.count = spots(self.parts()).len();
            drawing.head(head)
        };
        let line = memo(format!("{}-head", key(self.id)), version, line);
        Some(row().grow(1.0).min_w(0.0).child(line))
    }

    /// The same as the first row of a pane.
    fn head_line(&self, is_active: bool, typing: Option<&str>, theme: &Theme) -> Option<El> {
        let head = self.head_view(is_active, typing, theme)?;
        let line = row().w_full().h(TITLE).px(INNER).items_center();
        Some(ground::edged(
            line.child(head),
            [false, false, true, false],
            theme,
        ))
    }

    fn at_in_view(&self, is_active: bool) -> Option<usize> {
        let is_in_lines = (self.diff.as_ref()).is_some_and(|diff| diff.keys() == Keys::Lines);
        let shows = is_active && self.mark == Mark::Shown && self.open.is_none() && !is_in_lines;
        shows.then_some(self.at.0)
    }

    /// Whether Rune has to draw the parts again.
    fn version<'a>(
        &self,
        at: Option<usize>,
        typing: Option<&str>,
        theme: &'a Theme,
    ) -> impl Hash + use<'a> {
        let number = match &self.shows {
            Shows::Drawn(drawn)
            | Shows::Wrong {
                before: Some(drawn),
                ..
            } => drawn.number,
            _ => 0,
        };
        let font = (theme.font.size.to_bits(), theme.font.family);
        // The caret moves also when no letter changes, so then it is always a new one.
        let writes = typing.map(|_| {
            self.writes.set(self.writes.get() + 1);
            self.writes.get()
        });
        let at = (at, self.opener());
        let lines = self.diff.as_ref().map(diff::Shown::changes);
        let widths = self.widths.changes.get();
        let links = self.links.clone();
        (
            number,
            at,
            font,
            &theme.colours,
            writes,
            lines,
            widths,
            links,
        )
    }

    fn drawing<'a>(
        &'a self,
        layer: Layer,
        at: Option<usize>,
        typing: Option<&'a str>,
        theme: &'a Theme,
    ) -> Drawing<'a> {
        Drawing {
            pane: self.id,
            layer,
            menus: menus(self.parts()),
            at,
            opener: self.opener().filter(|_| layer == Layer::View),
            theme,
            links: self.links.as_ref(),
            pictures: &self.pictures,
            typing: typing.and_then(|name| Some((name, self.fields.get(name)?))),
            widths: &self.widths,
            count: 0,
            sides: INNER,
            // As the diffs.
            switch: None,
            // Only the view itself has one.
            diffs: &|_, _, _| el(),
        }
    }

    /// The other head can show now.
    fn scrolled(&mut self, is_scrolled: bool) {
        self.is_scrolled = is_scrolled;
        self.keep_open();
        self.keep_spot();
    }
}

fn hovered(part: El, pane: On<Where>) -> El {
    part.on_pointer_move_local(move |s: &mut Window, _, tx| s.moved_over_view(pane, tx))
        // The mouse can go out of the pane with one move.
        .on_hover_change(move |s: &mut Window, _, tx| s.moved_over_view(pane, tx))
}

fn drawn(shows: &Shows) -> &[Part] {
    match shows {
        Shows::Drawn(drawn)
        | Shows::Wrong {
            before: Some(drawn),
            ..
        } => &drawn.parts,
        _ => &[],
    }
}

/// Those of the view, and then those of the head that shows.
fn all_spots(shows: &Shows, is_scrolled: bool) -> Vec<Spot<'_>> {
    let parts = drawn(shows);
    let mut all = spots(parts);
    let head = parts::head(parts, is_scrolled);
    all.extend(head.iter().flat_map(|head| spots(&head.children)));
    all
}

/// What scrolls.
fn key(of: On<Where>) -> String {
    match of.id {
        Where::Pane(pane) => format!("view-{}-{}", of.machine.0, pane.0),
        Where::Page(page, account) => format!("view-{}-{page:?}-{account:?}", of.machine.0),
    }
}

/// A long one, with its lines, and nothing in it that a program could obey.
fn safe_lines(text: &str) -> String {
    let lines = text.split('\n');
    let lines = lines.map(|line| harmless(&line.replace('\t', "    ")));
    lines.collect::<Vec<_>>().join("\n")
}

/// A text of a plugin, on one line, that nothing obeys.
fn safe(text: &str) -> String {
    harmless(&text.replace(['\n', '\t'], " "))
}

impl Window {
    /// The view in this pane of the shown tab, or on this page.
    pub fn view_in(&self, pane: On<Where>) -> Option<&View> {
        self.views.iter().find(|view| view.id == pane)
    }

    pub fn has_view(&self, pane: On<PaneId>) -> bool {
        let pane = self.shown_pane(pane);
        pane.is_some_and(|pane| matches!(pane.content, Content::View(_)))
    }

    /// The view that has the keys.
    pub fn focused_view(&self) -> Option<On<Where>> {
        match self.shown_page() {
            Some(Which::Plugin(page)) => Some(self.on_page(page)),
            _ => self
                .focus()
                .filter(|pane| self.has_view(*pane))
                .map(in_pane),
        }
    }

    /// Keeps the views of the shown tab up to date, or that of the shown page. Another one stays as it is, and asks when
    /// it shows again.
    pub fn take_views(&mut self, now: f64, tx: &mut Tx) -> bool {
        let shown = self.shown_views();
        let mut views = std::mem::take(&mut self.views);
        views.retain(|view| self.still_has(view));
        for (id, plugin) in &shown {
            if !views.iter().any(|view| view.id == *id) {
                let mut view = View::new(*id, plugin.clone());
                view.account = self.account_of(id.id).map(str::to_owned);
                views.push(view);
            }
        }
        let mut is_new = false;
        let mut wakes: Option<f64> = None;
        let mut closing = Vec::new();
        let mut copies = None;
        let focus = self.focused_view();
        for nth in 0..views.len() {
            let pictures = views.iter().map(|view| picture::size(&view.pictures)).sum();
            let view = &mut views[nth];
            let moved = view.moves();
            let mut calls = Vec::new();
            let mut changed = view.take(
                &mut self.view_numbers,
                pictures,
                &self.changes.wake,
                &mut calls,
            );
            changed |= view.follow_diff(&self.changes.wake, tx);
            for (Call { command, args }, took) in calls {
                let mut asks = view.named();
                asks.insert("command".to_owned(), json!(command));
                asks.insert("args".to_owned(), json!(Value::from(args).to_string()));
                // Else it is lost on the way, and nobody knows if it was done.
                let machine = view.id.machine;
                let is_there = self.machines[machine.0].server.now().is_some();
                let press = || self.call("plugin.press", machine, None, asks);
                match is_there.then(press).flatten() {
                    Some(answer) => view.calls.push((answer, took)),
                    None => {
                        view.failed = Some(Failed::Press("Not connected.".to_owned()));
                        view.give_back(took, &self.changes.wake);
                    }
                }
            }
            is_new |= changed;
            if std::mem::take(&mut view.closes) {
                closing.push(view.id);
            }
            if let Some(text) = view.copies.take() {
                let of = match view.id.id {
                    Where::Pane(pane) => Some(view.id.machine.on(pane)),
                    Where::Page(..) => None,
                };
                copies = Some((of, text));
            }
            // Rune moves only what an input changed, and this came from the server.
            if changed && (moved || view.moves()) {
                tx.animated();
            }
            if view.mark == Mark::Lost && focus != Some(view.id) {
                view.mark = Mark::Hidden;
            }
            if changed && let Some(says) = view.says() {
                self.call("plugin.shows", view.id.machine, None, says);
            }
            // One whose plugin went asks once more, and its program ends with the answer.
            let is_gone = match view.id.id {
                Where::Pane(_) => false,
                Where::Page(page, _) => !self.plugin_page(page).is_there,
            };
            if !is_gone && !shown.iter().any(|(id, _)| *id == view.id) {
                continue;
            }
            // One that is away gives no answer. Its state comes again with the connection.
            let Some(work) = self.machines[view.id.machine.0].server.now() else {
                continue;
            };
            let known = work.views.iter().find(|known| known.plugin == view.plugin);
            if let Some(args) = view.wants(known)
                && let Some(answer) = self.call("plugin.view", view.id.machine, None, args)
            {
                let of = known.cloned();
                view.asks = Asks::Waits { of, answer };
            }
            if let Some(every) = known.and_then(|known| known.every) {
                let (is_old, next) = view.refresh(every, now);
                if is_old {
                    self.call("plugin.fresh", view.id.machine, None, view.named());
                }
                wakes = Some(wakes.map_or(next, |first| first.min(next)));
            }
            let machine = view.id.machine;
            let named = view.named();
            if let Some(shown) = &mut view.diff
                && let Some(asks) = shown.wants(named)
                && let Some(answer) = self.call("plugin.answer", machine, None, asks)
            {
                shown.asked(answer);
            }
            if let Some(name) = picture::next(&view.pictures, &parts::pictures(view.parts())) {
                let name = name.to_owned();
                let mut args = view.named();
                args.insert("name".to_owned(), json!(name));
                if let Some(answer) = self.call("plugin.picture", machine, None, args) {
                    view.pictures.insert(name, Picture::Waits(answer));
                }
            }
        }
        self.views = views;
        if let Some((of, text)) = copies {
            self.copy_and_say(text, of, None, tx);
        }
        if let Some(next) = wakes {
            tx.wake_at_key(FRESH, next);
        }
        for id in closing {
            self.close_float(id);
        }
        self.keep_typing();
        self.keep_float();
        // First, because it knows better where: below the lines that somebody pressed.
        self.open_field(tx);
        self.give_keys();
        is_new
    }

    /// Never from somebody who writes, and not to a pane without the keys.
    fn give_keys(&mut self) {
        let focus = self.focused_view();
        let free = matches!(self.hears, Hears::Leader(_));
        let wants = self.views.iter_mut().find_map(|view| {
            let name = view.wants_keys.take()?;
            let is_free = free && view.open.is_none() && view.mark != Mark::Lost;
            let is_its = is_free && focus == Some(view.id);
            is_its.then_some((view.id, name))
        });
        let Some((pane, name)) = wants else {
            return;
        };
        self.hear(Hears::Field(pane, name.clone()));
        if let Some(typed) = self.field_of_view(pane, &name) {
            typed.focused = true;
        }
    }

    fn shown_views(&self) -> Vec<(On<Where>, String)> {
        if let Some(Which::Plugin(page)) = self.shown_page() {
            return vec![(self.on_page(page), self.plugin_page(page).plugin.clone())];
        }
        let places = self
            .tab()
            .map(|tab| place(&tab.layout, layout::Rect::default()));
        let panes = places.into_iter().flat_map(|places| places.panes);
        let views = panes.filter_map(|(pane, _)| match &pane.content {
            Content::View(view) => Some((in_pane(self.on(pane)), view.plugin.clone())),
            _ => None,
        });
        views.collect()
    }

    /// What it remembers stays while a person looks at another tab, or closed the page.
    fn still_has(&self, view: &View) -> bool {
        fn has(layout: &Layout, id: PaneId, view: &View) -> bool {
            match layout {
                Layout::Pane(pane) => {
                    let is_it = |of: &kea_client::View| of.plugin == view.plugin;
                    pane.id == id && matches!(&pane.content, Content::View(of) if is_it(of))
                }
                Layout::Split { parts, .. } => parts.iter().any(|part| has(&part.layout, id, view)),
            }
        }
        let id = match view.id.id {
            Where::Pane(id) => id,
            // The one from before the window knew an account.
            Where::Page(page, None) => return self.plugin_page(page).chosen.is_none(),
            Where::Page(_, Some(_)) => return true,
        };
        let Some(work) = self.machines[view.id.machine.0].server.last() else {
            return true;
        };
        let mut tabs = work.projects.iter().flat_map(|project| &project.tabs);
        tabs.any(|tab| has(&tab.layout, id, view))
    }

    fn view_mut(&mut self, pane: On<Where>) -> Option<&mut View> {
        self.views.iter_mut().find(|view| view.id == pane)
    }

    /// A key while such a pane has the keys.
    pub fn view_hears(&mut self, pane: On<Where>, did: &Did, tx: &mut Tx) {
        let key = match did {
            Did::Key(key) => Some(key),
            Did::Text(_) | Did::Paste(_) | Did::Chose(_) => None,
        };
        let does = key.and_then(|key| self.shortcuts.now.in_card(key));
        let of_diff = key.and_then(|key| self.shortcuts.now.in_diff(key));
        let types = key.and_then(kea_term::Key::types);
        let line = f64::from(self.theme.font.line_height);
        let is_held = tx.key_repeat();
        let Some(view) = self.view_mut(pane) else {
            return;
        };
        if view.mark == Mark::Lost {
            // Somebody can still be writing. Of the letters, only those that go one further, such as j, end this.
            let jumps = of_diff.is_some_and(InDiff::is_jump);
            let jumps = jumps && view.diff.is_some() && view.open.is_none();
            match does {
                _ if jumps => view.mark = Mark::Hidden,
                Some(InList::Next | InList::Previous) => view.mark = Mark::Hidden,
                Some(does)
                    if types.is_none()
                        && !matches!(does, InList::Take | InList::TakeBeside | InList::Close) =>
                {
                    view.mark = Mark::Hidden;
                }
                _ => return,
            }
        }
        let has_diff = view.diff.is_some() && view.open.is_none();
        let closes = does == Some(InList::Close) && !(has_diff && view.is_in_diff());
        // What is open closes first, or the way back of the diff goes, or then that of the head.
        if closes && !is_held && self.view_closes(pane, tx) {
            return;
        }
        if has_diff && self.diff_hears(pane, did, tx) {
            return;
        }
        let Some(view) = self.view_mut(pane) else {
            return;
        };
        // The keys of the person and of Kea go first.
        if does.is_none()
            && !(has_diff && of_diff.is_some())
            && !is_held
            && let Some(keyed) = types.and_then(|typed| view.keyed(typed))
        {
            self.is_by_key = true;
            return match keyed {
                Keyed::Spot(nth) => self.press_spot(pane, nth, tx),
                Keyed::Calls(at) => self.view_event(pane, at, Value::Null, true, tx),
            };
        }
        let last = view.reached().len().checked_sub(1);
        let shows = matches!(
            does,
            Some(InList::Take | InList::TakeBeside | InList::Next | InList::Previous)
        );
        if shows && last.is_some() && view.mark == Mark::Hidden {
            view.mark = Mark::Shown;
            return tx.scroll_into_view(view.key_at());
        }
        let lines = match (does, last) {
            (None | Some(InList::Close), _) => return,
            (Some(InList::Take | InList::TakeBeside), _) => return self.take_in_view(pane, tx),
            (Some(InList::HalfDown), _) => 10.0,
            (Some(InList::HalfUp), _) => -10.0,
            (Some(InList::PageDown), _) => 20.0,
            (Some(InList::PageUp), _) => -20.0,
            (Some(does), Some(_)) => {
                let Some(by) = does.steps() else { return };
                return self.step_in_view(pane, by, tx);
            }
            (Some(InList::First), None) => -1e6,
            (Some(InList::Last), None) => 1e6,
            (Some(InList::Previous), None) => -3.0,
            (Some(InList::Next | InList::Into), None) => 3.0,
        };
        tx.scroll_by_f64(view.scrolls(), None, Some(lines * line));
        tx.blur();
    }

    /// What is open closes, or else the head or the `<Key>` for Escape goes back. Whether there was something to do.
    pub fn view_closes(&mut self, pane: On<Where>, tx: &mut Tx) -> bool {
        let Some(view) = self.view_in(pane) else {
            return false;
        };
        if view.open.is_some() {
            self.close_float(pane);
            return true;
        }
        // One that does not work any more has no way back, and must not keep one in its page.
        let works = matches!(view.runner, Runner::Idle(_) | Runner::Busy(..));
        let back = view.head().and_then(|head| head.back);
        let back = back.or_else(|| parts::key_alone(view.parts(), parts::ESCAPE));
        let back = back.filter(|_| works);
        if let Some(at) = back {
            self.view_event(pane, at, Value::Null, true, tx);
        }
        back.is_some()
    }

    /// The mark goes so many spots further. From a field, the keys go there too.
    fn step_in_view(&mut self, pane: On<Where>, by: isize, tx: &mut Tx) {
        let writes = matches!(self.hears, Hears::Field(..));
        let Some(view) = self.view_mut(pane) else {
            return;
        };
        let Some(last) = view.reached().len().checked_sub(1) else {
            return;
        };
        // The end is that of what scrolls, not the head.
        let end = spots(view.parts()).len().checked_sub(1);
        let nth = match end.filter(|_| by == isize::MAX && view.open.is_none()) {
            Some(end) => end,
            None => step(view.at.0, by, last),
        };
        view.choose(nth);
        view.goes_to_spot(nth);
        view.mark = Mark::Shown;
        match nth {
            // What is above the first one has no other way to come back.
            0 if view.diff.is_none() => tx.scroll_to_y(view.scrolls(), 0.0),
            _ => tx.scroll_into_view(view.key_at()),
        }
        if writes {
            match view.reached().get(nth).map(|spot| spot.does) {
                Some(Does::Types { .. }) => return self.press_spot(pane, nth, tx),
                _ => self.hear(Hears::Leader(Leader::Ended)),
            }
        }
        // When a field goes, Rune gives its own focus to a button of the window, and draws a line around it.
        if !matches!(self.hears, Hears::Filter(_)) {
            tx.blur();
        }
    }

    /// Enter.
    fn take_in_view(&mut self, pane: On<Where>, tx: &mut Tx) {
        let nth = self.view_in(pane).map(|view| view.at.0);
        if let Some(nth) = nth.filter(|_| !tx.key_repeat()) {
            self.press_spot(pane, nth, tx);
        }
    }

    /// The mouse did it.
    pub fn click_view(&mut self, pane: On<Where>, layer: Layer, nth: usize, tx: &mut Tx) {
        let Some(view) = self.view_mut(pane).filter(|view| view.layer() == layer) else {
            return;
        };
        // In a menu with a filter, the keys go on.
        if !view.open.as_ref().is_some_and(Open::has_filter) {
            view.mark = Mark::Hidden;
        }
        view.choose(nth);
        view.goes_to_spot(nth);
        self.press_spot(pane, nth, tx);
    }

    /// What a press on this spot does. The keys stay where they are, but for a field.
    fn press_spot(&mut self, pane: On<Where>, nth: usize, tx: &mut Tx) {
        let Some(view) = self.view_in(pane) else {
            return;
        };
        let all = view.reached();
        let does = all.get(nth).map_or(Does::Nothing, |spot| spot.does);
        let open = view.open.as_ref();
        let (closes, writes) = (
            open.is_some_and(Open::ends),
            open.is_some_and(Open::has_filter),
        );
        match does {
            Does::Press(at) => {
                if closes {
                    self.close_float(pane);
                } else if !writes {
                    self.click_place(pane, tx);
                }
                self.view_event(pane, at, Value::Null, true, tx);
            }
            Does::Opens(name) => {
                let name = name.to_owned();
                self.click_place(pane, tx);
                self.open_float(pane, &name, nth, tx);
            }
            Does::Types { name, lines } => {
                let name = name.to_owned();
                self.click_place(pane, tx);
                if let Some(view) = self.view_mut(pane) {
                    view.choose(nth);
                    view.goes_to_spot(nth);
                }
                self.hear(Hears::Field(pane, name.clone()));
                if let Some(typed) = self.field_of_view(pane, &name) {
                    // In a long text, one goes on where one was.
                    if !lines {
                        typed.set_selection(typed.text.len(), typed.text.len());
                    }
                    typed.focused = true;
                }
            }
            Does::Nothing if writes => {}
            Does::Nothing => self.click_place(pane, tx),
        }
    }

    /// Escape in a field.
    fn leave_field(&mut self, pane: On<Where>) {
        match self.view_in(pane).is_some_and(|view| view.open.is_some()) {
            true => self.close_float(pane),
            false => self.hear(Hears::Leader(Leader::Ended)),
        }
    }

    /// Somebody pressed lines of a diff, and a field came below them.
    fn open_field(&mut self, tx: &mut Tx) {
        let Some(pane) = self.focused_view() else {
            return;
        };
        let view = self.views.iter_mut().find(|view| view.id == pane);
        if let Some(nth) = view.and_then(View::opened_field) {
            self.press_spot(pane, nth, tx);
        }
    }

    /// The keys go there.
    pub fn click_place(&mut self, place: On<Where>, tx: &mut Tx) {
        match place.id {
            Where::Pane(pane) => self.click_pane(place.machine.on(pane), tx),
            Where::Page(..) => self.hear(Hears::Leader(Leader::Off)),
        }
    }

    pub fn field_of_view(&mut self, pane: On<Where>, name: &str) -> Option<&mut TextEdit> {
        let view = self.views.iter_mut().find(|view| view.id == pane)?;
        view.fields.get_mut(name)
    }

    /// A command brought the view here, and the person can still be typing for what was there before.
    pub fn surprise(&mut self) {
        let view = self.focused_view().and_then(|view| self.view_mut(view));
        if let Some(view) = view {
            view.mark = Mark::Lost;
        }
    }

    /// The field that somebody writes in can go, with its pane or with the next state of the view.
    fn keep_typing(&mut self) {
        let Hears::Field(pane, name) = &self.hears else {
            return;
        };
        let is_active = self.focused_view() == Some(*pane);
        let view = self.views.iter_mut().find(|view| view.id == *pane);
        let has_field = |view: &View| {
            let spots = view.reached();
            let is_it = |does| matches!(does, Does::Types { name: own, .. } if own == name);
            spots.iter().any(|spot| is_it(spot.does))
        };
        match view {
            Some(view) if has_field(view) => {
                if is_active {
                    return;
                }
            }
            Some(view) => view.mark = Mark::Lost,
            None => {}
        }
        self.hear(Hears::Leader(Leader::Ended));
    }

    pub fn hover_view(&mut self, pane: On<Where>, over: Over, tx: &mut Tx) {
        let view = self.views.iter_mut().find(|view| view.id == pane);
        match view.and_then(|view| view.hovers.hear(over)) {
            Some(over) => self.view_event(pane, over.at, json!(over.is_on), false, tx),
            None => tx.live_only(),
        }
    }

    /// The mouse moved in the pane, or out of it.
    fn moved_over_view(&mut self, pane: On<Where>, tx: &mut Tx) {
        let view = self.views.iter_mut().find(|view| view.id == pane);
        let waits = view.map(|view| view.hovers.moved()).unwrap_or_default();
        if waits.is_empty() {
            return tx.live_only();
        }
        for over in waits {
            let mut views = self.views.iter();
            let view = views.find(|view| view.id == pane);
            if view.is_some_and(|view| hover::is_there(view.parts(), &over)) {
                self.view_event(pane, over.at, json!(over.is_on), false, tx);
            }
        }
    }

    /// `at`: the number of the function in the view. `may`: a person pressed something, so it can run commands.
    pub fn view_event(&mut self, pane: On<Where>, at: u64, arg: Value, may: bool, tx: &mut Tx) {
        if let Some(view) = self.views.iter_mut().find(|view| view.id == pane) {
            view.queue(Job::Event { at, arg, may }, &self.changes.wake);
        }
        tx.live_only();
    }
}
