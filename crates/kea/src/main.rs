//! The `kea` binary.

mod attach;
mod cli;
mod cloud;
mod connect;
mod conversation;
mod events;
mod guide;
mod machines;
mod picture;
mod resumes;
mod settings;
mod tasks;
mod theme;

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use kea_client::words::is_help;
use kea_client::{Harness, Profile, Settings, Start, Variables};
use kea_server::Begun;
use kea_worker::{Config, MachineId};

const HELP: &str = "\
Kea, an agentic developer environment.

Usage: kea <command> [arguments]
       kea attach <pane>
       kea cloud login
       kea events
       kea guide
       kea machine connect
       kea machine list
       kea serve
       kea server start
       kea settings list
       kea theme list
       kea worker <options>

A command is something that the server does, such as 'kea project new shop'.
In a pane of Kea, one that needs a pane takes the pane that it runs in, when you
give none. What comes after '--' is a program: 'kea split -- claude'.
The server starts by itself when a command needs it. Not for 'kea events', and
not for 'kea server show' and 'kea server stop'.

Built in:
  attach         Shows the terminal of a pane here: see 'kea attach --help'
  cloud login    Connects this computer to your Cloudflare account, for each
                 project that is not local: see 'kea cloud login --help'
  connect        Joins its input and output to the server, for the Kea of another
                 machine: see 'kea connect --help'
  events         Prints each change of the server as it comes: see
                 'kea events --help'
  guide          Tells an agent how to work with panes and files here
  machine list   Shows the other machines of your settings. 'connect' and 'forget'
                 are for one of these: see 'kea machine --help'
  serve          Runs the server of a profile, in the foreground
  server start   Makes sure that a server runs, in the background. Its output is
                 in 'server.log' in the folder that 'kea server show' names
  settings list  Shows how the window of this machine looks and moves. 'get' and
                 'set' are for one of these: see 'kea settings --help'
  theme list     Shows the colours that the window can have. 'set', 'print', and
                 'check' are for one of these: see 'kea theme --help'
  worker         Holds the programs of one project. The server starts it: see
                 'kea worker --help'

Options:
  --on <machine>    Do it on another machine: over SSH, or over a connection
                    that it made to this one. The number of a pane is then one
                    of that machine, also inside a pane of Kea, and must be
                    given. A path must be a whole one of that machine. See
                    'kea machine --help'
  --profile <name>  Which Kea: each has its own server and state. Without it:
                    KEA_PROFILE, or else 'main'
  --json            Print the result, or the error, as JSON
  -h, --help        Show this help. After a command: the help of that command
  -V, --version     Show the version

Exit codes: 0 done, 1 not done, 2 wrong usage, 3 no server runs, or none could
start, or the other machine cannot be reached. 'kea attach' and 'kea wait' end as
the program of the pane does, and 'kea pick show' says how the person answered:
see their help.
";

const EVENTS_HELP: &str = "\
Prints each change of the projects, tabs, panes, and programs as it comes, also
the status that a program reports, until Ctrl+C.

Usage: kea events [--json]

The first line says what is there now. For a person, each line after it has the
revision, the project, and what is different. When the reader is slow, several
changes come as one.

Options:
  --json            Print one JSON object on each line: 'run' and 'revision',
                    'projects' (the ID of every project), 'changed' (each project
                    that is new or different, whole), 'workers' (all),
                    'statuses' (all), 'questions' (all that wait for the person),
                    and 'seen' (the editor pane that agents see: its file and
                    folder, and the cursor and what is selected there when they
                    rest).
                    The first line has every project. See 'events.changed' in
                    docs/protocol.md
  --on <machine>    Those of another machine: see 'kea --help'
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help

It ends with exit code 0 when nobody reads its output any more, 1 when the server
goes, and 3 when no server runs.
";

const WORKER_HELP: &str = "\
Holds the programs of one project and their output, so that they go on without
the server. The Kea server starts it, and tests do. It is not for a person.

Usage: kea worker --state <folder> --project <name> --machine <id>

Options:
  --state <folder>  The folder of this project's worker. It must exist. The worker
                    listens on 'socket' in it, where only this user can connect.
                    A lock on the folder keeps a second worker away
  --project <name>  The server's name for the project
  --machine <id>    The server it belongs to: 32 hexadecimal digits, lower case
  -h, --help        Show this help

       kea worker --hand-over <number>

Only a running worker that becomes this binary uses this. The number is an open
descriptor, where it gives its programs.

It speaks the protocol in docs/protocol.md. It ends when its last program is
forgotten, or when its server goes before it had one.
";

/// What the arguments ask for.
enum Invocation {
    Say(String),
    Worker(Config),
    /// Takes the place of the worker that hands over on this descriptor.
    TakeOver(i32),
    Serve(kea_server::Config),
    /// Only launchd runs this, for Kea itself.
    StartJob(Vec<OsString>),
    Command(cli::Invocation),
    Connect(Profile, Start),
    Login(cli::Options),
}

fn main() -> ExitCode {
    let done = |name: &str, result: std::io::Result<()>| match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Not `eprintln!`: it panics when nobody reads it any more.
            let _ = writeln!(std::io::stderr(), "kea {name}: {e}");
            ExitCode::FAILURE
        }
    };
    let text = match parse(std::env::args_os().skip(1)) {
        Ok(Invocation::Say(text)) => text,
        Ok(Invocation::Worker(config)) => return done("worker", kea_worker::run(config)),
        Ok(Invocation::TakeOver(from)) => return done("worker", kea_worker::take_over(from)),
        Ok(Invocation::Serve(config)) => return done("serve", kea_server::run(config)),
        Ok(Invocation::StartJob(args)) => {
            return done(kea_server::START_JOB, kea_server::start_job(&args));
        }
        Ok(Invocation::Command(command)) => return cli::run(command),
        Ok(Invocation::Login(options)) => return cloud::login(options),
        Ok(Invocation::Connect(profile, start)) => return connect::run(&profile, start),
        Err(why) => {
            eprintln!("kea: {why}\nTry 'kea --help'.");
            return ExitCode::from(2);
        }
    };
    // Not `print!`: it panics when the reader is gone, as in `kea --help | head -1`.
    match std::io::stdout().write_all(text.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Reads `OsString`s, because an argument can be a path, and a path need not be UTF-8.
fn parse(args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let mut args = args.peekable();
    let first = args.next().ok_or("an argument is missing")?;
    // The process has only options. With a word it is a command, such as `kea worker list`.
    let is_word = |next: &OsString| !next.as_encoded_bytes().starts_with(b"-");
    if first == "worker" && !args.peek().is_some_and(is_word) {
        return worker(args);
    }
    if first == kea_server::START_JOB {
        return Ok(Invocation::StartJob(args.collect()));
    }
    let cli::Arguments { options, words } = cli::split(std::iter::once(first).chain(args))?;
    let first = words.first().ok_or("a command is missing")?;
    let alone = match words.get(1) {
        None => Ok(()),
        Some(extra) => Err(unknown(extra)),
    };
    let wants_help = words.get(1).is_some_and(is_help);
    if options.on.is_some()
        && ["serve", "connect", "machine", "settings", "theme"]
            .iter()
            .any(|own| first == own)
    {
        let first = first.display();
        return Err(format!(
            "'kea {first}' works only on this machine, so not with '--on'"
        ));
    }
    match first.to_str() {
        Some("serve") if wants_help => Ok(Invocation::Say(HELP.to_owned())),
        Some("connect") if wants_help => Ok(Invocation::Say(connect::HELP.to_owned())),
        Some("connect") => {
            let start = match &words[1..] {
                [option] if option == "--no-start" => Start::Never,
                _ => alone.map(|()| Start::IfNone)?,
            };
            Ok(Invocation::Connect(
                Profile::choose(options.profile)?,
                start,
            ))
        }
        Some("cloud") if words.get(1).is_some_and(|word| word == "login") => {
            if words[2..].iter().any(is_help) {
                return Ok(Invocation::Say(cloud::HELP.to_owned()));
            }
            if options.on.is_some() {
                let why = "'kea cloud login' works only on this machine: run it there";
                return Err(why.to_owned());
            }
            match words.get(2) {
                Some(extra) => Err(unknown(extra)),
                None => Ok(Invocation::Login(options)),
            }
        }
        Some("machine") if words[1..].iter().any(is_help) => {
            Ok(Invocation::Say(machines::HELP.to_owned()))
        }
        Some("machine") => Ok(Invocation::Command(cli::Invocation::machines(
            options,
            machines::Wanted::read(&words[1..])?,
        )?)),
        Some("settings") if words[1..].iter().any(is_help) => {
            Ok(Invocation::Say(settings::HELP.to_owned()))
        }
        Some("settings") => Ok(Invocation::Command(cli::Invocation::settings(
            options,
            settings::Wanted::read(&words[1..])?,
        )?)),
        Some("theme") if words[1..].iter().any(is_help) => {
            Ok(Invocation::Say(theme::HELP.to_owned()))
        }
        Some("theme") => Ok(Invocation::Command(cli::Invocation::theme(
            options,
            theme::Wanted::read(&words[1..])?,
        )?)),
        Some("events") if wants_help => Ok(Invocation::Say(EVENTS_HELP.to_owned())),
        Some("attach") if words[1..].iter().any(is_help) => {
            Ok(Invocation::Say(attach::HELP.to_owned()))
        }
        Some("attach") => {
            let words = words[1..].to_vec();
            Ok(Invocation::Command(cli::Invocation::attach(
                options, words,
            )?))
        }
        Some("guide") if wants_help => Ok(Invocation::Say(guide::HELP.to_owned())),
        Some("guide") => {
            // A topic needs no server, and an agent waits for `hello` at its start. In a pane, it also asks for the
            // project, and only a server that runs can say it.
            if let [word] = &words[1..]
                && word == "hello"
                && std::env::var_os("KEA_PANE").is_some()
                && options.on.is_none()
            {
                return Ok(Invocation::Command(cli::Invocation::hello(options)?));
            }
            if let [word] = &words[1..]
                && word == "resumes"
            {
                resumes::report();
                return Ok(Invocation::Say(String::new()));
            }
            if let [word] = &words[1..]
                && let Some(text) = word.to_str().and_then(guide::topic)
            {
                return Ok(Invocation::Say(text));
            }
            let agent = match &words[1..] {
                [agent] => agent.to_str().and_then(Harness::from_word),
                _ => None,
            };
            if agent.is_some() && options.on.is_some() {
                let why = "'kea guide claude' and 'kea guide pi' work only on this machine: run them there";
                return Err(why.to_owned());
            }
            if agent.is_none() {
                alone?;
            }
            Ok(Invocation::Command(cli::Invocation::guide(options, agent)?))
        }
        Some("events") => {
            alone?;
            Ok(Invocation::Command(cli::Invocation::events(options)?))
        }
        Some("serve") => {
            let begun = match &words[1..] {
                // How Kea itself starts one in the background.
                [option, name] if option == "--begun" => (Begun::ALL.into_iter())
                    .find(|begun| name == begun.name())
                    .ok_or_else(|| unknown(name))?,
                _ => alone.map(|()| Begun::ByHand)?,
            };
            let profile = Profile::choose(options.profile)?;
            Ok(Invocation::Serve(server(&profile, begun)?))
        }
        Some("-V" | "--version") => {
            alone?;
            let version = env!("CARGO_PKG_VERSION");
            Ok(Invocation::Say(format!("kea {version}\n")))
        }
        Some("-h" | "--help") => {
            alone?;
            Ok(Invocation::Command(cli::Invocation::help(options, HELP)?))
        }
        Some(word) if !word.starts_with('-') => {
            Ok(Invocation::Command(cli::Invocation::call(options, words)?))
        }
        _ => Err(unknown(first)),
    }
}

/// What the server reads in the settings.
fn others(profile: &Profile) -> kea_server::Others {
    let (allows, names) = (kea_client::Allows::new(profile.clone()), profile.clone());
    let (machines, lends, tells) = (profile.clone(), profile.clone(), profile.clone());
    let (place, ends) = (profile.clone(), profile.clone());
    kea_server::Others {
        place: Box::new(move || Settings::of(&place)?.project_folder(&kea_client::home()?)),
        // A wrong file has no machines: `kea machine list` says why.
        machines: Box::new(move || {
            let all = kea_client::Machine::all(&machines).ok()?;
            let on = all.iter().filter(|machine| machine.connects());
            Some(on.map(|machine| machine.name().to_owned()).collect())
        }),
        lends: Box::new(move |name, own, agent, first| {
            let machine = kea_client::Machine::named(&lends, &name);
            Box::pin(async move {
                let gone = || kea_server::NoLend::Away("it is not in the settings".to_owned());
                let mut machine = machine
                    .map_err(kea_server::NoLend::Away)?
                    .ok_or_else(gone)?;
                if let Some(agent) = agent {
                    machine.uses_agent(agent);
                }
                if let Some(first) = first {
                    machine.first_over(&first);
                }
                let lent = machine.lend(own).await.map_err(no_lend)?;
                Ok(kea_server::Lent {
                    machine: lent.machine().clone(),
                    over: lent.address().map(str::to_owned),
                    begun: Box::pin(async move { lent.begun().await.map_err(no_lend) }),
                })
            })
        }),
        tells: Box::new(move |line, agent| Box::pin(tell(tells.clone(), line, agent))),
        ends: Box::new(move |guests, agent| Box::pin(end_guests(ends.clone(), guests, agent))),
        allows: Box::new(move |machine| allows.level(machine)),
        name: Box::new(move |machine| kea_client::name_of(&names, machine)),
    }
}

/// Another machine for the server of this one: over a connection that it lent, else as with `--on`. `name`: what it says
/// of itself, so no SSH goes there when the settings do not know it. `None`: there is no way to such a name.
async fn reach(
    profile: &Profile,
    (id, name): (&kea_client::MachineId, &str),
    from: kea_client::There,
    agent: Option<std::ffi::OsString>,
) -> Result<Option<kea_client::Connection>, String> {
    let known = kea_client::name_of(profile, id);
    let found = kea_client::Machine::named(profile, known.as_deref().unwrap_or(name))?;
    let Some(mut machine) = found else {
        return Ok(None);
    };
    machine.through(profile.socket()?);
    if known.is_none() {
        machine.never_dials();
    }
    if let Some(agent) = agent {
        machine.uses_agent(agent);
    }
    machine.calls_from(from);
    let connection = machine.connect_to(kea_client::Role::CommandLine, id).await;
    connection.map(Some).map_err(|e| e.to_string())
}

/// The line of a task for a pane of another machine, as `kea send --on`.
async fn tell(
    profile: Profile,
    line: kea_server::FarLine,
    agent: Option<std::ffi::OsString>,
) -> Result<(), kea_server::NotTold> {
    use kea_client::Reason;
    use kea_server::NotTold;
    let pane = line.to.pane.ok_or(NotTold::Never)?;
    let to = (&line.to.machine, &line.to.host[..]);
    let connection = reach(&profile, to, line.from, agent).await;
    let connection = connection.map_err(|_| NotTold::Later)?;
    let connection = connection.ok_or(NotTold::Never)?;
    let args = [("pane", pane.0.into()), ("text", line.text.into())];
    let args = args.map(|(name, value): (&str, serde_json::Value)| (name.to_owned(), value));
    let sent = connection.call("message.send".to_owned(), args.into_iter().collect());
    match sent.await {
        Ok(_) => Ok(()),
        Err(kea_client::Error::Refused(refused))
            if matches!(
                refused.reason,
                Reason::NoLink | Reason::NoSuchPane | Reason::Hidden | Reason::NotAllowed
            ) =>
        {
            Err(NotTold::Never)
        }
        Err(_) => Err(NotTold::Later),
    }
}

/// Archives or removes the places for guests of these projects.
async fn end_guests(
    profile: Profile,
    guests: kea_server::FarGuests,
    agent: Option<std::ffi::OsString>,
) -> Option<Vec<kea_server::StillThere>> {
    use kea_client::{Error, Reason};
    use kea_server::{Away, NotEnded, StillThere};
    use serde_json::{Map, Value, json};
    let own = String::from(guests.from.machine.clone());
    let connection = reach(&profile, (&guests.on, &guests.name), guests.from, agent).await;
    let connection = connection.ok()??;
    let call = async |command: &str, args: Value| {
        let args: Map<_, _> = serde_json::from_value(args).expect("it is an object");
        match connection.call(command.to_owned(), args).await {
            Ok(called) => Some(Ok(called.result)),
            Err(Error::Refused(refused)) => Some(Err(refused)),
            Err(_) => None,
        }
    };
    let list = call("project.list", json!({})).await?.ok()?;
    let all = list.get("projects").and_then(Value::as_array);
    // One that cannot go now does not keep the others.
    let mut still = Vec::new();
    for place in all.into_iter().flatten() {
        let of = &place["guest_of"];
        // Another machine can have a project with the same number.
        if of["machine"] != own {
            continue;
        }
        let mut all = guests.projects.iter();
        let Some(project) = all.find(|one| of["project"]["id"] == one.id().0) else {
            continue;
        };
        let mut args = json!({ "project": place["id"], "open": "end" });
        let command = match project {
            Away::Archived(_) => "project.archive",
            Away::Removed(_) => {
                args["delete_all_data"] = json!(true);
                "project.remove"
            }
        };
        let why = match call(command, args).await? {
            Ok(done) => {
                let Some(files) = done.get("files").and_then(Value::as_array) else {
                    continue;
                };
                let files = files.iter().filter_map(Value::as_str);
                NotEnded::Unsaved(files.map(str::to_owned).collect())
            }
            Err(refused) => match refused.reason {
                // Its last pane ended just now.
                Reason::NoSuchProject => continue,
                Reason::NotAllowed => NotEnded::NotAllowed,
                // The first one that archives does not know that this machine may do it for its own project.
                Reason::UnknownCommand | Reason::InvalidParams => NotEnded::Old,
                _ => NotEnded::Other(refused.why),
            },
        };
        let name = of["project"]["name"].as_str().unwrap_or_default();
        still.push(StillThere {
            project: *project,
            name: name.to_owned(),
            why,
        });
    }
    Some(still)
}

fn no_lend(error: kea_client::Error) -> kea_server::NoLend {
    use kea_server::NoLend;
    match error {
        kea_client::Error::SignInRefused(why) => NoLend::SignInRefused(why),
        error if error.is_too_old() => NoLend::TooOld,
        kea_client::Error::NoServer => {
            NoLend::Away("the computer was reached, but no Kea server runs there".to_owned())
        }
        error => NoLend::Away(error.to_string()),
    }
}

/// The server of a profile, run by this same program.
fn server(profile: &Profile, begun: Begun) -> Result<kea_server::Config, String> {
    let variables = Variables::new(profile.clone());
    Ok(kea_server::Config {
        folder: profile.folder()?,
        home: kea_client::home()?,
        profile: profile.name().to_owned(),
        binary: std::env::current_exe()
            .map_err(|e| format!("cannot find the program 'kea' itself: {e}"))?,
        begun,
        more: Box::new(move |login| variables.add_to(login)),
        others: others(profile),
        settings: profile.settings()?,
        claude: Settings::of(profile).map(|settings| settings.claude.link),
    })
}

fn worker(args: impl Iterator<Item = OsString>) -> Result<Invocation, String> {
    let mut args = args.peekable();
    if args.next_if(|arg| arg == "--hand-over").is_some() {
        return match (args.next(), args.next()) {
            (Some(number), None) => (number.to_str().and_then(|n| n.parse().ok()))
                .map(Invocation::TakeOver)
                .ok_or("the value of '--hand-over' is not a number".to_owned()),
            (None, _) => Err("'--hand-over' needs a value".to_owned()),
            (_, Some(extra)) => Err(unknown(&extra)),
        };
    }
    let (mut state, mut project, mut machine) = (None, None, None);
    while let Some(option) = args.next() {
        let place = match option.to_str() {
            Some("-h" | "--help") => return Ok(Invocation::Say(WORKER_HELP.to_owned())),
            Some("--state") => &mut state,
            Some("--project") => &mut project,
            Some("--machine") => &mut machine,
            _ => return Err(unknown(&option)),
        };
        let value = (args.next()).ok_or(format!("'{}' needs a value", option.display()))?;
        if place.replace(value).is_some() {
            return Err(format!("'{}' is there twice", option.display()));
        }
    }
    let need = |value: Option<OsString>, option| value.ok_or(format!("'{option}' is missing"));
    let text = |value: OsString, option| {
        (value.into_string()).map_err(|_| format!("the value of '{option}' is not UTF-8"))
    };
    let machine = text(need(machine, "--machine")?, "--machine")?;
    Ok(Invocation::Worker(Config {
        state: PathBuf::from(need(state, "--state")?),
        project: text(need(project, "--project")?, "--project")?,
        machine: MachineId::try_from(machine)?,
    }))
}

fn unknown(arg: &OsString) -> String {
    format!("unknown argument '{}'", arg.display())
}
