//! What a command is, and all of them by name.
//!
//! The arguments and the result of a command are structs, made with [`fields!`]. The same lines
//! give the description that `commands.list` sends, and the command line is made from that. So a
//! command is defined in one place.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use kea_protocol::agent::Harness;
use kea_protocol::client::{Colours, Command, Field, Kind, PaneImage, PickRow, Plugin};
use kea_protocol::conversation::Saved;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Action, Agent, Asked, Comment, Diagnosis, EditorView, Entry, Label, Message, Notified, PaneId,
    Places, Project, ProjectId, ProjectKey, RemoteControl, TabId, Task, Worker, WorkerId,
    with_worker,
};
use kea_protocol::text::{Environment, Text};
use kea_protocol::worker::{Exit, Process};
use kea_term::Key;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::core::{Core, Draft};
use crate::model::{PaneRef, Percent, ProjectRef, Refusal, refuse};

pub type Object = Map<String, Value>;

type Running = Pin<Box<dyn Future<Output = Result<Answer<Object>, Refusal>> + Send>>;

/// What a command gives, with what a person should know.
pub struct Answer<R> {
    pub result: R,
    pub notices: Vec<String>,
}

impl<R> From<R> for Answer<R> {
    fn from(result: R) -> Answer<R> {
        let notices = Vec::new();
        Answer { result, notices }
    }
}

type Change = dyn Fn(&mut Draft, Object) -> Result<Object, Refusal> + Send + Sync;
type Work = dyn Fn(Arc<Core>, Object) -> Result<Running, Refusal> + Send + Sync;

/// What a command does.
pub enum Handler {
    /// One change of the state, at once.
    Change(Box<Change>),
    /// It waits for a worker. It changes the state as often as it needs, by [`Core::change`].
    Work(Box<Work>),
    /// It only waits, and can be dropped at any moment.
    Wait(Box<Work>),
}

#[derive(Default)]
pub struct Registry {
    commands: BTreeMap<String, (Command, Handler)>,
}

impl Registry {
    /// `run` says with its types what the command takes and gives.
    pub fn add<A: Fields + 'static, R: Fields + 'static>(
        &mut self,
        name: &str,
        about: &str,
        run: fn(&mut Draft, A) -> Result<R, Refusal>,
    ) {
        let handler = Box::new(move |draft: &mut Draft, args| {
            let done = run(draft, A::read(args)?)?;
            Ok(done.write())
        });
        self.insert::<A, R>(name, about, Handler::Change(handler));
    }

    /// The same for a command that waits for a worker.
    pub fn add_work<A: Fields + 'static, R: Fields + 'static, F>(
        &mut self,
        name: &str,
        about: &str,
        run: fn(Arc<Core>, A) -> F,
    ) where
        F: Future<Output = Result<Answer<R>, Refusal>> + Send + 'static,
    {
        self.insert::<A, R>(name, about, Handler::Work(running(run)));
    }

    /// The same for a command that only waits, and changes nothing.
    pub fn add_wait<A: Fields + 'static, R: Fields + 'static, F>(
        &mut self,
        name: &str,
        about: &str,
        run: fn(Arc<Core>, A) -> F,
    ) where
        F: Future<Output = Result<Answer<R>, Refusal>> + Send + 'static,
    {
        self.insert::<A, R>(name, about, Handler::Wait(running(run)));
    }

    fn insert<A: Fields, R: Fields>(&mut self, name: &str, about: &str, handler: Handler) {
        let command = Command {
            name: name.to_owned(),
            short: None,
            about: about.to_owned(),
            changes: false,
            is_old: false,
            args: A::describe(),
            result: R::describe(),
        };
        self.commands.insert(name.to_owned(), (command, handler));
    }

    /// Gives a command a second name, for a person who types.
    pub fn short(&mut self, name: &str, short: &str) {
        if let Some((command, _)) = self.commands.get_mut(name) {
            command.short = Some(short.to_owned());
        }
    }

    /// The name that this command had before.
    pub fn old(&mut self, name: &str) {
        if let Some((command, _)) = self.commands.get_mut(name) {
            command.is_old = true;
        }
    }

    /// An argument from before.
    pub fn old_argument(&mut self, name: &str, argument: &str) {
        if let Some((command, _)) = self.commands.get_mut(name) {
            let mut all = command.args.iter_mut();
            if let Some(field) = all.find(|field| field.name == argument) {
                field.is_old = true;
            }
        }
    }

    pub fn list(&self) -> Vec<Command> {
        (self.commands.values()).map(|(c, _)| c.clone()).collect()
    }

    pub fn describe(&self, name: &str) -> Result<&Command, Refusal> {
        self.find(name).map(|(command, _)| command)
    }

    pub fn handler(&self, name: &str) -> Result<&Handler, Refusal> {
        self.find(name).map(|(_, handler)| handler)
    }

    fn find(&self, name: &str) -> Result<&(Command, Handler), Refusal> {
        match self.commands.get(name) {
            Some(found) => Ok(found),
            None => refuse(Reason::UnknownCommand, "no command has this name"),
        }
    }
}

fn running<A: Fields + 'static, R: Fields + 'static, F>(run: fn(Arc<Core>, A) -> F) -> Box<Work>
where
    F: Future<Output = Result<Answer<R>, Refusal>> + Send + 'static,
{
    Box::new(move |core, args| -> Result<Running, Refusal> {
        let running = run(core, A::read(args)?);
        Ok(Box::pin(async move {
            let Answer { result, notices } = running.await?;
            let result = result.write();
            Ok(Answer { result, notices })
        }))
    })
}

/// The arguments or the result of a command.
pub trait Fields: Sized {
    fn describe() -> Vec<Field>;
    fn read(from: Object) -> Result<Self, Refusal>;
    fn write(self) -> Object;
}

/// `r#for` is the argument `for`, which Rust has as a word of its own.
pub fn word(field: &str) -> &str {
    field.trim_start_matches("r#")
}

/// Makes structs that are [`Fields`]. The comment on a field is its description.
macro_rules! fields {
    ($($(#[derive($($Derive:ident),*)])? struct $Name:ident { $(#[doc = $about:literal] $field:ident: $Type:ty,)* })*) => {$(
        $(#[derive($($Derive),*)])?
        struct $Name { $($field: $Type),* }

        impl $crate::registry::Fields for $Name {
            fn describe() -> Vec<kea_protocol::client::Field> {
                vec![$($crate::registry::describe::<$Type>($crate::registry::word(stringify!($field)), $about)),*]
            }

            #[allow(unused_mut, reason = "a struct can have no fields")]
            fn read(mut from: $crate::registry::Object) -> Result<Self, $crate::model::Refusal> {
                let read = $Name { $($field: $crate::registry::take(&mut from, $crate::registry::word(stringify!($field)))?),* };
                $crate::registry::nothing_left(&from, &Self::describe())?;
                Ok(read)
            }

            fn write(self) -> $crate::registry::Object {
                [$(($crate::registry::word(stringify!($field)).to_owned(), $crate::registry::Argument::write(self.$field))),*]
                    .into_iter()
                    // An optional field that is not there, as in the state.
                    .filter(|(_, value): &(String, serde_json::Value)| !value.is_null())
                    .collect()
            }
        }
    )*};
}
pub(crate) use fields;

/// A type that a field can have.
pub trait Argument: Sized {
    const OPTIONAL: bool = false;
    /// What is said about a value that is not one.
    const WRONG: &str = "has a wrong value";

    fn kind() -> Kind;
    /// `None`: it is not one.
    fn read(value: Value) -> Option<Self>;
    fn write(self) -> Value;
    /// The value of a field that is not there.
    fn missing() -> Option<Self> {
        None
    }
}

pub fn describe<T: Argument>(name: &str, about: &str) -> Field {
    Field {
        name: name.to_owned(),
        about: about.trim().to_owned(),
        kind: T::kind(),
        optional: T::OPTIONAL,
        is_old: false,
    }
}

pub fn take<T: Argument>(from: &mut Object, name: &str) -> Result<T, Refusal> {
    let (read, why) = match from.remove(name) {
        None => (T::missing(), "is missing"),
        Some(value) => (T::read(value), T::WRONG),
    };
    match read {
        Some(value) => Ok(value),
        None => refuse(Reason::InvalidParams, format!("`{name}` {why}")),
    }
}

/// An argument that a command does not know is an error, unlike a field of a message: a command
/// that skips it does something else than it was asked.
pub fn nothing_left(left: &Object, known: &[Field]) -> Result<(), Refusal> {
    if left.is_empty() {
        return Ok(());
    }
    let known: Vec<_> = known.iter().map(|f| format!("`{}`", f.name)).collect();
    let why = match known.is_empty() {
        true => "the command has no arguments".to_owned(),
        false => format!("the command has only the arguments {}", known.join(", ")),
    };
    refuse(Reason::InvalidParams, why)
}

impl<T: Argument> Argument for Option<T> {
    const OPTIONAL: bool = true;
    const WRONG: &str = T::WRONG;

    fn kind() -> Kind {
        T::kind()
    }

    fn read(value: Value) -> Option<Option<T>> {
        match value {
            Value::Null => Some(None),
            value => T::read(value).map(Some),
        }
    }

    fn write(self) -> Value {
        self.map_or(Value::Null, T::write)
    }

    fn missing() -> Option<Option<T>> {
        Some(None)
    }
}

impl Argument for ProjectRef {
    fn kind() -> Kind {
        Kind::Project
    }

    fn read(value: Value) -> Option<ProjectRef> {
        match value {
            Value::String(name) => Some(ProjectRef::Name(name)),
            id => id.as_u64().map(|id| ProjectRef::Id(ProjectId(id))),
        }
    }

    fn write(self) -> Value {
        match self {
            ProjectRef::Id(id) => json(id),
            ProjectRef::Name(name) => json(name),
        }
    }
}

impl Argument for PaneRef {
    const WRONG: &str = "is not the ID of a pane";

    fn kind() -> Kind {
        Kind::Pane
    }

    fn read(value: Value) -> Option<PaneRef> {
        let Value::String(own) = value else {
            return value.as_u64().map(|id| PaneRef::Id(PaneId(id)));
        };
        let (id, worker) = with_worker(&own)?;
        Some(PaneRef::Own(PaneId(id.parse().ok()?), worker))
    }

    fn write(self) -> Value {
        match self {
            PaneRef::Id(id) => json(id),
            PaneRef::Own(id, worker) => json(own_pane(id, &worker)),
        }
    }
}

/// What a program has in `KEA_PANE`.
pub fn own_pane(pane: PaneId, worker: &WorkerId) -> String {
    format!("{}@{}", pane.0, worker.as_str())
}

impl Argument for Label {
    const WRONG: &str = Label::RULE;

    fn kind() -> Kind {
        Kind::Text
    }

    fn read(value: Value) -> Option<Label> {
        from_json(value)
    }

    fn write(self) -> Value {
        json(self)
    }
}

impl Argument for Harness {
    const WRONG: &str = "is no agent that Kea can start";

    fn kind() -> Kind {
        Kind::Choice(Harness::ALL.map(|harness| harness.word().to_owned()).into())
    }

    fn read(value: Value) -> Option<Harness> {
        value.as_str().and_then(Harness::from_word)
    }

    fn write(self) -> Value {
        json(self.word())
    }
}

/// A name, or an empty text to take it away.
pub struct NewLabel(pub Option<Label>);

impl Argument for RemoteControl {
    fn kind() -> Kind {
        Kind::Choice(RemoteControl::ALL.map(|to| to.word().to_owned()).into())
    }

    fn read(value: Value) -> Option<RemoteControl> {
        from_json(value)
    }

    fn write(self) -> Value {
        json(self)
    }
}

impl Argument for NewLabel {
    const WRONG: &str = Label::RULE;

    fn kind() -> Kind {
        Kind::Text
    }

    fn read(value: Value) -> Option<NewLabel> {
        match value.as_str() {
            Some("") => Some(NewLabel(None)),
            _ => Label::read(value).map(|name| NewLabel(Some(name))),
        }
    }

    fn write(self) -> Value {
        json(self.0.map_or(String::new(), String::from))
    }
}

impl Argument for Percent {
    const WRONG: &str = "is not a number from 0.01 to 100";

    fn kind() -> Kind {
        Kind::Percent
    }

    fn read(value: Value) -> Option<Percent> {
        // A finer number goes to the nearest step. One that is out of range stays so.
        let hundredths = (value.as_f64()? * 100.0).round();
        (1.0..=10_000.0)
            .contains(&hundredths)
            .then_some(Percent(hundredths as u16))
    }

    fn write(self) -> Value {
        json(f64::from(self.0) / 100.0)
    }
}

/// Keys, by their names.
pub struct Keys(pub Vec<String>, pub Vec<Key>);

impl Argument for Keys {
    const WRONG: &str = "has a word that is no key. A key is one character, or enter, tab, escape, \
                         space, backspace, delete, insert, home, end, pageup, pagedown, up, down, \
                         left, right, or f1 to f24, with ctrl+, alt+, shift+, or super+ before it, \
                         such as ctrl+c";

    fn kind() -> Kind {
        Kind::Keys
    }

    fn read(value: Value) -> Option<Keys> {
        let names: Vec<String> = from_json(value)?;
        let keys: Result<Vec<Key>, ()> = names.iter().map(|name| name.parse()).collect();
        (!names.is_empty()).then_some(Keys(names, keys.ok()?))
    }

    fn write(self) -> Value {
        json(self.0)
    }
}

/// Whether this is the name of a key.
pub fn is_key(word: &str) -> bool {
    word.parse::<Key>().is_ok()
}

/// The same for two names that mean the same pane: in capital letters or not, and with an accent as a part of
/// its letter or as a character of its own.
pub fn folded(name: &str) -> String {
    name.to_lowercase().nfc().collect()
}

/// A time that somebody types: `30s`, `5m`, `1h`, or a number of seconds.
pub struct Time(pub Duration);

/// An argument that is a time, such as the limit of `pane.wait`. For a client that asks again with
/// what is left of it.
pub fn time(value: &Value) -> Option<Duration> {
    Time::read(value.clone()).map(|Time(time)| time)
}

impl Argument for Time {
    const WRONG: &str = "is not a time, such as 30s, 5m, 1h, or 0.5";

    fn kind() -> Kind {
        Kind::Text
    }

    fn read(value: Value) -> Option<Time> {
        let text = match value {
            Value::Number(seconds) => seconds.to_string(),
            value => value.as_str()?.to_owned(),
        };
        let (number, seconds) = match text.char_indices().last()? {
            (at, 's') => (&text[..at], 1.0),
            (at, 'm') => (&text[..at], 60.0),
            (at, 'h') => (&text[..at], 3600.0),
            _ => (&text[..], 1.0),
        };
        let is_number = number.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        let time = number.parse::<f64>().ok().filter(|_| is_number)? * seconds;
        // Longer than anybody waits, and the clock can still count it.
        Duration::try_from_secs_f64(time.min(1e9)).ok().map(Time)
    }

    fn write(self) -> Value {
        json(self.0.as_secs_f64())
    }
}

/// Rows of a terminal.
pub struct Rows(pub Vec<String>);

impl Argument for Rows {
    fn kind() -> Kind {
        Kind::Rows
    }

    fn read(value: Value) -> Option<Rows> {
        from_json(value).map(Rows)
    }

    fn write(self) -> Value {
        json(self.0)
    }
}

/// Lines of a file.
pub struct Lines(pub String);

/// Several folders, or none. One text is one, as `kea` sent it before.
pub struct Folders(pub Vec<Text>);

impl Argument for Folders {
    const OPTIONAL: bool = true;

    fn kind() -> Kind {
        Kind::List(Box::new(Kind::Path))
    }

    fn read(value: Value) -> Option<Folders> {
        match value {
            Value::Null => Some(Folders(Vec::new())),
            Value::Array(_) => from_json(value).map(Folders),
            one => from_json(one).map(|one| Folders(vec![one])),
        }
    }

    fn write(self) -> Value {
        json(self.0)
    }

    fn missing() -> Option<Folders> {
        Some(Folders(Vec::new()))
    }
}

/// The keys of several projects, or none.
pub struct ProjectKeys(pub Vec<ProjectKey>);

impl Argument for ProjectKeys {
    const OPTIONAL: bool = true;

    fn kind() -> Kind {
        Kind::List(Box::new(Kind::Project))
    }

    fn read(value: Value) -> Option<ProjectKeys> {
        from_json(value).map(ProjectKeys)
    }

    fn write(self) -> Value {
        json(self.0)
    }

    fn missing() -> Option<ProjectKeys> {
        Some(ProjectKeys(Vec::new()))
    }
}

/// Files, at least one.
pub struct Files(pub Vec<Text>);

impl Argument for Files {
    fn kind() -> Kind {
        Kind::List(Box::new(Kind::Path))
    }

    fn read(value: Value) -> Option<Files> {
        from_json(value)
            .filter(|files: &Vec<Text>| !files.is_empty())
            .map(Files)
    }

    fn write(self) -> Value {
        json(self.0)
    }
}

impl Argument for Lines {
    fn kind() -> Kind {
        Kind::Lines
    }

    fn read(value: Value) -> Option<Lines> {
        from_json(value).map(Lines)
    }

    fn write(self) -> Value {
        json(self.0)
    }
}

/// What [`crate::layers`] makes.
pub struct EditorPicture(pub Value);

impl Argument for EditorPicture {
    fn kind() -> Kind {
        Kind::EditorPicture
    }

    fn read(value: Value) -> Option<EditorPicture> {
        Some(EditorPicture(value))
    }

    fn write(self) -> Value {
        self.0
    }
}

fn json(value: impl Serialize) -> Value {
    serde_json::to_value(value).expect("the state has only string keys")
}

fn from_json<T: DeserializeOwned>(value: Value) -> Option<T> {
    serde_json::from_value(value).ok()
}

/// Types whose JSON is what serde makes of them.
macro_rules! arguments {
    ($($Type:ty => $kind:expr,)*) => {$(
        impl Argument for $Type {
            fn kind() -> Kind {
                $kind
            }

            fn read(value: Value) -> Option<$Type> {
                from_json(value)
            }

            fn write(self) -> Value {
                json(self)
            }
        }
    )*};
}

arguments! {
    String => Kind::Text,
    Text => Kind::Path,
    ProjectId => Kind::Project,
    TabId => Kind::Tab,
    PaneId => Kind::Pane,
    WorkerId => Kind::Text,
    u64 => Kind::Number,
    bool => Kind::Flag,
    Vec<PaneId> => Kind::List(Box::new(Kind::Pane)),
    Vec<u64> => Kind::List(Box::new(Kind::Number)),
    Vec<String> => Kind::List(Box::new(Kind::Text)),
    Project => Kind::WholeProject,
    Vec<Project> => Kind::List(Box::new(Kind::WholeProject)),
    Vec<Worker> => Kind::List(Box::new(Kind::WholeWorker)),
    Vec<Agent> => Kind::List(Box::new(Kind::WholeAgent)),
    Vec<PickRow> => Kind::List(Box::new(Kind::PickRow)),
    Vec<Plugin> => Kind::List(Box::new(Kind::Plugin)),
    Vec<Comment> => Kind::List(Box::new(Kind::Comment)),
    Vec<Notified> => Kind::List(Box::new(Kind::Notification)),
    Vec<Action> => Kind::List(Box::new(Kind::Action)),
    Vec<Message> => Kind::List(Box::new(Kind::Message)),
    Task => Kind::Task,
    Vec<Task> => Kind::List(Box::new(Kind::Task)),
    Vec<Entry> => Kind::List(Box::new(Kind::Entry)),
    Vec<Saved> => Kind::List(Box::new(Kind::Conversation)),
    Vec<PaneImage> => Kind::List(Box::new(Kind::Image)),
    Exit => Kind::Exit,
    EditorView => Kind::EditorView,
    Asked => Kind::Asked,
    Diagnosis => Kind::Diagnosis,
    Places => Kind::Places,
    Colours => Kind::Colours,
    Vec<Process> => Kind::List(Box::new(Kind::Process)),
    Vec<Text> => Kind::Program,
    Environment => Kind::Environment,
}

/// Enums whose values are texts.
macro_rules! choices {
    ($($Type:ident { $($Value:ident = $text:literal),* $(,)? })*) => {$(
        impl $crate::registry::Argument for $Type {
            fn kind() -> kea_protocol::client::Kind {
                kea_protocol::client::Kind::Choice(vec![$($text.to_owned()),*])
            }

            fn read(value: serde_json::Value) -> Option<$Type> {
                match value.as_str()? {
                    $($text => Some($Type::$Value),)*
                    _ => None,
                }
            }

            fn write(self) -> serde_json::Value {
                match self {
                    $($Type::$Value => $text.into(),)*
                }
            }
        }
    )*};
}
pub(crate) use choices;
