//! `kea machine`: the other machines of the settings. It works without a server, which only says what is connected.

use std::ffi::OsString;

use kea_client::{Connection, Connections, Machine, MachineLink, Profile, Role, lasted, same_host};
use serde_json::{Value, json};

use crate::cli::{Failure, Side, clean, columns};

pub const HELP: &str = "\
The other machines that '--on' can name.

Usage: kea machine list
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
'message' is names, status, and messages, 'read' also the screens of panes.

  [allow]
  \"0123456789abcdef0123456789abcdef\" = \"read\"

A worker on another machine, from a pane here. 'pc' is a NAME of
'\"$KEA_BIN\" machine list', and the numbers are what the commands print:

  \"$KEA_BIN\" task new 'Prices' --on pc
  \"$KEA_BIN\" tab new --task 7 --on pc -- claude 'Run \"$KEA_BIN\" task show, and do it'
  \"$KEA_BIN\" send --on pc 14 '<more work>'
  \"$KEA_BIN\" capture 14 --on pc
  \"$KEA_BIN\" task show 7 --on pc

They go to a place there for your own project, and stand below it in the window.
Name the folder of the work with '--folder <whole path>' of 'tab new': without
one it is the home folder there. For a project of that machine, add '--project'.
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
              whether it is connected
  forget      Forgets which Kea a machine was, such as when it has a new one. The
              next connection remembers the one that it meets then

Options:
  --json            Print the result, or the error, as JSON
  --profile <name>  Which Kea: see 'kea --help'
  -h, --help        Show this help
";

pub enum Wanted {
    List,
    Forget(String),
}

impl Wanted {
    /// The words after `machine`.
    pub fn read(words: &[OsString]) -> Result<Wanted, String> {
        let usage = |why: String| {
            Err(format!(
                "{why}\nUsage: kea machine list, or kea machine forget <name>"
            ))
        };
        let texts: Vec<_> = words.iter().map(|word| word.to_string_lossy()).collect();
        let texts: Vec<_> = texts.iter().map(|text| &**text).collect();
        match texts[..] {
            ["list"] => Ok(Wanted::List),
            ["forget", name] => Ok(Wanted::Forget(name.to_owned())),
            [] => usage("a word is missing after 'machine'".to_owned()),
            ["forget"] => usage("<name> is missing".to_owned()),
            ["list", extra, ..] | ["forget", _, extra, ..] | [extra, ..] => {
                usage(format!("unknown argument '{extra}'"))
            }
        }
    }
}

pub async fn run(profile: &Profile, wanted: &Wanted, json: bool) -> Result<String, Failure> {
    match wanted {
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
    }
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

/// Of one machine, from here and from there: `connected from here`, or `away 5 min`.
fn connection(to: Option<&MachineLink>, from: Option<&MachineLink>) -> String {
    use MachineLink::{Away, Connected, Connecting, Itself, SignInRefused, TooOld};
    match (to, from) {
        (Some(Connected), Some(Connected)) => "connected from here and from there".to_owned(),
        (Some(Connected), _) => "connected from here".to_owned(),
        (_, Some(Connected)) => "connected from there".to_owned(),
        (Some(SignInRefused { .. }), _) => "the sign-in was refused".to_owned(),
        (Some(TooOld), _) => "the Kea there is too old: update it".to_owned(),
        (Some(Itself), _) => "it is this Kea".to_owned(),
        (Some(Connecting), _) => "connecting".to_owned(),
        (Some(Away { since }), _) | (_, Some(Away { since })) => {
            format!("away {}", lasted(*since))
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
        said += &format!("\nThe sign-in to {name} was refused:\n{why}\n");
    }
    Ok(said)
}
