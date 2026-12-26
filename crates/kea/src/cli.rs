//! The command line: it runs a command of the server. It asks the server for the descriptions, and
//! makes the arguments, the help, and the output from them. When no server runs, it has those of the
//! server that it would start, which is this same program. So a wrong word starts none.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use kea_client::{
    Agent, Axis, Called, Command, Connection, Contact, Content, Diagnosis, Doubt, Editor,
    EditorView, Error, Exit, Field, Holds, Kind, Layout, Life, Link, Machine, Need, Pane, PaneId,
    PaneName, PickRow, Places, Profile, ProgramStatus, Project, Reason, Refused, Role, ScreenState,
    Selected, Selection, Severity, Spot, Start, Status, Terminal, Text, Truth, Worker, WorkerState,
};
use kea_server::{Begun, Outcome, turns_or_hides};
use serde_json::{Map, Value, json};
use tokio::time::{Instant, timeout_at};

use crate::guide::ServerReads;

/// The options that every command has. No argument of a command can have one of these names.
#[derive(Default)]
pub struct Options {
    pub profile: Option<OsString>,
    /// The name of another machine.
    pub on: Option<OsString>,
    json: bool,
}

pub struct Arguments {
    pub options: Options,
    /// Everything else, in order. A `--` stays.
    pub words: Vec<OsString>,
}

/// Takes the options out of the arguments. After `--`, nothing is an option.
pub fn split(mut args: impl Iterator<Item = OsString>) -> Result<Arguments, String> {
    let (mut options, mut words) = (Options::default(), Vec::new());
    while let Some(arg) = args.next() {
        if arg == "--" {
            words.push(arg);
            words.extend(args);
            break;
        } else if arg == "--json" {
            options.json = true;
        } else if arg == "--profile" {
            options.profile = Some(args.next().ok_or("'--profile' needs a value")?);
        } else if let Some(name) = arg.to_str().and_then(|a| a.strip_prefix("--profile=")) {
            options.profile = Some(name.into());
        } else if arg == "--on" {
            options.on = Some(args.next().ok_or("'--on' needs the name of a machine")?);
        } else if let Some(name) = arg.to_str().and_then(|a| a.strip_prefix("--on=")) {
            options.on = Some(name.into());
        } else {
            words.push(arg);
        }
    }
    Ok(Arguments { options, words })
}

enum Wanted {
    /// The text of the command line itself, and then the server's commands.
    Help(&'static str),
    Call(Vec<OsString>),
    Events,
    Guide,
    /// Writes what tells Claude Code about Kea.
    GuideClaude,
    /// With the words after it.
    Attach(Vec<OsString>),
    Machines(crate::machines::Wanted),
    Settings(crate::settings::Wanted),
    Theme(crate::theme::Wanted),
}

pub struct Invocation {
    profile: Profile,
    on: Option<OsString>,
    json: bool,
    wanted: Wanted,
}

impl Invocation {
    pub fn help(options: Options, text: &'static str) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Help(text))
    }

    pub fn call(options: Options, words: Vec<OsString>) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Call(words))
    }

    pub fn events(options: Options) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Events)
    }

    /// `claude`: set Claude Code up, and do not print the guide.
    pub fn guide(options: Options, claude: bool) -> Result<Invocation, String> {
        let wanted = match claude {
            true => Wanted::GuideClaude,
            false => Wanted::Guide,
        };
        Invocation::new(options, wanted)
    }

    pub fn attach(options: Options, words: Vec<OsString>) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Attach(words))
    }

    pub fn machines(
        options: Options,
        wanted: crate::machines::Wanted,
    ) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Machines(wanted))
    }

    pub fn settings(
        options: Options,
        wanted: crate::settings::Wanted,
    ) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Settings(wanted))
    }

    pub fn theme(options: Options, wanted: crate::theme::Wanted) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Theme(wanted))
    }

    fn new(options: Options, wanted: Wanted) -> Result<Invocation, String> {
        Ok(Invocation {
            profile: Profile::choose(options.profile)?,
            on: options.on,
            json: options.json,
            wanted,
        })
    }
}

/// What a command says when it is done.
pub struct Done {
    pub text: String,
    /// The exit code. Only a command that shows a program ends with that of the program.
    pub code: u8,
}

impl Done {
    pub fn said(text: impl Into<String>) -> Done {
        let text = text.into();
        Done { text, code: 0 }
    }
}

/// The exit code of a command that ends as a program did, when it could not do that. `env`, `nohup`,
/// and `timeout` have the same.
const COULD_NOT: u8 = 125;
/// And this when the time was over, as `timeout` has it.
const TIME_OVER: u8 = 124;

/// The exit code for the end of a program, as a shell has it.
pub fn exit_code(exit: Exit) -> u8 {
    match exit {
        // A system gives only these 8 bits.
        Exit::Code(code) => code as u8,
        Exit::Signal(signal) => 128_u8.saturating_add(signal as u8),
        Exit::Unknown => COULD_NOT,
    }
}

/// Why nothing was done.
pub enum Failure {
    Usage(String),
    NoServer(String),
    Refused(Reason, String),
    /// Nothing was done on the other machine.
    NoWay(NoWay, String),
    /// Its answer never came. Nobody knows if it was done.
    Lost(String),
    /// The connection, the versions, or this system.
    Other(String),
}

pub enum NoWay {
    Unreachable,
    WrongMachine,
}

/// Where the server is.
enum Place {
    Here(PathBuf),
    There(Machine),
}

impl Place {
    async fn connect(&self, start: Start) -> Result<Line, Error> {
        let role = Role::CommandLine;
        let machine = match self {
            Place::Here(socket) => return Ok(Line::Here(Connection::open(socket, role).await?)),
            Place::There(machine) => machine,
        };
        let (connection, contact) = machine.connect(role.clone(), start).await?;
        if contact == Contact::First {
            let id = String::from(connection.identity().clone());
            say(&format!("{} is the Kea {id} from now on", machine.name()));
        }
        let link = Link::new(machine.clone(), role, connection);
        Ok(Line::There(link))
    }

    fn is_far(&self) -> bool {
        matches!(self, Place::There(_))
    }
}

/// A connection to the server. Only one to another machine can come back.
pub enum Line {
    Here(Connection),
    There(Link),
}

impl Line {
    pub fn connection(&self) -> &Connection {
        match self {
            Line::Here(connection) => connection,
            Line::There(link) => link.connection(),
        }
    }
}

/// Connects again to a machine, for a command that only looks, and says so to the person.
pub async fn again(link: Link, lost: Error) -> Result<Link, Error> {
    let name = link.machine().name().to_owned();
    say(&format!("not connected to {name}: {lost}. Trying again"));
    let link = link.again(lost, |status| {
        // The next ones say the same most of the time.
        if let Status::Waiting { tried: 1, why, .. } = status {
            say(&format!("{why}\nTrying again until it works"));
        }
    });
    let link = link.await?;
    say(&format!("connected to {name} again"));
    Ok(link)
}

/// Tells a person what becomes of the connection to another machine.
fn say(text: &str) {
    let _ = writeln!(io::stderr(), "kea: {}", clean_lines(text));
}

impl From<Error> for Failure {
    fn from(error: Error) -> Failure {
        match error {
            Error::Unreachable(why) => Failure::NoWay(NoWay::Unreachable, why),
            Error::WrongMachine(why) => Failure::NoWay(NoWay::WrongMachine, why),
            Error::Refused(refused) => Failure::Refused(refused.reason, refused.why),
            error => Failure::Other(error.to_string()),
        }
    }
}

pub fn run(invocation: Invocation) -> ExitCode {
    let json = invocation.json;
    let until = limit(&invocation);
    let ends_as_program = match &invocation.wanted {
        Wanted::Attach(_) => true,
        Wanted::Call(words) => {
            let commands = kea_server::commands();
            let found = find(&commands, words);
            matches!(found, Ok(Found::Command(command, _)) if tells_exit(command).is_some())
        }
        Wanted::Help(_)
        | Wanted::Events
        | Wanted::Guide
        | Wanted::GuideClaude
        | Wanted::Machines(_)
        | Wanted::Settings(_)
        | Wanted::Theme(_) => false,
    };
    let done = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::Other(e.to_string()))
        .and_then(|runtime| runtime.block_on(go(invocation, until)));
    let failure = match done {
        // Not `print!`: it panics when the reader is gone.
        Ok(Done { text, code }) => match io::stdout().write_all(text.as_bytes()) {
            Ok(()) => return ExitCode::from(code),
            Err(_) => return ExitCode::FAILURE,
        },
        Err(failure) => failure,
    };
    let instead = match failure {
        Failure::Refused(Reason::TimeLimit, _) => TIME_OVER,
        _ => COULD_NOT,
    };
    let (code, reason, why) = match failure {
        Failure::Refused(reason, why) => (1, json!(reason), why),
        Failure::Other(why) => (1, json!("failed"), why),
        // Not 3, which says that nothing was done.
        Failure::Lost(why) => (1, json!("lost"), why),
        Failure::Usage(why) => (2, json!("usage"), why),
        Failure::NoServer(why) => (3, json!("no_server"), why),
        Failure::NoWay(NoWay::Unreachable, why) => (3, json!("unreachable"), why),
        Failure::NoWay(NoWay::WrongMachine, why) => (3, json!("wrong_machine"), why),
    };
    let text = match json {
        true => json!({ "error": { "reason": reason, "message": why } }).to_string(),
        false => format!("kea: {}", clean_lines(&why)),
    };
    let _ = writeln!(io::stderr(), "{text}");
    ExitCode::from(if ends_as_program { instead } else { code })
}

/// The result of a command that waits for the end of a program. The command line then ends as the
/// program did.
fn tells_exit(command: &Command) -> Option<&Field> {
    (command.result.iter()).find(|field| field.kind == Kind::Exit)
}

/// The moment when a command that waits has to give up. It counts from now on, so also what it takes to
/// connect, and to start a server.
fn limit(invocation: &Invocation) -> Option<Instant> {
    let now = Instant::now();
    let Wanted::Call(words) = &invocation.wanted else {
        return None;
    };
    let commands = kea_server::commands();
    let Ok(Found::Command(command, words)) = find(&commands, words) else {
        return None;
    };
    tells_exit(command)?;
    // What is wrong here is an error later.
    match arguments(command, words, invocation.on.is_some()) {
        Ok(Parsed::Args(args)) => Some(now + kea_server::time(args.get(LIMIT)?)?),
        _ => None,
    }
}

/// The argument of `pane.wait` with its limit.
const LIMIT: &str = "timeout";

/// Does it, or gives up when the time is over.
async fn in_time<T>(
    until: Option<Instant>,
    does: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    let Some(until) = until else {
        return does.await;
    };
    timeout_at(until, does).await.unwrap_or_else(|_| {
        Err(Error::Refused(Refused {
            id: None,
            reason: Reason::TimeLimit,
            cause: None,
            why: "the time was over while there was no connection to the other machine".to_owned(),
        }))
    })
}

/// What to print. `until`: see [`limit`].
async fn go(invocation: Invocation, until: Option<Instant>) -> Result<Done, Failure> {
    let Invocation {
        profile,
        on,
        json,
        wanted,
    } = invocation;
    match &wanted {
        Wanted::Call(words) => check_server(words)?,
        Wanted::Attach(words) => crate::attach::check(words, on.is_some())?,
        Wanted::Machines(wanted) => {
            return crate::machines::run(&profile, wanted, json).map(Done::said);
        }
        Wanted::Settings(wanted) => {
            return crate::settings::run(&profile, wanted, json).map(Done::said);
        }
        Wanted::Theme(wanted) => {
            let (text, code) = crate::theme::run(&profile, wanted, json)?;
            return Ok(Done { text, code });
        }
        Wanted::GuideClaude => {
            let server = settings_of_server(&profile).await?;
            return crate::guide::set_up_claude(&profile, server, json).map(Done::said);
        }
        Wanted::Help(_) | Wanted::Events | Wanted::Guide => {}
    }
    let place = match on {
        Some(name) => Place::There(crate::machines::find(&profile, &name.to_string_lossy())?),
        None => Place::Here(profile.socket().map_err(Failure::Other)?),
    };
    let mut started = false;
    // Somebody can stop also the one that was just started.
    for _ in 0..STARTS {
        match once(&profile, &place, json, &wanted, until, started).await {
            Err(Failure::NoServer(why)) => match without_server(&wanted, json, why, &place)? {
                Alone::Says(text) => return Ok(Done::said(text)),
                Alone::NeedsServer => {}
            },
            done => return done,
        }
        started |= match &place {
            Place::Here(_) => start_server(&profile).await? == Outcome::Started,
            // The next connection starts it.
            Place::There(_) => true,
        };
    }
    let done = once(&profile, &place, json, &wanted, until, started).await;
    done.map_err(|failure| match failure {
        Failure::NoServer(_) => Failure::NoServer(format!(
            "the server ended each time, and said nothing. It was started {STARTS} times"
        )),
        failure => failure,
    })
}

async fn settings_of_server(profile: &Profile) -> Result<ServerReads, Failure> {
    let here = Place::Here(profile.socket().map_err(Failure::Other)?);
    let line = match here.connect(Start::Never).await {
        Err(Error::NoServer) => return Ok(ServerReads::NoServer),
        line => line?,
    };
    let shown = line
        .connection()
        .call("server.show".to_owned(), Map::new())
        .await?;
    let Some(file) = shown.result.get("settings") else {
        return Ok(ServerReads::NoVariables);
    };
    let file: Text = serde_json::from_value(file.clone())
        .map_err(|e| Failure::Other(format!("cannot read the answer of the server: {e}")))?;
    Ok(ServerReads::File(OsString::from(file).into()))
}

/// What becomes of a wish when no server runs.
enum Alone {
    /// The commands of this program were enough.
    Says(String),
    /// It is a good command, so it is worth to start a server.
    NeedsServer,
}

/// `why`: that no server runs. Those that only look at the server or end it say that. And `events` and
/// `claude sees`: what runs them again and again would undo each `server stop`.
fn without_server(
    wanted: &Wanted,
    json: bool,
    why: String,
    place: &Place,
) -> Result<Alone, Failure> {
    let words = match wanted {
        Wanted::Help(text) => return Ok(Alone::Says(help(text, json, &kea_server::commands()))),
        Wanted::Guide => {
            let guide = crate::guide::text(&kea_server::commands(), None);
            return Ok(Alone::Says(says_guide(guide, json)));
        }
        Wanted::Events
        | Wanted::GuideClaude
        | Wanted::Machines(_)
        | Wanted::Settings(_)
        | Wanted::Theme(_) => {
            return Err(Failure::NoServer(why));
        }
        // Its program can go on without a server, and the next server finds it.
        Wanted::Attach(_) => return Ok(Alone::NeedsServer),
        Wanted::Call(words) => words,
    };
    if is_server(words, "start") {
        return Ok(Alone::NeedsServer);
    }
    match read(&kea_server::commands(), words, json, place.is_far())? {
        Asked::Help(text) => Ok(Alone::Says(text)),
        Asked::Call(command, _)
            if ["server.show", "server.stop", "claude.sees"].contains(&&*command.name) =>
        {
            Err(Failure::NoServer(why))
        }
        Asked::Call(..) => Ok(Alone::NeedsServer),
    }
}

/// Does it with the server that runs now. [`Failure::NoServer`]: nothing was done. `started`:
/// whether this command started that server.
async fn once(
    profile: &Profile,
    place: &Place,
    json: bool,
    wanted: &Wanted,
    until: Option<Instant>,
    started: bool,
) -> Result<Done, Failure> {
    let failure = |error| match error {
        Error::NoServer => Failure::NoServer(match place {
            Place::Here(_) => format!(
                "no server runs for the profile '{0}'. Start one with: \
                 kea server start --profile {0}",
                profile.name()
            ),
            Place::There(machine) => format!(
                "no Kea server runs on {0}. Start one with: kea server start --on {0}",
                machine.name()
            ),
        }),
        error => error.into(),
    };
    let start = match started {
        true => Start::IfNone,
        false => Start::Never,
    };
    let meets = meet(place, start, wanted);
    let met = match place {
        // The server looks at what is left, and a program that ended already is worth more than the limit.
        Place::Here(_) => meets.await,
        Place::There(_) => in_time(until, meets).await,
    };
    let met = met.map_err(failure);
    let words = match wanted {
        Wanted::Call(words) => words,
        Wanted::Help(text) => {
            return match met {
                Ok((_, commands)) => Ok(Done::said(help(text, json, &commands))),
                Err(Failure::Other(why)) if !json => Ok(Done::said(format!(
                    "{text}\nThe commands come from the server: {why}\n"
                ))),
                Err(failure) => Err(failure),
            };
        }
        Wanted::Guide => {
            let (line, commands) = met?;
            // On another machine there is no pane of this program.
            let own = std::env::var("KEA_PANE").ok().filter(|_| !place.is_far());
            let place = match own {
                Some(own) => {
                    let all = line
                        .connection()
                        .call("project.list".to_owned(), Map::new());
                    let all = all.await.map_err(failure)?.result.remove("projects");
                    let all: Vec<Project> = serde_json::from_value(all.unwrap_or_default())
                        .map_err(|e| Failure::Other(format!("cannot read the projects: {e}")))?;
                    crate::guide::place(&all, &own)
                }
                None => None,
            };
            let guide = crate::guide::text(&commands, place);
            return Ok(Done::said(says_guide(guide, json)));
        }
        Wanted::Events => {
            crate::events::follow(met?.0, json).await?;
            return Ok(Done::said(""));
        }
        // It was done before there was a place.
        Wanted::GuideClaude | Wanted::Machines(_) | Wanted::Settings(_) | Wanted::Theme(_) => {
            return Ok(Done::said(""));
        }
        Wanted::Attach(words) => {
            let pane = crate::attach::read(words, place.is_far()).map_err(Failure::Usage)?;
            let attached = crate::attach::run(met?.0, pane).await;
            return attached.map_err(|error| match error {
                Error::NoServer => failure(error),
                error => crate::attach::failed(error),
            });
        }
    };
    let (line, commands) = met?;
    if is_server(words, "start") {
        return Ok(Done::said(match (json, started) {
            (true, _) => format!("{}\n", json!({ "started": started })),
            (false, true) => "The server runs now.\n".to_owned(),
            (false, false) => "The server runs already.\n".to_owned(),
        }));
    }
    let (command, args) = match read(&commands, words, json, place.is_far())? {
        Asked::Call(command, args) => (command, args),
        Asked::Help(text) => return Ok(Done::said(text)),
    };
    let called = match tells_exit(command) {
        Some(_) => wait(line, until, command, args).await,
        None => line.connection().call(command.name.clone(), args).await,
    };
    let called = called.map_err(|error| match error {
        // One that only waits did nothing.
        Error::Ended(_) | Error::Lost(_) if tells_exit(command).is_none() => {
            let what = "Nobody knows if this was done. Look before you do it again";
            Failure::Lost(format!("{error}. {what}"))
        }
        error => failure(error),
    })?;
    if !called.saved {
        let warning = "kea: done, but the server cannot write its state to disk now";
        let _ = writeln!(io::stderr(), "{warning}");
    }
    for notice in &called.notices {
        let _ = writeln!(io::stderr(), "kea: {}", clean(notice));
    }
    let code = tells_exit(command).map_or(0, |field| {
        let exit = called.result.get(&field.name).cloned();
        // One that this program does not know is as good as unknown.
        exit_code(serde_json::from_value(exit.unwrap_or_default()).unwrap_or(Exit::Unknown))
    });
    let mut text = String::new();
    match json {
        true => text = format!("{}\n", Value::Object(called.result)),
        false => show_result(&mut text, command, called.result),
    }
    Ok(Done { text, code })
}

/// Waits for the end of a program, on another machine also over a lost connection. It changes nothing, so
/// it can be asked again, with the time that is left.
async fn wait(
    mut line: Line,
    until: Option<Instant>,
    command: &Command,
    mut args: Map<String, Value>,
) -> Result<Called, Error> {
    loop {
        if let Some(until) = until {
            let left = until.saturating_duration_since(Instant::now());
            args.insert(LIMIT.to_owned(), json!(left.as_millis() as f64 / 1000.0));
        }
        let call = async {
            for field in command.args.iter().filter(|field| field.kind == Kind::Pane) {
                if let Some(value) = args.get_mut(&field.name)
                    && let Value::String(name) = value
                {
                    *value = json!(numbered(&line, PaneName::Text(name.clone())).await?);
                }
            }
            line.connection()
                .call(command.name.clone(), args.clone())
                .await
        };
        let called = call.await;
        let (link, lost) = match (called, line) {
            (Err(error), Line::There(link)) if error.is_lost() => (link, error),
            (called, _) => return called,
        };
        line = Line::There(in_time(until, again(link, lost)).await?);
    }
}

/// The number of the only pane with this name on another machine: when the connection comes back, the name can
/// be that of another pane. A name that this does not find goes to the server, which says what is wrong.
pub async fn numbered(line: &Line, pane: PaneName) -> Result<PaneName, Error> {
    let (Line::There(_), PaneName::Text(name)) = (line, &pane) else {
        return Ok(pane);
    };
    let list = line
        .connection()
        .call("project.list".to_owned(), Map::new());
    let all = list.await?.result.remove("projects").unwrap_or_default();
    // What this program cannot read, the server can.
    let all: Vec<Project> = serde_json::from_value(all).unwrap_or_default();
    let name = kea_server::folded(name);
    let has_it = |pane: &&Pane| {
        let own = pane.name.as_ref();
        own.is_some_and(|own| kea_server::folded(own.as_str()) == name)
    };
    let panes = all.iter().flat_map(crate::events::places);
    let mut found = panes.map(|(_, (_, pane))| pane).filter(has_it);
    match (found.next(), found.next()) {
        (Some(only), None) => Ok(PaneName::Id(only.id)),
        _ => Ok(pane),
    }
}

/// How often a command starts a server, when others stop it again.
pub const STARTS: usize = 5;

/// A connection, and the commands of the server when somebody needs them. Until here nothing is
/// asked for, so a server that ends in the meantime is as good as none.
async fn meet(place: &Place, start: Start, wanted: &Wanted) -> Result<(Line, Vec<Command>), Error> {
    let line = place.connect(start).await?;
    let commands = match wanted {
        Wanted::Events
        | Wanted::Attach(_)
        | Wanted::GuideClaude
        | Wanted::Machines(_)
        | Wanted::Settings(_)
        | Wanted::Theme(_) => Vec::new(),
        Wanted::Help(_) | Wanted::Guide | Wanted::Call(_) => {
            match (line.connection().commands().await, place) {
                (Err(Error::Ended(_)), Place::Here(_)) => return Err(Error::NoServer),
                // The way there can be what ended, and the server runs.
                (Err(Error::Ended(why)), Place::There(machine)) => {
                    let name = machine.name();
                    let why = format!("lost {name} before anything was asked there: {why}");
                    return Err(Error::Unreachable(why));
                }
                (commands, _) => commands?,
            }
        }
    };
    Ok((line, commands))
}

/// What comes after `server` is known here, so that a wrong word starts no server.
fn check_server(words: &[OsString]) -> Result<(), Failure> {
    let texts: Vec<_> = words
        .iter()
        .map(|word| word.to_str().unwrap_or(""))
        .collect();
    let (verb, rest) = match texts[..] {
        ["server"] => (None, &words[1..]),
        ["server", verb, ..] => (Some(verb), &words[2..]),
        [first, ..] if first.starts_with("server.") => (first.strip_prefix("server."), &words[1..]),
        _ => return Ok(()),
    };
    let why = match (verb, rest) {
        (Some("--help" | "-h"), _) => return Ok(()),
        (Some("show" | "start" | "stop"), []) => return Ok(()),
        (Some("show" | "start" | "stop"), [extra, ..]) if is_help(extra) => return Ok(()),
        (Some("show" | "start" | "stop"), [extra, ..]) => {
            format!("unknown argument '{}'", extra.display())
        }
        (Some(verb), _) => format!("unknown argument '{verb}'"),
        (None, _) => "a word is missing after 'server'".to_owned(),
    };
    let usage = "Usage: kea server show|start|stop";
    Err(Failure::Usage(format!("{why}\n{usage}")))
}

/// `server start` is known here and not by the server, which cannot start itself.
fn is_server(words: &[OsString], verb: &str) -> bool {
    match words {
        [one] => one.to_str() == Some(&format!("server.{verb}")),
        [server, second] => server == "server" && second == verb,
        _ => false,
    }
}

pub async fn start_server(profile: &Profile) -> Result<Outcome, Failure> {
    let config = crate::server(profile, Begun::ByHand).map_err(Failure::Other)?;
    (kea_server::start(&config).await)
        .map_err(|why| Failure::NoServer(format!("the server did not start: {why}")))
}

/// What somebody typed.
enum Asked<'a> {
    Call(&'a Command, Map<String, Value>),
    /// The help of a command or a group, as it is printed.
    Help(String),
}

/// `is_far`: the server is on another machine.
fn read<'a>(
    commands: &'a [Command],
    words: &[OsString],
    json: bool,
    is_far: bool,
) -> Result<Asked<'a>, Failure> {
    let (command, words) = match find(commands, words)? {
        Found::Command(command, words) => (command, words),
        Found::Group(commands) if json => {
            let text = format!("{}\n", json!({ "commands": commands }));
            return Ok(Asked::Help(text));
        }
        Found::Group(commands) => {
            return Ok(Asked::Help(format!("Commands:\n{}", list(&commands))));
        }
    };
    match arguments(command, words, is_far) {
        Ok(Parsed::Args(args)) => Ok(Asked::Call(command, args)),
        Ok(Parsed::Help) if json => Ok(Asked::Help(format!("{}\n", json!(command)))),
        Ok(Parsed::Help) => Ok(Asked::Help(command_help(command))),
        Err(why) => {
            let usage = usage(command);
            Err(Failure::Usage(format!("{why}\nUsage: {usage}")))
        }
    }
}

pub enum Found<'a, 'w> {
    /// With the words after its name.
    Command(&'a Command, &'w [OsString]),
    /// The help of a group, such as `pane --help`.
    Group(Vec<&'a Command>),
}

/// What the first words name. `pane split` and `pane.split` are the same.
pub fn find<'a, 'w>(
    commands: &'a [Command],
    words: &'w [OsString],
) -> Result<Found<'a, 'w>, Failure> {
    let texts: Vec<&str> = words.iter().map_while(|word| word.to_str()).collect();
    for len in (1..=texts.len()).rev() {
        let name = texts[..len].join(".");
        let is_it = |command: &&Command| {
            command.name == name || command.short.as_ref().is_some_and(|short| *short == name)
        };
        if let Some(command) = commands.iter().find(is_it) {
            return Ok(Found::Command(command, &words[len..]));
        }
    }
    let first = words.first().map(|word| word.display().to_string());
    let first = first.unwrap_or_default();
    let group = format!("{first}.");
    let near: Vec<_> = (commands.iter())
        .filter(|command| command.name.starts_with(&group))
        .collect();
    if near.is_empty() {
        let why = "no command starts with it. See 'kea --help'";
        return Err(Failure::Usage(format!("unknown argument '{first}': {why}")));
    }
    if words.get(1).is_some_and(is_help) {
        return Ok(Found::Group(near));
    }
    let near = near.iter().map(|c| format!("\n  {}", usage(c)));
    let near: String = near.collect();
    Err(Failure::Usage(format!("'{first}' needs one of:{near}")))
}

pub fn is_help(word: &OsString) -> bool {
    word == "--help" || word == "-h"
}

pub enum Parsed {
    Args(Map<String, Value>),
    Help,
}

/// Arguments that must be there can come by position, and each can come as `--name value`. A choice
/// that need not be there can also come by position, after them.
///
/// One thing comes from the command line itself: the pane that it runs in, when none is given. Not for
/// another machine, which does not have that pane.
pub fn arguments(command: &Command, words: &[OsString], is_far: bool) -> Result<Parsed, String> {
    let mut args = Map::new();
    let mut positions = Vec::new();
    let program = command
        .args
        .iter()
        .find(|field| field.kind == Kind::Program);
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let text = word.to_str().unwrap_or_default();
        if text == "--" {
            match program {
                Some(field) => {
                    let program: Vec<_> = words.map(|word| Text::from(word.clone())).collect();
                    if program.is_empty() {
                        return Err("a program is missing after '--'".to_owned());
                    }
                    args.insert(field.name.clone(), json!(program));
                }
                None => positions.extend(words),
            }
            break;
        }
        if is_help(word) {
            return Ok(Parsed::Help);
        }
        let Some(option) = word.as_bytes().strip_prefix(b"--") else {
            positions.push(word);
            continue;
        };
        let mut parts = option.splitn(2, |byte| *byte == b'=');
        let name = String::from_utf8_lossy(parts.next().unwrap_or_default());
        let joined = parts
            .next()
            .map(|value| OsStr::from_bytes(value).to_owned());
        let field = (command
            .args
            .iter()
            .find(|field| option_name(field) == name && is_typed(field)))
        .ok_or_else(|| format!("unknown option '--{name}'"))?;
        if field.kind == Kind::Flag {
            if joined.is_some() {
                return Err(format!("'--{name}' takes no value"));
            }
            if args.insert(field.name.clone(), json!(true)).is_some() {
                return Err(format!("'{name}' is there twice"));
            }
            continue;
        }
        let value = joined.as_ref().or_else(|| words.next());
        let value = value.ok_or_else(|| format!("'--{name}' needs a value"))?;
        set(&mut args, field, value, is_far)?;
    }
    let mut positions = positions.into_iter().peekable();
    let needed = |args: &Map<String, Value>| {
        let fields = command.args.iter().filter(|field| !field.optional);
        fields
            .filter(|field| !args.contains_key(&field.name))
            .count()
    };
    for field in command.args.iter().filter(|field| !field.optional) {
        if args.contains_key(&field.name) {
            continue;
        }
        let has_enough = positions.len() >= needed(&args);
        let is_given = positions
            .peek()
            .is_some_and(|word| is_pane(word) || has_enough && can_be_name(command, word));
        let is_own = field.kind == Kind::Pane && !is_given;
        if is_own && is_far {
            return Err("<pane> is missing: with '--on' it is one of the other machine".to_owned());
        }
        if is_own && let Some(own) = std::env::var_os("KEA_PANE") {
            set(&mut args, field, &own, is_far)?;
            continue;
        }
        if is_own {
            return Err("<pane> is missing, and this is not a pane of Kea".to_owned());
        }
        if field.kind == Kind::Keys && positions.peek().is_some() {
            let keys: Option<Vec<&str>> = positions.by_ref().map(|word| word.to_str()).collect();
            let keys = keys.ok_or_else(|| format!("'{}' is not UTF-8", field.name))?;
            args.insert(field.name.clone(), json!(keys));
            continue;
        }
        let word = (positions.next()).ok_or_else(|| format!("<{}> is missing", field.name))?;
        set(&mut args, field, word, is_far)?;
    }
    // `kea pick files main` in a pane looks in the project of that pane.
    let is_somewhere = ["project", "folder", "pane"]
        .iter()
        .any(|name| args.contains_key(*name));
    if command.name.starts_with("pick.")
        && !is_somewhere
        && !is_far
        && let Some(own) = std::env::var_os("KEA_PANE")
        && let Some(field) = command.args.iter().find(|field| field.name == "pane")
    {
        set(&mut args, field, &own, is_far)?;
    }
    // The system limits the length of an argument, on Linux to 128 KiB.
    if command.name == "pane.send"
        && let Some(text) = args.get_mut("text").filter(|text| *text == "-")
    {
        *text = json!(piped()?);
    }
    for word in positions {
        let text = word.to_str().unwrap_or_default();
        let choice = command.args.iter().find(|field| {
            let has = |values: &[String]| values.iter().any(|value| value == text);
            match &field.kind {
                Kind::Choice(values) => field.optional && has(values),
                // `kea editor show 5`. Beside another pane, a second one needs its name.
                Kind::Pane => command.args.iter().all(|field| field.optional),
                _ => false,
            }
        });
        match choice {
            Some(field) => set(&mut args, field, word, is_far)?,
            None => return Err(unknown_word(command, program, word)),
        }
    }
    Ok(Parsed::Args(args))
}

/// The text on the standard input, without the end of its last line, as a shell gives the output of a
/// command. The server says how long it can be.
fn piped() -> Result<String, String> {
    const MOST: u64 = 1 << 20;
    let mut text = Vec::new();
    let read = io::stdin().lock().take(MOST).read_to_end(&mut text);
    read.map_err(|e| format!("cannot read the text from the standard input: {e}"))?;
    let mut text = String::from_utf8(text).map_err(|_| "'text' is not UTF-8")?;
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}

fn unknown_word(command: &Command, program: Option<&Field>, word: &OsString) -> String {
    let choices = command.args.iter().filter_map(|field| match &field.kind {
        Kind::Choice(values) if field.optional => {
            Some(format!("; '{}' is {}", field.name, values.join("|")))
        }
        _ => None,
    });
    let program = program.map_or("", |_| "; a program comes after '--'");
    format!(
        "unknown argument '{}'{}{program}",
        word.display(),
        choices.collect::<String>()
    )
}

/// Whether somebody types it as an option.
fn is_typed(field: &Field) -> bool {
    field.kind != Kind::Program
}

/// The name of an argument as an option.
fn option_name(field: &Field) -> String {
    field.name.replace('_', "-")
}

/// Whether a word can be the name of the pane, when there are enough of them for each argument. In
/// `kea split down` and `kea pane press up enter`, the first one is something else, and the pane is the own
/// one. The server gives no pane such a name.
fn can_be_name(command: &Command, word: &OsString) -> bool {
    !kea_server::knows(command, word.to_str().unwrap_or_default())
}

/// A word for a pane, as the server wants it: a number, what a program has in `KEA_PANE`, or a name. A name goes
/// with the worker of the own pane, because the project of the caller is meant first.
pub fn pane(word: &str, is_far: bool) -> PaneName {
    if !word.is_empty()
        && word.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(id) = word.parse()
    {
        return PaneName::Id(PaneId(id));
    }
    let own = std::env::var("KEA_PANE").ok().filter(|_| !is_far);
    let own = own.as_deref().and_then(kea_client::with_worker);
    PaneName::Text(match own {
        Some((_, worker)) if kea_client::with_worker(word).is_none() => {
            format!("{word}@{}", worker.as_str())
        }
        _ => word.to_owned(),
    })
}

/// Whether a word is meant as a pane, and not as the next argument: `5`, or `5@3fa9c1d2`.
fn is_pane(word: &OsString) -> bool {
    let id = word.to_str().and_then(|word| word.split('@').next());
    id.is_some_and(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
}

/// `NAME=VALUE`, or `NAME` for the value that this process has. No error repeats a value.
fn variable(word: &OsStr) -> Result<(Text, Text), String> {
    let mut parts = word.as_bytes().splitn(2, |byte| *byte == b'=');
    let mut part = || parts.next().map(|part| OsStr::from_bytes(part).to_owned());
    let name = part().unwrap_or_default();
    if name.is_empty() {
        return Err("needs a name".to_owned());
    }
    match part().or_else(|| std::env::var_os(&name)) {
        Some(value) => Ok((name.into(), value.into())),
        None => Err(format!("has '{}', which is not set here", name.display())),
    }
}

fn set(
    args: &mut Map<String, Value>,
    field: &Field,
    word: &OsString,
    is_far: bool,
) -> Result<(), String> {
    if field.kind == Kind::Environment {
        let pair = variable(word).map_err(|why| format!("'{}' {why}", field.name))?;
        let all = args.entry(&field.name).or_insert_with(|| json!([]));
        all.as_array_mut()
            .expect("only this fills it")
            .push(json!(pair));
        return Ok(());
    }
    if field.kind == Kind::Path && is_far && !is_whole(Path::new(word)) {
        let why = "must be a whole path of the other machine, such as '/srv/shop', without '..'";
        return Err(format!("'{}' {why}", field.name));
    }
    let value =
        value(&field.kind, word, is_far).map_err(|why| format!("'{}' {why}", field.name))?;
    match args.insert(field.name.clone(), value) {
        None => Ok(()),
        Some(_) => Err(format!("'{}' is there twice", field.name)),
    }
}

/// A word as the value that the server wants. The server checks it again.
fn value(kind: &Kind, word: &OsString, is_far: bool) -> Result<Value, &'static str> {
    match kind {
        Kind::Path => {
            let path = absolute(Path::new(word))?.into_os_string();
            return Ok(json!(Text::from(path)));
        }
        Kind::Unknown(_) => return Err("has a type that this 'kea' does not know: update it"),
        _ => {}
    }
    let text = word.to_str().ok_or("is not UTF-8")?;
    // Rust also reads `+1` as a number, but that can be the name of a project.
    let digits = text.bytes().all(|b| b.is_ascii_digit());
    let number = || text.parse::<u64>().ok().filter(|_| digits).map(Value::from);
    match kind {
        Kind::Project => Ok(number().unwrap_or_else(|| json!(text))),
        Kind::Percent => (text.parse::<f64>().ok())
            .filter(|number| number.is_finite())
            .map(Value::from)
            .ok_or("is not a number"),
        // Only the server knows if it is right.
        Kind::Pane => Ok(json!(pane(text, is_far))),
        Kind::Tab | Kind::Number => number().ok_or("is not a number"),
        Kind::Choice(values) if !values.iter().any(|value| value == text) => {
            Err("is not one of the choices")
        }
        Kind::Keys => Ok(json!([text])),
        Kind::WholeProject
        | Kind::WholeWorker
        | Kind::WholeAgent
        | Kind::PickRow
        | Kind::Process
        | Kind::List(_) => serde_json::from_str(text).map_err(|_| "is not JSON"),
        _ => Ok(json!(text)),
    }
}

/// Nobody here knows what a part of a path means on another machine.
fn is_whole(path: &Path) -> bool {
    path.is_absolute() && path.components().all(|part| part != Component::ParentDir)
}

/// Only the command line knows the folder that a relative path starts from.
fn absolute(path: &Path) -> Result<PathBuf, &'static str> {
    let path = std::path::absolute(path).map_err(|_| "is not a path")?;
    // `a/link/..` is not `a` when `link` leads elsewhere, so only the system can say what it is.
    if path.components().any(|part| part == Component::ParentDir) {
        return path
            .canonicalize()
            .map_err(|_| "is a path that does not exist");
    }
    // Without a `/` at the end.
    Ok(path.components().collect())
}

// ---- Text for a person ----

fn usage(command: &Command) -> String {
    let mut usage = format!("kea {}", command.name.replace('.', " "));
    let typed = command.args.iter().filter(|field| is_typed(field));
    let (optional, needed): (Vec<_>, Vec<_>) = typed.partition(|f| f.optional);
    for field in needed {
        match &field.kind {
            Kind::Keys => usage += &format!(" <{}>...", field.name),
            Kind::Choice(values) => usage += &format!(" <{}>", values.join("|")),
            _ => usage += &format!(" <{}>", field.name),
        }
    }
    for field in optional {
        let (name, kind) = (option_name(field), &field.kind);
        if *kind == Kind::Flag {
            usage += &format!(" [--{name}]");
            continue;
        }
        usage += &format!(" [--{name} <{}>]", kind_name(kind));
    }
    if command.args.iter().any(|field| field.kind == Kind::Program) {
        usage += " [-- <program> <arguments>]";
    }
    usage
}

fn kind_name(kind: &Kind) -> String {
    match kind {
        Kind::Text => "text".to_owned(),
        Kind::Path => "path".to_owned(),
        Kind::Project => "project".to_owned(),
        Kind::Tab => "tab".to_owned(),
        Kind::Pane => "pane".to_owned(),
        Kind::Percent => "percent".to_owned(),
        Kind::Number => "number".to_owned(),
        Kind::Flag => "true|false".to_owned(),
        Kind::Rows => "rows".to_owned(),
        Kind::EditorPicture => "layers".to_owned(),
        Kind::EditorView => "editor".to_owned(),
        Kind::Asked => "question".to_owned(),
        Kind::Diagnosis => "diagnosis".to_owned(),
        Kind::Places => "places".to_owned(),
        Kind::Colours => "colours".to_owned(),
        Kind::Lines => "lines".to_owned(),
        Kind::Choice(values) => values.join("|"),
        Kind::WholeProject => "whole project".to_owned(),
        Kind::WholeWorker => "worker".to_owned(),
        Kind::WholeAgent => "agent".to_owned(),
        Kind::PickRow => "row".to_owned(),
        Kind::Program => "program".to_owned(),
        Kind::Environment => "NAME[=VALUE]".to_owned(),
        Kind::Process => "process".to_owned(),
        Kind::Keys => "keys".to_owned(),
        Kind::Exit => "exit".to_owned(),
        Kind::List(kind) => format!("list of {}", kind_name(kind)),
        Kind::Unknown(_) => "unknown type".to_owned(),
    }
}

fn command_help(command: &Command) -> String {
    let mut help = format!("{}.\n\nUsage: {}\n", command.about, usage(command));
    if let Some(short) = &command.short {
        help += &format!("Short: kea {short}\n");
    }
    for (title, fields) in [("Arguments", &command.args), ("Result", &command.result)] {
        if !fields.is_empty() {
            help += &format!("\n{title}:\n");
        }
        for field in fields {
            let about = &field.about;
            let is_argument = title == "Arguments";
            let name = match is_argument {
                true => option_name(field),
                false => field.name.clone(),
            };
            let own = match field.kind == Kind::Pane && is_argument && !field.optional {
                true => ". Without it, in a pane of Kea: that pane",
                false => "",
            };
            help += &format!("  {name:<10} {about}{own}\n");
        }
    }
    clean_lines(&help)
}

fn says_guide(guide: String, json: bool) -> String {
    match json {
        true => format!("{}\n", json!({ "guide": guide })),
        false => guide,
    }
}

fn help(built_in: &str, json: bool, commands: &[Command]) -> String {
    if json {
        return format!("{}\n", json!({ "commands": commands }));
    }
    let commands = list(&commands.iter().collect::<Vec<_>>());
    format!("{built_in}\nCommands of the server:\n{commands}")
}

fn list(commands: &[&Command]) -> String {
    let line = |c: &&Command| format!("  {}\n      {}\n", usage(c), c.about);
    clean_lines(&commands.iter().map(line).collect::<String>())
}

/// The types that have a form of their own, and everything else by its shape.
fn show_result(text: &mut String, command: &Command, mut result: Map<String, Value>) {
    if command.result.iter().any(|field| field.kind == Kind::Rows) {
        *text += &rows(command, &result);
        for field in &command.result {
            if let (Kind::EditorPicture, Some(picture)) = (&field.kind, result.get(&field.name)) {
                *text += &layers(picture);
            }
        }
        return;
    }
    if let Some(field) = command
        .result
        .iter()
        .find(|field| field.kind == Kind::Lines)
    {
        *text += &lines_of(result[&field.name].as_str().unwrap_or_default());
        return;
    }
    for Field { name, kind, .. } in &command.result {
        // A project from a newer server that this program cannot read is shown by its shape.
        let form = match (kind, result.get(name)) {
            (Kind::WholeProject, Some(value)) => {
                serde_json::from_value(value.clone()).ok().map(tree)
            }
            (Kind::EditorView, Some(value)) => serde_json::from_value(value.clone()).ok().map(view),
            (Kind::Asked, Some(value)) => {
                (serde_json::from_value(value.clone()).ok()).map(|asked| question(&asked))
            }
            (Kind::Diagnosis, Some(value)) => {
                serde_json::from_value(value.clone()).ok().map(diagnosis)
            }
            (Kind::Places, Some(value)) => serde_json::from_value(value.clone()).ok().map(places),
            (Kind::Exit, Some(value)) => (serde_json::from_value(value.clone()).ok())
                .map(|exit| format!("{}\n", how_it_ended(exit))),
            (Kind::List(kind), Some(value)) if **kind == Kind::WholeProject => {
                serde_json::from_value(value.clone()).ok().map(table)
            }
            (Kind::List(kind), Some(value)) if **kind == Kind::WholeWorker => {
                serde_json::from_value(value.clone()).ok().map(workers)
            }
            (Kind::List(kind), Some(value)) if **kind == Kind::WholeAgent => {
                serde_json::from_value(value.clone()).ok().map(agents)
            }
            (Kind::List(kind), Some(value)) if **kind == Kind::PickRow => {
                // The rows are the whole result, for another program. A notice says what is missing.
                if let Ok(rows) = serde_json::from_value(value.clone()) {
                    *text += &picked(rows);
                    return;
                }
                None
            }
            _ => None,
        };
        if let Some(form) = form {
            result.remove(name);
            *text += &form;
        }
    }
    show_fields(text, 0, &result);
}

/// What an editor shows over its text, each with a line before it that says where it stands. The numbers count
/// from 0. The highlights are only in the JSON.
fn layers(picture: &Value) -> String {
    let word = |value: &Value| match value {
        Value::String(text) => text.clone(),
        value => value.to_string(),
    };
    let mut text = format!(
        "-- keys go to: {}, mode: {}, waits for a key: {}\n",
        word(&picture["keys_go_to"]),
        word(&picture["mode"]),
        word(&picture["waits"])
    );
    let cursor = &picture["cursor"];
    text += &format!(
        "-- cursor: grid {}, row {}, column {}, {}\n",
        cursor["grid"],
        cursor["row"],
        cursor["col"],
        word(&cursor["shape"])
    );
    for layer in picture["layers"].as_array().into_iter().flatten() {
        text += &format!(
            "-- {} grid {}: {}x{}",
            word(&layer["kind"]),
            layer["grid"],
            layer["cols"],
            layer["rows"]
        );
        if let Some(over) = layer["over"].as_str() {
            text += &format!(", over the {over} from row {}", layer["row"]);
        }
        if layer["kind"] == "float" {
            text += &format!(", column {}, zindex {}", layer["col"], layer["zindex"]);
        }
        text.push('\n');
        // The rows of the pane are above.
        if layer["kind"] != "pane" {
            for row in layer["screen"].as_array().into_iter().flatten() {
                text.extend(
                    row.as_str()
                        .unwrap_or_default()
                        .chars()
                        .filter(|c| !c.is_control()),
                );
                text.push('\n');
            }
        }
    }
    text
}

/// The rows of a terminal as they are, so that they can go into a file or another program. Without
/// the empty ones at the end.
fn rows(command: &Command, result: &Map<String, Value>) -> String {
    let fields = command.result.iter().filter(|f| f.kind == Kind::Rows);
    let rows = fields.filter_map(|field| result.get(&field.name)?.as_array());
    let mut text = String::new();
    for row in rows.flatten().filter_map(Value::as_str) {
        // A server takes them out, but this goes to a terminal, and the server can be an older one.
        text.extend(row.chars().filter(|c| !c.is_control()));
        text.push('\n');
    }
    match text.trim_end_matches('\n') {
        "" => String::new(),
        rows => format!("{rows}\n"),
    }
}

/// The lines of a file as they are, but for what a terminal would obey.
fn lines_of(text: &str) -> String {
    let harmless = |c: &char| matches!(c, '\n' | '\t') || !c.is_control();
    let mut text: String = text.chars().filter(harmless).collect();
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

/// What a person sees in an editor. The text of the selection is the last, as it is.
fn view(view: EditorView) -> String {
    let what = match view.holds {
        Holds::File { file } => folder(file),
        Holds::Unnamed => "a text without a name".to_owned(),
        Holds::Help { name } => format!("help, {}", folder(name)),
        Holds::Terminal { name } => format!("a terminal of Neovim, {}", folder(name)),
        Holds::Other { name } => format!("no file, but {}", folder(name)),
    };
    let unsaved = if view.unsaved { ", not saved" } else { "" };
    let mut text = format!("pane {}: {what}{unsaved}\n", view.pane.0);
    if let Some(root) = view.folder {
        text += &format!("folder: {}\n", folder(root));
    }
    text += &format!(
        "cursor: line {}, column {} (byte {})\nin view: lines {}-{} of {}\nmode: {}\n",
        view.cursor.line,
        view.cursor.column,
        view.cursor.byte,
        view.in_view.first,
        view.in_view.last,
        view.lines,
        clean(&view.mode)
    );
    // The line of a question is the same question again.
    if let Some(asked) = &view.question {
        text += &question(asked);
    } else if let Some(line) = &view.command_line {
        text += &format!("command line: {}\n", clean(line));
    }
    if let Some(selected) = view.selection {
        text += &format!("selected: {}\n", selection(&selected.range));
        text += &lines_of(&selected.text);
    }
    text
}

/// Such as `asks (question 3): Save a.txt?`, and a line for each choice.
fn question(asked: &kea_client::Asked) -> String {
    let text: Vec<_> = asked.text.lines().map(clean).collect();
    let mut all = format!("asks (question {}): {}\n", asked.number, text.join("\n  "));
    for (at, choice) in asked.choices.iter().enumerate() {
        all += &format!("  {}. {}\n", at + 1, clean(choice));
    }
    all
}

/// The word comes first, because an empty list says nothing without it.
fn diagnosis(found: Diagnosis) -> String {
    let mut text = match (found.truth, found.total) {
        (Truth::Fresh, 0) => "fresh: the servers found nothing in this text\n".to_owned(),
        (Truth::Fresh, _) => "fresh: the servers looked at exactly this text\n".to_owned(),
        (Truth::Settled, 0) => {
            "settled: the servers sent nothing to report after the last change. Likely, not sure\n"
                .to_owned()
        }
        (Truth::Settled, _) => {
            "settled: the servers sent this after the last change. Likely, not sure\n".to_owned()
        }
        (Truth::NotKnown { why }, 0) => {
            format!(
                "not known: {}. The empty list does not say that all is good\n",
                doubt(why)
            )
        }
        (Truth::NotKnown { why }, _) => {
            format!(
                "not known: {}. The list can be old or not whole\n",
                doubt(why)
            )
        }
    };
    for one in found.list {
        let severity = match one.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
            Severity::Hint => "hint",
        };
        let from: Vec<_> = one.source.into_iter().chain(one.code).collect();
        let from = match from.is_empty() {
            true => String::new(),
            false => format!(" [{}]", from.join(" ")),
        };
        let line = format!("{severity}: {}{from}", one.text.replace('\n', "\n    "));
        text += &format!("{}: {}", at(one.file, &one.start), lines_of(&line));
    }
    if !found.files.is_empty() {
        text += "files:\n";
    }
    for file in found.files {
        let unsaved = if file.unsaved { ", not saved" } else { "" };
        text += &format!("  {}{unsaved}: {}", folder(file.file), word(file.truth));
        let servers: Vec<_> = (file.servers.iter())
            .map(|server| format!("{} {}", clean(&server.name), word(server.truth)))
            .collect();
        if !servers.is_empty() {
            text += &format!(" ({})", servers.join("; "));
        }
        text.push('\n');
    }
    text
}

fn word(truth: Truth) -> String {
    match truth {
        Truth::Fresh => "fresh".to_owned(),
        Truth::Settled => "settled".to_owned(),
        Truth::NotKnown { why } => format!("not known, {}", doubt(why)),
    }
}

fn doubt(why: Doubt) -> &'static str {
    match why {
        Doubt::NotOpen => "no editor has it open",
        Doubt::NoServer => "no language server runs for it",
        Doubt::NeverSent => "the server never sent any",
        Doubt::Starting => "the server still starts",
        Doubt::Working => "the server is still at work",
        Doubt::Silent => "the server said nothing after the last change",
        Doubt::Failed => "the server gave an error",
        Doubt::Ended => "the server has ended",
        Doubt::Busy => "an editor did not answer",
        Doubt::Unknown => "for a reason that this 'kea' does not know",
    }
}

/// Such as `/srv/shop/cart.rs:4:2`, with the column in characters.
fn at(file: Text, spot: &Spot) -> String {
    format!("{}:{}:{}", folder(file), spot.line, spot.column)
}

fn places(found: Places) -> String {
    if found.list.is_empty() {
        return "the servers found nothing\n".to_owned();
    }
    let mut text = String::new();
    for place in found.list {
        let what = match place.symbol {
            None => place.text.unwrap_or_default(),
            Some(symbol) => {
                let kind = symbol.kind.unwrap_or_default();
                let within = symbol.within.map(|name| format!(" in {name}"));
                format!("{kind} {}{}", symbol.name, within.unwrap_or_default())
            }
        };
        text += &format!("{}: {}\n", at(place.file, &place.start), clean(&what));
    }
    text
}

/// Such as `lines 3-5`.
pub fn selection(range: &Selection) -> String {
    let (start, end) = (range.start, range.end);
    let ends = |what: &str| {
        format!(
            "{what} {}:{} to {}:{}",
            start.line, start.column, end.line, end.column
        )
    };
    match range.kind {
        Selected::Lines => format!("lines {}-{}", start.line, end.line),
        Selected::Chars => ends("characters from"),
        Selected::Block => ends("a block from"),
    }
}

/// One line for each project.
fn table(projects: Vec<Project>) -> String {
    if projects.is_empty() {
        return "No projects.\n".to_owned();
    }
    let head = ["ID", "NAME", "TABS", "PANES", "HIDDEN", "FOLDERS"];
    let mut rows = vec![head.map(str::to_owned)];
    for project in projects {
        let panes: usize = project.tabs.iter().map(|tab| count(&tab.layout)).sum();
        let folders: Vec<_> = project.folders.into_iter().map(folder).collect();
        rows.push([
            project.id.0.to_string(),
            clean(&project.name),
            project.tabs.len().to_string(),
            panes.to_string(),
            project.hidden.len().to_string(),
            folders.join(", "),
        ]);
    }
    use Side::{Left, Right};
    columns(&rows, [Left, Left, Right, Right, Right, Left])
}

/// One line for each worker.
fn workers(workers: Vec<Worker>) -> String {
    if workers.is_empty() {
        return "No workers.\n".to_owned();
    }
    let head = ["ID", "PROJECT", "STATE", "PROCESS", "WITHOUT A PANE"];
    let mut rows = vec![head.map(str::to_owned)];
    for worker in workers {
        let (state, pid) = match worker.state {
            WorkerState::Connecting => ("connecting", None),
            WorkerState::Running { pid } => ("running", Some(pid)),
            WorkerState::Orphan { pid } => ("orphan", Some(pid)),
            WorkerState::Silent => ("silent", None),
            WorkerState::Foreign => ("foreign", None),
            WorkerState::TooOld { pid } => ("too old", Some(pid)),
            WorkerState::TooNew { pid } => ("too new", Some(pid)),
        };
        let or_none = |number: Option<String>| number.unwrap_or_else(|| "-".to_owned());
        rows.push([
            worker.id.as_str().to_owned(),
            or_none(worker.project.map(|id| id.0.to_string())),
            state.to_owned(),
            or_none(pid.map(|pid| pid.to_string())),
            (worker.others.len() + worker.left_out).to_string(),
        ]);
    }
    use Side::{Left, Right};
    columns(&rows, [Left, Right, Left, Right, Right])
}

/// One line for each pane whose program has a status.
fn agents(agents: Vec<Agent>) -> String {
    if agents.is_empty() {
        return "No agents.\n".to_owned();
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_secs());
    let head = ["PROJECT", "TAB", "PANE", "NAME", "AGENT", "STATUS", "SINCE"];
    let mut rows = vec![head.map(str::to_owned)];
    for agent in agents {
        let reported = agent.status.reported;
        rows.push([
            clean(&agent.name),
            agent
                .tab
                .map_or("hidden".to_owned(), |tab| tab.0.to_string()),
            agent.status.pane.0.to_string(),
            (agent.pane_name).map_or("-".to_owned(), |name| clean(name.as_str())),
            (reported.app).map_or("-".to_owned(), |app| clean(&app)),
            status(reported.status),
            // The clock of another machine can be ahead of this one.
            (reported.since).map_or("-".to_owned(), |since| ago(now.saturating_sub(since))),
        ]);
    }
    use Side::{Left, Right};
    columns(&rows, [Left, Right, Right, Left, Left, Left, Left])
}

/// One line for each: the path of a file, or `path:line:column: text`.
fn picked(rows: Vec<PickRow>) -> String {
    let line = |row: PickRow| {
        let file = folder(row.file);
        match (row.line, row.column) {
            (Some(line), Some(column)) => {
                format!("{file}:{line}:{column}: {}\n", clean(&row.text))
            }
            _ => format!("{file}\n"),
        }
    };
    rows.into_iter().map(line).collect()
}

/// Such as `blocked, permission`.
pub fn status(status: ProgramStatus) -> String {
    let text = match status {
        ProgramStatus::Idle => "idle",
        ProgramStatus::Working => "working",
        ProgramStatus::Blocked { kind: None } => "blocked",
        ProgramStatus::Blocked { kind: Some(need) } => match need {
            Need::Permission => "blocked, permission",
            Need::Question => "blocked, question",
            Need::Auth => "blocked, sign-in",
        },
        ProgramStatus::Done => "done",
        ProgramStatus::Error => "error",
    };
    text.to_owned()
}

fn ago(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => (seconds, "s"),
        60..3600 => (seconds / 60, "m"),
        3600..86400 => (seconds / 3600, "h"),
        _ => (seconds / 86400, "d"),
    };
    format!("{count}{unit} ago")
}

/// Where a text is in its column.
#[derive(Clone, Copy)]
pub enum Side {
    Left,
    Right,
}

/// Each column is as wide as its widest text.
pub fn columns<const N: usize>(rows: &[[String; N]], sides: [Side; N]) -> String {
    let width = |at: usize| rows.iter().map(|row| row[at].chars().count()).max();
    let widths: [usize; N] = std::array::from_fn(|at| width(at).unwrap_or(0));
    let line = |row: &[String; N]| {
        let cells = row.iter().zip(widths).zip(sides);
        let cells = cells.map(|((text, width), side)| match side {
            Side::Left => format!("{text:<width$}"),
            Side::Right => format!("{text:>width$}"),
        });
        format!("{}\n", cells.collect::<Vec<_>>().join("  ").trim_end())
    };
    rows.iter().map(line).collect()
}

fn count(layout: &Layout) -> usize {
    match layout {
        Layout::Pane(_) => 1,
        Layout::Split { parts, .. } => parts.iter().map(|part| count(&part.layout)).sum(),
    }
}

/// A line for each pane, indented by its splits.
fn tree(project: Project) -> String {
    let mut text = format!("project {}: {}\n", project.id.0, clean(&project.name));
    for path in project.folders {
        text += &format!("  folder: {}\n", folder(path));
    }
    for tab in project.tabs {
        text += &match tab.name {
            Some(name) => format!("  tab {}: {}\n", tab.id.0, clean(&name)),
            None => format!("  tab {}\n", tab.id.0),
        };
        show_layout(&mut text, 4, "", tab.layout);
    }
    if !project.hidden.is_empty() {
        text += "  hidden:\n";
    }
    for hidden in project.hidden {
        show_layout(&mut text, 4, "", Layout::Pane(hidden.pane));
    }
    text
}

pub fn how_it_ended(exit: Exit) -> String {
    match exit {
        Exit::Code(code) => format!("ended with code {code}"),
        Exit::Signal(signal) => format!("ended by signal {signal}"),
        Exit::Unknown => "ended, and nobody saw how".to_owned(),
    }
}

fn life(state: Life) -> String {
    match state {
        Life::Starting => "starting".to_owned(),
        Life::Running { .. } => "running".to_owned(),
        Life::Ended(exit) => how_it_ended(exit),
        Life::Ending => "ending".to_owned(),
        Life::Lost => "lost".to_owned(),
        Life::Restarting { .. } | Life::StartingAgain => "restarting".to_owned(),
    }
}

/// The file of an editor and what became of its Neovim, such as `editor, running: /srv/a.rs`.
pub fn editor(editor: &Editor) -> String {
    format!(
        "editor, {}{}: {}",
        life(editor.state),
        if editor.unsaved { ", not saved" } else { "" },
        folder(editor.file.clone())
    )
}

/// A program and what became of it, such as `claude, running`.
pub fn program(terminal: &Terminal) -> String {
    let state = life(terminal.state);
    // The same for `/usr/bin/bash` and `bash`.
    let command = OsString::from(terminal.command.clone());
    let name = Path::new(&command).file_name().unwrap_or(&command);
    let screen = match terminal.screen {
        ScreenState::Off => ", screen off (see 'kea pane reset')",
        _ => "",
    };
    format!("{}, {state}{screen}", clean(&name.to_string_lossy()))
}

/// `share`: how much of the split around it this takes.
fn show_layout(text: &mut String, indent: usize, share: &str, layout: Layout) {
    *text += &format!("{:indent$}{share}", "");
    match layout {
        Layout::Pane(Pane {
            id,
            name,
            folder: path,
            content,
        }) => {
            let content = match content {
                Content::Empty => "  empty".to_owned(),
                Content::Terminal(terminal) => format!("  {}", program(&terminal)),
                Content::Editor(shown) => format!("  {}", editor(&shown)),
                Content::Unknown(_) => " (this 'kea' does not know what is in it)".to_owned(),
            };
            let name = name.map_or(String::new(), |name| format!(": {}", clean(name.as_str())));
            *text += &format!("pane {}{name}{content}  {}\n", id.0, folder(path));
        }
        Layout::Split { axis, parts } => {
            *text += match axis {
                Axis::Row => "left to right:\n",
                Axis::Column => "top to bottom:\n",
            };
            for part in parts {
                let share = format!("{}%  ", f64::from(part.share) / 100.0);
                show_layout(text, indent + 2, &share, part.layout);
            }
        }
    }
}

pub fn folder(path: Text) -> String {
    clean(&OsString::from(path).to_string_lossy())
}

/// A text without the characters that a terminal would obey, and without those that turn or hide
/// text. A path or a name can have some.
pub fn clean(text: &str) -> String {
    let mut clean = String::new();
    for c in text.chars() {
        match c.is_control() || turns_or_hides(c) {
            true => clean.extend(c.escape_default()),
            false => clean.push(c),
        }
    }
    clean
}

/// The same for a text of several lines, such as a help or an error. Another machine can have written it.
pub fn clean_lines(text: &str) -> String {
    text.split('\n').map(clean).collect::<Vec<_>>().join("\n")
}

/// Any result, by its shape alone. A field without a value is left out: a word for it could also
/// be a value.
fn show_fields(text: &mut String, indent: usize, fields: &Map<String, Value>) {
    for (name, value) in fields {
        if is_nothing(value) {
            continue;
        }
        *text += &format!("{:indent$}{}:", "", clean(name));
        show(text, indent, value);
    }
}

fn is_nothing(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(entries) => entries.is_empty(),
        Value::Object(fields) => fields.values().all(is_nothing),
        _ => false,
    }
}

/// The value of a field or an entry, after its name or its `-`.
fn show(text: &mut String, indent: usize, value: &Value) {
    match value {
        // An entry of a list: its `-` stays, so that the others can be counted.
        value if is_nothing(value) => text.push('\n'),
        Value::Object(fields) => {
            text.push('\n');
            show_fields(text, indent + 2, fields);
        }
        Value::Array(entries) => {
            text.push('\n');
            for entry in entries {
                *text += &format!("{:1$}-", "", indent + 2);
                match entry {
                    // The first field is on the line of the `-`.
                    Value::Object(fields) if !is_nothing(entry) => {
                        let mut entry = String::new();
                        show_fields(&mut entry, indent + 4, fields);
                        *text += &entry[indent + 3..];
                    }
                    entry => show(text, indent + 2, entry),
                }
            }
        }
        Value::String(value) => *text += &format!(" {}\n", clean(value)),
        value => *text += &format!(" {value}\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server of today sends none, so nothing from outside can test this.
    #[test]
    fn no_row_of_a_server_moves_the_cursor_of_a_reader() {
        let command = serde_json::json!({
            "name": "pane.capture", "about": "", "args": [],
            "result": [{"name": "screen", "about": "", "type": "rows", "optional": false}],
        });
        let command = serde_json::from_value(command).unwrap();
        let result = serde_json::json!({"screen": ["a\u{1b}[2Jb\u{9b}1mc\u{7f}", "", "漢", ""]});
        let text = rows(&command, result.as_object().unwrap());
        assert_eq!(text, "a[2Jb1mc\n\n漢\n");
    }
}
