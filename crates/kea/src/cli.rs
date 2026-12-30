//! The command line: it runs a command of the server. It asks the server for the descriptions, and
//! makes the arguments, the help, and the output from them. When no server runs, it has those of the
//! server that it would start, which is this same program. So a wrong word starts none.

use std::ffi::OsString;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_client::dropped;
use kea_client::words::{
    Caller, Found, Parsed, arguments, check_later, find, is_help, option_name, usage,
};
use kea_client::{
    Agent, AgentRole, Axis, Called, Command, Connection, Contact, Content, Diagnosis, Doubt,
    Editor, EditorView, Error, Exit, Field, Harness, Helps, Holds, Kind, Layout, Life, Link,
    Machine, Need, Owner, Pane, PaneId, PaneImage, PaneName, PickRow, Places, Plugin, PluginState,
    Profile, ProgramStatus, Project, Reason, Refused, Role, ScreenState, Selected, Selection,
    Severity, Spot, Stage, Start, Status, Terminal, Text, There, Truth, Worker, WorkerState,
};
use kea_server::{Begun, Outcome, turns_or_hides};
use serde_json::{Map, Value, json};
use tokio::time::{Instant, timeout_at};

use crate::guide::{self, ServerReads};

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
    /// The words for an agent at its start, with its project.
    Hello,
    /// Writes what tells an agent about Kea.
    SetUp(Harness),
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

    /// `agent`: set this one up, and do not print the guide.
    pub fn guide(options: Options, agent: Option<Harness>) -> Result<Invocation, String> {
        Invocation::new(options, agent.map_or(Wanted::Guide, Wanted::SetUp))
    }

    pub fn hello(options: Options) -> Result<Invocation, String> {
        Invocation::new(options, Wanted::Hello)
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

/// The person said no to a question.
const SAID_NO: u8 = 4;

/// Whether the command gives the answer to a question.
fn gives_answer(command: &Command) -> bool {
    ["pick.show", "pick.wait"].contains(&&*command.name)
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
        Ok(Line::There(Box::new(link)))
    }

    fn is_far(&self) -> bool {
        matches!(self, Place::There(_))
    }
}

/// A connection to the server. Only one to another machine can come back.
pub enum Line {
    Here(Connection),
    There(Box<Link>),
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
        match status {
            Status::Waiting {
                why: why @ Error::SignInRefused(_),
                ..
            } => say(&format!("{why}\n{}", by_hand(&name))),
            Status::Waiting { tried: 1, why, .. } => {
                say(&format!("{why}\nTrying again until it works"));
            }
            _ => {}
        }
    });
    let link = link.await?;
    say(&format!("connected to {name} again"));
    Ok(link)
}

/// What a person does after a refused sign-in, which Kea does not try again by itself for an hour.
pub fn by_hand(name: &str) -> String {
    format!("Unlock your keys, then run `kea machine connect {name}` to try again.")
}

/// Tells a person what becomes of the connection to another machine.
fn say(text: &str) {
    let _ = writeln!(io::stderr(), "kea: {}", clean_lines(text));
}

impl From<Error> for Failure {
    fn from(error: Error) -> Failure {
        match error {
            Error::Unreachable(why) | Error::SignInRefused(why) => {
                Failure::NoWay(NoWay::Unreachable, why)
            }
            Error::WrongMachine(why) => Failure::NoWay(NoWay::WrongMachine, why),
            Error::Refused(refused) => Failure::Refused(refused.reason, refused.why),
            error => Failure::Other(error.to_string()),
        }
    }
}

pub fn run(invocation: Invocation) -> ExitCode {
    let json = invocation.json;
    let until = limit(&invocation);
    let commands = kea_server::commands();
    let is_command = |so: fn(&Command) -> bool| match &invocation.wanted {
        Wanted::Call(words) => {
            matches!(find(&commands, words), Ok(Found::Command(command, _)) if so(command))
        }
        _ => false,
    };
    let asks = is_command(gives_answer);
    let ends_as_program = match &invocation.wanted {
        Wanted::Attach(_) => true,
        Wanted::Call(_) => is_command(|command| tells_exit(command).is_some()),
        Wanted::Help(_)
        | Wanted::Events
        | Wanted::Guide
        | Wanted::Hello
        | Wanted::SetUp(_)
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
        Failure::Refused(reason @ Reason::TimeLimit, why) if asks => {
            (TIME_OVER, json!(reason), why)
        }
        // As without a server: nobody is there to answer.
        Failure::Refused(reason @ Reason::NoWindow, why) => (3, json!(reason), why),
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
    match arguments(command, words, &caller(invocation.on.is_some())) {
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

const HELLO_WAITS: Duration = Duration::from_secs(2);

/// The lines about the project of this pane, when it has a small folder or is of another machine, and about what its
/// agent is to the others.
async fn own_place(profile: &Profile) -> Option<String> {
    let socket = profile.socket().ok()?;
    let line = Connection::open(&socket, Role::CommandLine).await.ok()?;
    // The first change is all that is there now.
    let now = line.subscribe(None).await.ok()?.next().await.ok()?;
    let (all, tasks) = (now.changed, now.tasks.unwrap_or_default());
    let own = std::env::var("KEA_PANE").ok()?;
    let project = guide::project_of(&all, &own)?;
    let pane = PaneId(own.split_once('@')?.0.parse().ok()?);
    let place = match (&project.owner, project.notes_folder.clone()) {
        (Owner::Guest { guest_of }, _) => guide::guest_lines(guest_of),
        (Owner::Here {}, Some(folder)) => {
            let args = Map::from_iter([("project".to_owned(), json!(project.id))]);
            let shown = line.call("project.show".to_owned(), args).await.ok();
            let goal = shown.and_then(|mut shown| shown.result.remove("goal"));
            let goal = goal.as_ref().and_then(Value::as_str);
            guide::project_lines(&project.name, goal, folder)
        }
        (Owner::Here {}, None) => String::new(),
    };
    let role = AgentRole::of(pane, &all, &tasks);
    let rules = match role {
        AgentRole::Orchestrator { .. } => guide::orchestrator_rules(profile),
        AgentRole::Helper(_) | AgentRole::None => String::new(),
    };
    Some(place + &guide::role_lines(role, &all, &tasks) + &rules)
}

/// Asks the server of this machine about the pane that this program runs in. `answer`: a message that came here.
async fn asks_own(
    profile: &Profile,
    answer: Option<u64>,
) -> Result<Option<Map<String, Value>>, Error> {
    let socket = profile.socket().map_err(Error::Unreachable)?;
    let connection = match Connection::open(&socket, Role::CommandLine).await {
        Err(Error::NoServer) => return Ok(None),
        connection => connection?,
    };
    let mut args = Map::new();
    if let Some(answer) = answer {
        args.insert("answer".to_owned(), json!(answer));
        if let Ok(own) = std::env::var("KEA_PANE") {
            args.insert("own".to_owned(), json!(own));
        }
    }
    let asked = connection.call("pane.own".to_owned(), args).await?;
    Ok(Some(asked.result))
}

/// What `--on` says to the other machine of who calls. `None`: a person, outside of Kea. The server here finds the
/// pane by the process. `KEA_PANE` only makes it stricter, where the server cannot know, such as in `tmux`.
async fn own_pane(profile: &Profile) -> Result<Option<There>, Failure> {
    // Also in a pane: in an editor, for a task, or for a plugin, the server started it.
    let in_pane = ["KEA_PANE", "KEA_STARTED"]
        .iter()
        .any(|name| std::env::var_os(name).is_some());
    let own = match asks_own(profile, None).await {
        // A server from before an update does not know the command.
        Err(Error::Refused(refused)) if refused.reason == Reason::UnknownCommand => {
            if in_pane {
                let why = "the server here is older than this program, and cannot say which pane calls. Restart it \
                           with 'kea server stop', then 'kea server start'. The programs go on";
                return Err(Failure::Other(why.to_owned()));
            }
            return Ok(None);
        }
        own => own?,
    };
    let Some(mut own) = own else {
        if in_pane {
            let why = format!(
                "no server runs here that can say which pane calls. Start it with: kea server start --profile {}",
                profile.name()
            );
            return Err(Failure::NoServer(why));
        }
        return Ok(None);
    };
    let pane = own.remove("pane");
    if pane.is_none() && !in_pane {
        return Ok(None);
    }
    let project = own.remove("project").zip(own.remove("project_name"));
    let cloud = own.remove("project_cloud");
    let project = project.map(|(id, name)| json!({ "id": id, "name": name, "cloud": cloud }));
    let owner = own
        .remove("project_machine")
        .zip(own.remove("project_host"));
    // A helper of a project of another machine says that one, so that what it starts there goes to the project.
    let (project, guest_of) = match (project, owner) {
        (Some(project), Some((machine, host))) => {
            let guest_of = json!({ "machine": machine, "host": host, "project": project });
            (None, Some(guest_of))
        }
        (project, _) => (project, None),
    };
    let there = [
        ("project", project),
        ("guest_of", guest_of),
        ("machine", own.remove("machine")),
        ("host", own.remove("host")),
        ("pane", pane),
        ("name", own.remove("name")),
        ("app", own.remove("app")),
    ];
    let there = there
        .into_iter()
        .filter_map(|(name, value)| Some((name.to_owned(), value?)));
    serde_json::from_value(Value::Object(there.collect()))
        .map(Some)
        .map_err(|e| {
            Failure::Other(format!(
                "cannot read what the server says of this pane: {e}"
            ))
        })
}

/// Before a pane answers a message on the machine that sent it: the server here knows who that was, and the far one
/// cannot.
async fn check_answer(
    profile: &Profile,
    line: &Line,
    args: &Map<String, Value>,
) -> Result<(), Failure> {
    let Some(answer) = args.get("answer").and_then(Value::as_u64) else {
        return Ok(());
    };
    let own = asks_own(profile, Some(answer)).await?.unwrap_or_default();
    let pane = match args.get("pane") {
        Some(Value::String(name)) => json!(numbered(line, PaneName::Text(name.clone())).await?),
        pane => pane.cloned().unwrap_or_default(),
    };
    let machine = String::from(line.connection().identity().clone());
    let is_asker =
        own.get("asked_machine") == Some(&json!(machine)) && own.get("asked_pane") == Some(&pane);
    match is_asker {
        true => Ok(()),
        false => Err(Failure::Refused(
            Reason::InvalidParams,
            format!("message {answer} did not come from that pane to yours. Nothing was sent"),
        )),
    }
}

/// What a message that did not leave adds to its error.
fn not_delivered(wanted: &Wanted) -> &'static str {
    match sends(wanted) {
        true => ". The message was not delivered",
        false => "",
    }
}

fn sends(wanted: &Wanted) -> bool {
    let Wanted::Call(words) = wanted else {
        return false;
    };
    let commands = kea_server::commands();
    matches!(find(&commands, words), Ok(Found::Command(command, _)) if command.name == "message.send")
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
            let (text, code) = crate::machines::run(&profile, wanted, json).await?;
            return Ok(Done { text, code });
        }
        Wanted::Settings(wanted) => {
            return crate::settings::run(&profile, wanted, json).map(Done::said);
        }
        Wanted::Theme(wanted) => {
            let (text, code) = crate::theme::run(&profile, wanted, json)?;
            return Ok(Done { text, code });
        }
        Wanted::SetUp(Harness::Pi) => {
            return crate::guide::set_up_pi(&profile, json).map(Done::said);
        }
        Wanted::SetUp(Harness::Claude) => {
            let server = settings_of_server(&profile).await?;
            return crate::guide::set_up_claude(&profile, server, json).map(Done::said);
        }
        Wanted::Hello => {
            // Whoever waits for it is an agent that starts: no server, or a slow one, and it has the words alone.
            let place = tokio::time::timeout(HELLO_WAITS, own_place(&profile)).await;
            let place = place.ok().flatten().unwrap_or_default();
            return Ok(Done::said(format!("{}\n{place}", guide::HELLO)));
        }
        Wanted::Help(_) | Wanted::Events | Wanted::Guide => {}
    }
    let place = match on {
        Some(name) => {
            let name = name.to_string_lossy();
            let mut machine = match crate::machines::find(&profile, &name) {
                Ok(machine) => machine,
                Err(failure) => return leave(&profile, &name, &wanted, json).await.ok_or(failure),
            };
            machine.through(profile.socket().map_err(Failure::Other)?);
            if let Some(there) = own_pane(&profile).await? {
                machine.calls_from(there);
            }
            Place::There(machine)
        }
        None => Place::Here(profile.socket().map_err(Failure::Other)?),
    };
    let tried = attempts(&profile, &place, json, &wanted, until).await;
    if let (Place::There(machine), Err(Failure::NoWay(NoWay::Unreachable, _))) = (&place, &tried)
        && let Some(done) = leave(&profile, machine.name(), &wanted, json).await
    {
        return Ok(done);
    }
    tried.map_err(|failure| match (place, failure) {
        (Place::There(_), Failure::NoWay(no, why)) => {
            let why = match not_delivered(&wanted) {
                "" => why,
                // It can end with a full stop of its own.
                said => why.trim_end_matches('.').to_owned() + said,
            };
            Failure::NoWay(no, why)
        }
        (_, failure) => failure,
    })
}

/// Gives a message for a computer that cannot be reached to the Cloudflare account of the person, which keeps it.
/// `None`: it is no message, or that computer is not in the account.
async fn leave(profile: &Profile, name: &str, wanted: &Wanted, json: bool) -> Option<Done> {
    let Wanted::Call(words) = wanted else {
        return None;
    };
    if !sends(wanted) {
        return None;
    }
    let commands = kea_server::commands();
    let Asked::Call(_, mut args) = read(&commands, words, json, true).ok()? else {
        return None;
    };
    args.insert("computer".to_owned(), json!(name));
    let line = Place::Here(profile.socket().ok()?)
        .connect(Start::Never)
        .await
        .ok()?;
    let left = line
        .connection()
        .call("message.leave".to_owned(), args)
        .await
        .ok()?;
    Some(Done::said(match json {
        true => format!("{}\n", Value::Object(left.result)),
        false => format!(
            "state: waiting\n{} cannot be reached now. Your Cloudflare account keeps the message for it.\n",
            clean(name)
        ),
    }))
}

async fn attempts(
    profile: &Profile,
    place: &Place,
    json: bool,
    wanted: &Wanted,
    until: Option<Instant>,
) -> Result<Done, Failure> {
    let mut started = false;
    // Somebody can stop also the one that was just started.
    for _ in 0..STARTS {
        match once(profile, place, json, wanted, until, started).await {
            Err(Failure::NoServer(why)) => {
                match without_server(wanted, json, why.clone(), place)? {
                    Alone::Says(text) => return Ok(Done::said(text)),
                    Alone::NeedsServer => {}
                }
            }
            done => return done,
        }
        started |= match place {
            Place::Here(_) => start_server(profile).await? == Outcome::Started,
            // The next connection starts it.
            Place::There(_) => true,
        };
    }
    let done = once(profile, place, json, wanted, until, started).await;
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

/// The link in an agent says or asks these again and again, which would undo each `server.stop`.
const STARTS_NONE: [&str; 10] = [
    "agent.context",
    "agent.model",
    "agent.opened",
    "agent.turn",
    "claude.sees",
    "message.next",
    "message.stopped",
    "message.taken",
    "server.show",
    "server.stop",
];

/// `why`: that no server runs. Those that only look at the server or end it say that. And `events` and
/// those of the links: what runs them again and again would undo each `server stop`.
fn without_server(
    wanted: &Wanted,
    json: bool,
    why: String,
    place: &Place,
) -> Result<Alone, Failure> {
    let words = match wanted {
        Wanted::Help(text) => return Ok(Alone::Says(help(text, json, &kea_server::commands()))),
        Wanted::Guide => {
            let guide = crate::guide::text(&kea_server::commands(), None, &[]);
            return Ok(Alone::Says(says_guide(guide, json)));
        }
        Wanted::Events
        | Wanted::Hello
        | Wanted::SetUp(_)
        | Wanted::Machines(_)
        | Wanted::Settings(_)
        | Wanted::Theme(_) => {
            return Err(Failure::NoServer(why));
        }
        // Its program can go on without a server, and the next server finds it.
        Wanted::Attach(_) => return Ok(Alone::NeedsServer),
        Wanted::Call(words) => words,
    };
    // The next server knows the commands of a plugin.
    let first = words
        .first()
        .and_then(|word| word.to_str()?.split('.').next());
    let is_plugin = match (place, first) {
        (Place::Here(socket), Some(name)) => {
            (socket.parent()).is_some_and(|folder| kea_server::is_added(folder, name))
        }
        _ => false,
    };
    if is_plugin || is_server(words, "start") {
        return Ok(Alone::NeedsServer);
    }
    match read(&kea_server::commands(), words, json, place.is_far())? {
        Asked::Help(text) => Ok(Alone::Says(text)),
        Asked::Call(command, _)
            if STARTS_NONE.contains(&&*command.name)
                // A server that starts now has no window and no question.
                || gives_answer(command) =>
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
            let (line, mut commands) = met?;
            // On another machine there is no pane of this program.
            let own = std::env::var("KEA_PANE").ok().filter(|_| !place.is_far());
            let mut plugins: Vec<Plugin> = Vec::new();
            // The server can be older than this program.
            if commands.iter().any(|command| command.name == "plugin.off") {
                let all = (line.connection()).call("plugin.list".to_owned(), Map::new());
                let all = all.await.map_err(failure)?.result.remove("plugins");
                plugins = serde_json::from_value(all.unwrap_or_default())
                    .map_err(|e| Failure::Other(format!("cannot read the plugins: {e}")))?;
            }
            let place = match own {
                Some(own) => {
                    let all = line
                        .connection()
                        .call("project.list".to_owned(), Map::new());
                    let all = all.await.map_err(failure)?.result.remove("projects");
                    let all: Vec<Project> = serde_json::from_value(all.unwrap_or_default())
                        .map_err(|e| Failure::Other(format!("cannot read the projects: {e}")))?;
                    if let Some(project) = crate::guide::project_of(&all, &own) {
                        let is_off = |plugin: &mut Plugin| plugin.off.contains(&project.name);
                        for off in plugins.extract_if(.., is_off) {
                            let group = format!("{}.", off.name);
                            commands.retain(|command| !command.name.starts_with(&group));
                        }
                    }
                    crate::guide::place(&all, &own)
                }
                None => None,
            };
            let guide = crate::guide::text(&commands, place, &plugins);
            return Ok(Done::said(says_guide(guide, json)));
        }
        Wanted::Events => {
            crate::events::follow(met?.0, json).await?;
            return Ok(Done::said(""));
        }
        // It was done before there was a place.
        Wanted::Hello
        | Wanted::SetUp(_)
        | Wanted::Machines(_)
        | Wanted::Settings(_)
        | Wanted::Theme(_) => {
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
        Asked::Help(text) => {
            // A plugin says more about itself than its commands do.
            let own = match &words[..] {
                [name, _] if !json => {
                    let args = Map::from_iter([("name".to_owned(), json!(name.to_str()))]);
                    let help = line.connection().call("plugin.help".to_owned(), args);
                    help.await.ok()
                }
                _ => None,
            };
            let own = own.and_then(|mut help| help.result.remove("text"));
            let own = own.as_ref().and_then(Value::as_str).map(clean_lines);
            let own = own.map_or(String::new(), |own| format!("{}\n\n", own.trim_end()));
            return Ok(Done::said(format!("{own}{text}")));
        }
    };
    // Before the work: a file that must stay costs no picture.
    let picture = crate::picture::file(command, &args).map_err(Failure::Other)?;
    if command.name == "message.send"
        && let Place::There(machine) = place
        && machine.caller().is_some()
    {
        check_answer(profile, &line, &args).await?;
    }
    let mut args = args;
    if command.name == "pane.drop"
        && args.remove("from_here").is_some()
        && let Place::There(machine) = place
    {
        let failed = |e| Failure::Other(format!("cannot read what to drop: {e}"));
        let pane = serde_json::from_value(args["pane"].take()).map_err(failed)?;
        let files: Vec<Text> = serde_json::from_value(args["files"].take()).map_err(failed)?;
        let files = files.into_iter().map(|file| OsString::from(file).into());
        let files = dropped::What::Files(files.collect());
        let there = machine.name();
        let copied = dropped::copy(line.connection(), (pane, None), files, there, |_| ());
        copied.await.map_err(Failure::Other)?;
        return Ok(Done::said(if json { "{}\n" } else { "" }));
    }
    if command.name == "conversation.show" {
        let shown = crate::conversation::show(line.connection(), args, json).await;
        let written = shown.map_err(failure)?;
        written.map_err(|e| Failure::Other(format!("cannot write the output: {e}")))?;
        return Ok(Done::said(""));
    }
    let called = match tells_exit(command) {
        Some(_) => wait(line, until, command, args).await,
        None => patiently(line.connection(), command, args, json).await,
    };
    let called = called.map_err(|error| match error {
        Error::Ended(_) | Error::Lost(_) if gives_answer(command) => {
            Failure::Lost(format!("{error}. Nothing was answered"))
        }
        Error::Ended(_) | Error::Lost(_)
            if command.name == "message.send"
                && let Place::There(machine) = place =>
        {
            let on = machine.name();
            Failure::Lost(format!(
                "{error}. It is not known whether the message arrived. Look with 'kea messages --on {on}' before you \
                 send it again"
            ))
        }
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
    let mut result = called.result;
    // `project.new`: the project is there, and a script still hears that not all was done.
    let code = if result.contains_key("agent_failed") {
        1
    } else {
        code
    };
    if let Some(file) = picture {
        let wrote = crate::picture::write(&file, &mut result).map_err(Failure::Other)?;
        if !json {
            return Ok(Done::said(wrote));
        }
    }
    let value = result.get("value").and_then(Value::as_str);
    let (code, value) = match gives_answer(command) {
        true if result.get("answer") == Some(&json!("no")) => (SAID_NO, Some(String::new())),
        // A script goes on with it as it was given. A terminal would obey what is hidden in it.
        true if io::stdout().is_terminal() => {
            (0, value.map(|value| format!("{}\n", clean_lines(value))))
        }
        true => (0, value.map(|value| format!("{value}\n"))),
        false => (code, None),
    };
    let mut text = String::new();
    match json {
        true => text = format!("{}\n", Value::Object(result)),
        false if let Some(value) = value => text = value,
        false => show_result(&mut text, command, result, place.is_far()),
    }
    Ok(Done { text, code })
}

/// Calls a command. When a plugin keeps it waiting for something that takes longer, such as a download, it says so.
/// Not with `--json`, where the errors are for a program.
async fn patiently(
    connection: &Connection,
    command: &Command,
    args: Map<String, Value>,
    json: bool,
) -> Result<Called, Error> {
    let call = connection.call(command.name.clone(), args);
    let is_own = || (kea_server::commands().iter()).any(|own| own.name == command.name);
    if json || !(command.name.starts_with("plugin.") || !is_own()) {
        return call.await;
    }
    tokio::pin!(call);
    tokio::select! {
        called = &mut call => return called,
        () = tokio::time::sleep(MOMENT) => {}
    }
    if let Ok(mut list) = (connection.call("plugin.list".to_owned(), Map::new())).await {
        let all = list.result.remove("plugins").unwrap_or_default();
        let all: Vec<Plugin> = serde_json::from_value(all).unwrap_or_default();
        let why = all.into_iter().find_map(|plugin| match plugin.state {
            PluginState::Starting { why } => why,
            _ => None,
        });
        if let Some(why) = why {
            say(&why);
        }
    }
    call.await
}

/// A command that takes no longer needs no word about it.
const MOMENT: Duration = Duration::from_secs(1);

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
        line = Line::There(Box::new(in_time(until, again(*link, lost)).await?));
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
        | Wanted::Hello
        | Wanted::SetUp(_)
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

/// `is_far`: for a server of another machine, which does not have the pane that this runs in.
pub fn caller(is_far: bool) -> Caller {
    Caller {
        pane: std::env::var_os("KEA_PANE").filter(|_| !is_far),
        folder: None,
        is_far,
        is_key: kea_server::is_key,
    }
}

/// What somebody typed.
enum Asked<'a> {
    Call(&'a Command, Map<String, Value>),
    /// The help of a command or a group, as it is printed.
    Help(String),
}

const PROJECT_EXAMPLE: &str = "
A new project starts its orchestrator, which waits for the person, also on another machine with '--on <machine>':
  \"$KEA_BIN\" project new shop --goal 'A checkout page for socks' --folder ~/code/shop
With another model, or Pi:
  \"$KEA_BIN\" project new shop --model opus
  \"$KEA_BIN\" project new shop --agent pi
It gets no first prompt. To give it one, to the pane that the command answers with:
  \"$KEA_BIN\" send 7 'Read the README of your project, and begin'
";

/// `is_far`: the server is on another machine.
fn read<'a>(
    commands: &'a [Command],
    words: &[OsString],
    json: bool,
    is_far: bool,
) -> Result<Asked<'a>, Failure> {
    let (command, words) = match find(commands, words).map_err(Failure::Usage)? {
        Found::Command(command, words) => (command, words),
        Found::Group(commands) if json => {
            let text = format!("{}\n", json!({ "commands": commands }));
            return Ok(Asked::Help(text));
        }
        Found::Group(commands) => {
            let is_projects = commands.iter().all(|c| c.name.starts_with("project."));
            let more = if is_projects { PROJECT_EXAMPLE } else { "" };
            let text = format!("Commands:\n{}{more}", list(&commands));
            return Ok(Asked::Help(text));
        }
    };
    let parsed = arguments(command, words, &caller(is_far)).and_then(|mut parsed| {
        // The system limits the length of an argument, on Linux to 128 KiB.
        let long = match &*command.name {
            "pane.send" | "message.send" | "notify.send" => "text",
            "task.new" | "task.wait" => "about",
            "task.create" | "task.reply" | "task.ask" | "task.block" => "text",
            "task.complete" => "result",
            "task.done" => "report",
            "project.new" => "goal",
            _ => "",
        };
        if let Parsed::Args(args) = &mut parsed
            && let Some(text) = args.get_mut(long).filter(|text| *text == "-")
        {
            *text = json!(piped(long, 1 << 20)?);
        }
        if command.name == "notify.send"
            && let Parsed::Args(args) = &mut parsed
            && let Some(details) = args.get_mut("details").filter(|details| *details == "-")
        {
            *details = json!(piped("details", 1 << 20)?);
        }
        if command.name == "notify.send"
            && let Parsed::Args(args) = &mut parsed
            && let Some(Value::Array(actions)) = args.get_mut("action")
        {
            for action in actions {
                let mut words = serde_json::from_value::<Vec<String>>(action["command"].take())
                    .unwrap_or_default();
                check_later(commands, &mut words, &caller(is_far))?;
                action["command"] = json!(words);
            }
        }
        if command.name == "task.wait"
            && !is_far
            && let Parsed::Args(args) = &mut parsed
            && args.contains_key("until")
            && let Ok(folder) = std::env::current_dir()
        {
            let folder = Text::from(folder.into_os_string());
            args.entry("folder").or_insert(json!(folder));
        }
        // An address is not a path, so the target is a text, and only this makes a path of it whole.
        if command.name == "link.open"
            && !is_far
            && let Parsed::Args(args) = &mut parsed
            && !args.contains_key("folders")
            && let Some(Value::String(target)) = args.get_mut("target")
            && !(target.contains("://") || target.starts_with("mailto:"))
            && let Ok(folder) = std::env::current_dir()
            && let Ok(whole) = folder.join(&*target).into_os_string().into_string()
        {
            *target = whole;
        }
        if command.name == "pick.show"
            && let Parsed::Args(args) = &mut parsed
        {
            if !args.contains_key("rows") && !io::stdin().is_terminal() {
                let rows = json!(piped("rows", 4 << 20)?);
                // A message has at most 4 MiB, and the rest of it is small.
                if rows.to_string().len() > (4 << 20) - (64 << 10) {
                    return Err("the rows are too long: about 4 MiB is the most".to_owned());
                }
                args.insert("rows".to_owned(), rows);
            }
            if !is_far {
                if let Ok(folder) = std::env::current_dir() {
                    let folder = Text::from(folder.into_os_string());
                    args.entry("base").or_insert(json!(folder));
                }
                if crate::attach::is_typed() {
                    args.insert("typed".to_owned(), json!(std::process::id()));
                }
            }
        }
        Ok(parsed)
    });
    match parsed {
        Ok(Parsed::Args(args)) => Ok(Asked::Call(command, args)),
        Ok(Parsed::Help) if json => Ok(Asked::Help(format!("{}\n", json!(command)))),
        Ok(Parsed::Help) => Ok(Asked::Help(command_help(command))),
        Err(why) => {
            let usage = usage(command);
            Err(Failure::Usage(format!("{why}\nUsage: {usage}")))
        }
    }
}

/// The text on the standard input, without the end of its last line, as a shell gives the output of a
/// command. The server says how long it can be.
fn piped(name: &str, most: u64) -> Result<String, String> {
    let mut text = Vec::new();
    let read = io::stdin().lock().take(most).read_to_end(&mut text);
    read.map_err(|e| format!("cannot read '{name}' from the standard input: {e}"))?;
    let mut text = String::from_utf8(text).map_err(|e| {
        let line = 1 + e.as_bytes()[..e.utf8_error().valid_up_to()]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        format!("'{name}' is not UTF-8 in line {line}")
    })?;
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}

// ---- Text for a person ----

fn command_help(command: &Command) -> String {
    let mut help = format!(
        "{}{}.\n\nUsage: {}\n",
        command.about,
        changes(command),
        usage(command)
    );
    if let Some(short) = &command.short {
        help += &format!("Short: kea {short}\n");
    }
    for (title, fields) in [("Arguments", &command.args), ("Result", &command.result)] {
        if !fields.is_empty() {
            help += &format!("\n{title}:\n");
        }
        for field in fields.iter().filter(|field| !field.is_old) {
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
    let commands = list(
        &commands
            .iter()
            .filter(|command| !command.is_old)
            .collect::<Vec<_>>(),
    );
    format!("{built_in}\nCommands of the server:\n{commands}")
}

fn changes(command: &Command) -> &'static str {
    if command.changes {
        crate::guide::CHANGES
    } else {
        ""
    }
}

fn list(commands: &[&Command]) -> String {
    let line = |c: &&Command| format!("  {}\n      {}{}\n", usage(c), c.about, changes(c));
    clean_lines(&commands.iter().map(line).collect::<String>())
}

/// The types that have a form of their own, and everything else by its shape.
fn show_result(text: &mut String, command: &Command, mut result: Map<String, Value>, is_far: bool) {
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
            // In the lines that its README has.
            (Kind::Text, Some(value)) if name == "goal" => value.as_str().map(|goal| {
                let lines = clean_lines(goal).replace('\n', "\n  ");
                format!("goal:\n  {}\n", lines.trim_end())
            }),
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
            (Kind::List(kind), Some(value)) if **kind == Kind::Task => {
                (serde_json::from_value(value.clone()).ok()).map(crate::tasks::list)
            }
            (Kind::List(kind), Some(value)) if **kind == Kind::Conversation => {
                (serde_json::from_value(value.clone()).ok()).map(crate::conversation::list)
            }
            (Kind::List(kind), Some(value)) if **kind == Kind::Image => {
                serde_json::from_value(value.clone()).ok().map(images)
            }
            (Kind::Task, Some(value)) => {
                let task = serde_json::from_value(value.clone()).ok();
                let thread = crate::tasks::Thread {
                    entries: (result.remove("thread"))
                        .and_then(|all| serde_json::from_value(all).ok())
                        .unwrap_or_default(),
                    after: result.remove("after").and_then(|after| after.as_u64()),
                    gone: result.remove("gone").and_then(|gone| gone.as_u64()),
                };
                task.map(|task| crate::tasks::whole(task, thread, is_far))
            }
            (Kind::List(kind), Some(value))
                if **kind == Kind::PickRow && command.name != "pick.question" =>
            {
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
        text += &format!("-- {}", word(&layer["kind"]));
        // The card of a word has only its text.
        if let Some(grid) = layer["grid"].as_u64() {
            text += &format!(" grid {grid}: {}x{}", layer["cols"], layer["rows"]);
        }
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

fn images(images: Vec<PaneImage>) -> String {
    if images.is_empty() {
        return "No images.\n".to_owned();
    }
    let mut rows = vec![["NUMBER", "WIDTH", "HEIGHT"].map(str::to_owned)];
    let each = images.into_iter();
    rows.extend(
        each.map(|one| [one.number, one.width.into(), one.height.into()].map(|n| n.to_string())),
    );
    columns(&rows, [Side::Right; 3])
}

/// One line for each pane whose program has a status.
fn agents(agents: Vec<Agent>) -> String {
    if agents.is_empty() {
        return "No agents.\n".to_owned();
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| now.as_secs());
    let head = [
        "PROJECT", "TAB", "PANE", "NAME", "ROLE", "AGENT", "MODEL", "FULL", "STATUS", "SINCE",
    ];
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
            role(agent.role),
            (reported.app).map_or("-".to_owned(), |app| clean(&app)),
            (reported.model).map_or("-".to_owned(), |model| clean(&model)),
            (reported.context).map_or("-".to_owned(), |context| format!("{}%", context.percent)),
            status(reported.status),
            // The clock of another machine can be ahead of this one.
            (reported.since).map_or("-".to_owned(), |since| ago(now.saturating_sub(since))),
        ]);
    }
    use Side::{Left, Right};
    columns(
        &rows,
        [
            Left, Right, Right, Left, Left, Left, Left, Right, Left, Left,
        ],
    )
}

fn role(role: AgentRole) -> String {
    match role {
        AgentRole::Orchestrator { .. } => "orchestrator".to_owned(),
        AgentRole::Helper(Helps {
            from: Some(PaneId(pane)),
            ..
        }) => format!("helper of {pane}"),
        AgentRole::Helper(Helps { from: None, .. }) => "helper".to_owned(),
        AgentRole::None => "-".to_owned(),
    }
}

/// One line for each: the path of a file, or `path:line:column: text`.
fn picked(rows: Vec<PickRow>) -> String {
    let line = |row: PickRow| {
        let text = clean(&row.text);
        // A deleted file, and a line of a list that names none.
        let file = row.file.map_or(text.clone(), folder);
        match (row.line, row.column, row.kind) {
            (Some(line), Some(column), None) => format!("{file}:{line}:{column}: {text}\n"),
            (Some(line), Some(column), Some(kind)) => {
                format!("{file}:{line}:{column}: {}: {text}\n", clean(&kind))
            }
            (_, _, Some(kind)) => format!("{} {file}\n", clean(&kind)),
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

pub fn ago(seconds: u64) -> String {
    format!("{} ago", span(seconds))
}

pub fn span(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => (seconds, "s"),
        60..3600 => (seconds / 60, "m"),
        3600..86400 => (seconds / 3600, "h"),
        _ => (seconds / 86400, "d"),
    };
    format!("{count}{unit}")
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
    match project.stage {
        Stage::Active => {}
        Stage::Archiving => text += "  archived, and its panes end now\n",
        Stage::Archived => text += "  archived\n",
        Stage::Removing | Stage::Removed => text += "  is being removed, with all its data\n",
    }
    for path in project.folders {
        text += &format!("  folder: {}\n", folder(path));
    }
    if let Some(path) = project.notes_folder {
        text += &format!("  notes: {}/README.md\n", folder(path));
    }
    if let Some(PaneId(pane)) = project.orchestrator {
        text += &format!("  orchestrator: pane {pane}\n");
    }
    if let Some(remote_control) = project.remote_control {
        text += &format!("  remote control: {}\n", remote_control.word());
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
                Content::View(view) => format!("  the view of {}", clean(&view.plugin)),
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
