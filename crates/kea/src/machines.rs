//! `kea machine`: the other machines of the settings. It works without a server, which only says what is connected.

use std::ffi::OsString;

use kea_client::{
    Connection, Connections, Machine, MachineLink, Profile, Role, Tried, lasted, same_host,
};
use serde_json::{Value, json};

use crate::cli::{Failure, Side, clean, columns};

pub const HELP: &str = "\
The other machines that '--on' can name.

Usage: kea machine list
       kea machine connect [<name>]
       kea machine forget <name>

They are in 'settings.toml', in '~/.config/kea-<profile>/', or the same in
$XDG_CONFIG_HOME:

  [machines.pc]
  addresses = [\"pc\", \"ssh://me@pc.example.org:2222\"]
  kea = \"/home/me/bin/kea\"
  profile = \"main\"

  addresses   What 'ssh' takes, the best one first. Each next one is tried when
              the one before failed, or did not answer within a second. Keys, and
              all else that ssh needs, are in ~/.ssh/config
  kea         Where 'kea' is there. Without it: on the PATH, or in ~/.local/bin,
              ~/.cargo/bin, /opt/homebrew/bin, or /usr/local/bin
  profile     The profile there. Without it: the same as here
  connect     'false': the server here does not stay connected to it

The server here stays connected to each machine, over the same SSH, and starts no
server there. The other one can use that connection for its own '--on' this
machine, so it needs no SSH of its own. Its host name is the name, and it is a
caller of another machine, also a person there: the levels below count. A change
of the machines counts at the next 'kea machine list', or a restart of the server.

A program in a pane may do on the other machine what it does here. You limit a
machine in the settings of the one that it calls, by the ID of its Kea:
'message' is messages, and the names and status of projects that are not local.
'read' is also those of the local ones, and the screens of panes.

  [allow]
  \"0123456789abcdef0123456789abcdef\" = \"read\"

A worker on another machine, from a pane here. 'pc' is a NAME of
'\"$KEA_BIN\" machine list', and the numbers are what the commands print:

  \"$KEA_BIN\" task create 'Prices' --on pc
  \"$KEA_BIN\" tab new --task 7 --on pc -- claude 'Run \"$KEA_BIN\" task read, and do it'
  \"$KEA_BIN\" send --on pc 14 '<more work>'
  \"$KEA_BIN\" capture 14 --on pc
  \"$KEA_BIN\" task read 7 --on pc

They go to your own project, which is on both machines. A local one is only on its
own, so nothing starts elsewhere. To work in a project of the other machine, add
'--project <project>' to 'task create', and name it in 'tab new <project>'.
Name the folder of the work with '--folder <whole path>' of 'tab new': without
one it is the first folder of the project there, or else the home folder.
A new agent that gets no text waits at an empty prompt, so give it one, as above.
You hear of the task as at home, such as when it is done: a line comes to the
agent in your pane. It needs the link that '\"$KEA_BIN\" guide claude' or 'pi' sets up.

A name that is not in the settings goes to 'ssh' as it is, so '--on' takes any
name that works with 'ssh'. 'forget' takes such a name too, and 'list' shows
only the machines of the settings.

The first connection remembers which Kea it met, and says so. Later, another one
is refused at every address before it is asked anything. A command that needs a
server can still start one there, when none ran.

  list        Shows the machines, their addresses, which Kea each one is, and
              whether it is connected, and over which address. Also the computers
              of your account that were ever connected with this one
  connect     Tries now to connect with this machine, or with all, and waits for the
              result: the address, or what each one said. When this computer does
              not reach it, a window of Kea there that is connected to here lets its
              own server connect. The exit code is 1 when a machine is not connected
  forget      Forgets which Kea a machine was, such as when it has a new one. The
              next connection remembers the one that it meets then

Options:
  --json            Print the result, or the error, as JSON
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help
";

/// What helps after a refused sign-in.
const UNLOCK: &str = "If the program that keeps your keys, such as 1Password, is \
                      locked or asks, unlock it, and run 'kea machine connect'.";

pub enum Wanted {
    List,
    /// `None`: all.
    Connect(Option<String>),
    Forget(String),
}

impl Wanted {
    /// The words after `machine`.
    pub fn read(words: &[OsString]) -> Result<Wanted, String> {
        let usage = |why: String| {
            Err(format!(
                "{why}\nUsage: kea machine list, kea machine connect [<name>], or kea machine forget <name>"
            ))
        };
        let texts: Vec<_> = words.iter().map(|word| word.to_string_lossy()).collect();
        let texts: Vec<_> = texts.iter().map(|text| &**text).collect();
        match texts[..] {
            ["list"] => Ok(Wanted::List),
            ["connect"] => Ok(Wanted::Connect(None)),
            ["connect", name] if !name.starts_with('-') => {
                Ok(Wanted::Connect(Some(name.to_owned())))
            }
            ["forget", name] => Ok(Wanted::Forget(name.to_owned())),
            [] => usage("a word is missing after 'machine'".to_owned()),
            ["forget"] => usage("<name> is missing".to_owned()),
            ["list", extra, ..]
            | ["connect" | "forget", _, extra, ..]
            | ["connect", extra]
            | [extra, ..] => usage(format!("unknown argument '{extra}'")),
        }
    }
}

/// What it says, and its exit code.
pub async fn run(profile: &Profile, wanted: &Wanted, json: bool) -> Result<(String, u8), Failure> {
    let said = match wanted {
        Wanted::Connect(name) => return connect(profile, name.clone(), json).await,
        Wanted::List => list(
            &Machine::all(profile).map_err(Failure::Other)?,
            &connections(profile).await,
            profile,
            json,
        ),
        Wanted::Forget(name) => {
            let was = find(profile, name)?.forget().map_err(Failure::Other)?;
            let next = "The next connection remembers the one that it meets then.";
            Ok(match (json, was) {
                (true, was) => format!("{}\n", json!({ "forgot": was })),
                (false, Some(was)) => {
                    format!("Forgot that {name} is the Kea {}. {next}\n", clean(&was))
                }
                (false, None) => format!("Nothing was remembered of {name}. {next}\n"),
            })
        }
    };
    said.map(|said| (said, 0))
}

/// The server does it, because its connection is the one that the other machine uses too.
async fn connect(
    profile: &Profile,
    name: Option<String>,
    json: bool,
) -> Result<(String, u8), Failure> {
    // A mistake in the settings is not hidden behind "no such machine".
    Machine::all(profile).map_err(Failure::Other)?;
    crate::cli::start_server(profile).await?;
    let socket = profile.socket().map_err(Failure::Other)?;
    let server = Connection::open(&socket, Role::CommandLine).await?;
    let tried = match server.connect_machines(name).await {
        Err(error) if error.is_too_old() => {
            let why = "the Kea server here is older than this command. Restart it: 'kea server stop', then \
                       'kea server start'. What runs in the panes goes on";
            return Err(Failure::Other(why.to_owned()));
        }
        tried => tried?.machines,
    };
    let is_there = |link: &Option<MachineLink>| {
        matches!(
            link,
            Some(MachineLink::Connected { .. } | MachineLink::Itself)
        )
    };
    let code = u8::from(
        !tried
            .iter()
            .all(|one| is_there(&one.to) || is_there(&one.from)),
    );
    let all = tried.iter().map(|one| {
        let connected = is_there(&one.to) || is_there(&one.from);
        let says = match connected {
            true => connection(one.to.as_ref(), one.from.as_ref()),
            false => "not connected".to_owned(),
        };
        let why = (!connected).then(|| why_not(one));
        (clean(&one.name), connected, says, why)
    });
    if json {
        let machines = all.map(|(name, connected, connection, why)| {
            json!({ "name": name, "connected": connected, "connection": connection, "why": why })
        });
        let machines: Vec<_> = machines.collect();
        return Ok((format!("{}\n", json!({ "machines": machines })), code));
    }
    if tried.is_empty() {
        let path = profile.settings().map_err(Failure::Other)?;
        let path = path.display();
        return Ok((
            format!("No machines are in {path}. See 'kea machine --help'.\n"),
            0,
        ));
    }
    let all = all.map(|(name, _, says, why)| match why {
        Some(why) => format!("{name}: {says}\n{why}\n"),
        None => format!("{name}: {says}\n"),
    });
    Ok((all.collect(), code))
}

/// Why it is not connected, and what the person can do.
fn why_not(tried: &Tried) -> String {
    let lines = |why: &str| why.lines().map(clean).collect::<Vec<_>>().join("\n");
    let mut said = Vec::new();
    match &tried.to {
        Some(MachineLink::SignInRefused { why }) => said.extend([lines(why), UNLOCK.to_owned()]),
        Some(MachineLink::Away { why: Some(why), .. }) => said.push(lines(why)),
        Some(MachineLink::TooOld) => said.push("The Kea there is too old: update it.".to_owned()),
        Some(_) => said.push("The try did not end in time.".to_owned()),
        None => said.push("The server here does not connect to it by itself.".to_owned()),
    }
    // From there, only when that is a way: a machine of the settings that never came is reached from here.
    if tried.to.is_none() || tried.from.is_some() {
        let name = clean(&tried.name);
        let first = match tried.asked {
            0 => "Nothing from another computer is connected to here, so it cannot be asked.",
            _ => {
                "The computers that are connected to here were asked, and no connection came back."
            }
        };
        said.push(format!(
            "{first} On {name}, open the window of Kea, or run 'kea machine connect' there."
        ));
        if tried.to.is_none() && tried.from.is_none() {
            said.push(format!(
                "Nothing ever came from a machine named {name}. 'kea machine list' has the names."
            ));
        }
    }
    said.join("\n")
}

/// The machine with this name: one of the settings, else one that `ssh` knows by this name.
pub fn find(profile: &Profile, name: &str) -> Result<Machine, Failure> {
    match Machine::named(profile, name).map_err(Failure::Other)? {
        Some(machine) => Ok(machine),
        None => Err(Failure::Usage(format!(
            "'{name}' is no machine of the settings, and no name that ssh takes: a host or \
             'user@host'. See 'kea machine --help'"
        ))),
    }
}

/// What the server here says of its connections. Empty when none runs, or one from before an update.
async fn connections(profile: &Profile) -> Connections {
    let asked = async {
        let socket = profile.socket().ok()?;
        let server = Connection::open(&socket, Role::CommandLine).await.ok()?;
        server.connections().await.ok()
    };
    asked.await.unwrap_or_default()
}

/// Of one machine, from here and from there: `connected from here`, or `away, last seen 5 min ago`.
fn connection(to: Option<&MachineLink>, from: Option<&MachineLink>) -> String {
    use MachineLink::{Away, Connected, Connecting, Itself, SignInRefused, TooOld};
    match (to, from) {
        (Some(Connected { over }), from) => {
            let over = over.as_ref().map(|address| format!(" over {address}"));
            let both = matches!(from, Some(Connected { .. })).then_some(" and from there");
            let (over, both) = (over.unwrap_or_default(), both.unwrap_or_default());
            format!("connected from here{over}{both}")
        }
        (_, Some(Connected { .. })) => "connected from there".to_owned(),
        (Some(SignInRefused { .. }), _) => "the sign-in was refused".to_owned(),
        (Some(TooOld), _) => "the Kea there is too old: update it".to_owned(),
        (Some(Itself), _) => "it is this Kea".to_owned(),
        (Some(Connecting), _) => "connecting".to_owned(),
        // What came from there is known longer: also from before the server here began.
        (_, Some(Away { since, .. })) | (Some(Away { since, .. }), _) => {
            format!("away, last seen {} ago", lasted(*since))
        }
        _ => "-".to_owned(),
    }
}

fn list(
    machines: &[Machine],
    server: &Connections,
    profile: &Profile,
    json: bool,
) -> Result<String, Failure> {
    let mut from: Vec<_> = server.from.iter().collect();
    let mut rows = Vec::new();
    // Too long for the table.
    let mut refused = Vec::new();
    for machine in machines {
        let id = machine
            .identity()
            .map_err(Failure::Other)?
            .map(String::from);
        let to = server.to.iter().find(|one| one.name == machine.name());
        if let Some(MachineLink::SignInRefused { why }) = to.map(|one| &one.link) {
            let why: Vec<_> = why.lines().map(clean).collect();
            refused.push((machine.name().to_owned(), why.join("\n")));
        }
        let theirs = from.iter().position(|one| match &id {
            Some(id) => String::from(one.machine.clone()) == *id,
            None => same_host(&one.host, machine.name()),
        });
        let theirs = theirs.map(|at| from.remove(at));
        let name = machine.name().to_owned();
        let addresses = machine.addresses().to_vec();
        rows.push((
            name,
            addresses,
            id,
            connection(to.map(|one| &one.link), theirs.map(|one| &one.link)),
        ));
    }
    // Those that are in no settings here: their host name is what '--on' takes.
    for one in from {
        let id = Some(String::from(one.machine.clone()));
        rows.push((
            clean(&one.host),
            Vec::new(),
            id,
            connection(None, Some(&one.link)),
        ));
    }
    if json {
        let machines = rows.into_iter().map(|(name, addresses, id, connection)| -> Value {
            let why = refused.iter().find(|(of, _)| *of == name).map(|(_, why)| why);
            json!({ "name": name, "addresses": addresses, "identity": id, "connection": connection, "why": why })
        });
        let machines: Vec<_> = machines.collect();
        return Ok(format!("{}\n", json!({ "machines": machines })));
    }
    if rows.is_empty() {
        let path = profile.settings().map_err(Failure::Other)?;
        let how = "See 'kea machine --help'";
        return Ok(format!("No machines are in {}. {how}.\n", path.display()));
    }
    let mut lines = vec![["NAME", "IDENTITY", "CONNECTION", "ADDRESSES"].map(str::to_owned)];
    lines.extend(rows.into_iter().map(|(name, addresses, id, connection)| {
        let id = id.unwrap_or_else(|| "not met yet".to_owned());
        [name, id, connection, addresses.join(", ")]
    }));
    let mut said = columns(&lines, [Side::Left; 4]);
    for (name, why) in refused {
        said += &format!("\nThe sign-in to {name} was refused:\n{why}\n{UNLOCK}\n");
    }
    Ok(said)
}
