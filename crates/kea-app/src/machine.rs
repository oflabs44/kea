//! The machines of the window. Each server counts its panes, tabs, and projects from 1, so such a number
//! means something only together with its machine.

use kea_client::{Computer, Look, MachineId, Profile, same_host};
use tokio::sync::watch;

use crate::footer::short;
use crate::had;
use crate::link::{Link, Server, Wake, Way, Work};
use crate::sidebar;

/// A machine, by its place in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct At(pub usize);

/// The one that the person sits at. It is the first one.
pub const HERE: At = At(0);

/// A pane, a tab, or a project of a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct On<Id> {
    pub machine: At,
    pub id: Id,
}

impl At {
    pub fn on<Id>(self, id: Id) -> On<Id> {
        On { machine: self, id }
    }
}

/// Why the window has a machine.
#[derive(Debug, Clone, PartialEq)]
pub enum Whence {
    /// The person wrote it into the settings, or it is this one.
    Settings,
    /// It is in the account of the person, and connects to this one by itself.
    Account(MachineId),
}

pub struct Machine {
    pub whence: Whence,
    /// Which Kea it was at an earlier connection.
    met: Option<MachineId>,
    /// When the server here last saw it come or go.
    pub seen: Option<u64>,
    /// As the person calls it.
    pub name: String,
    /// The names that its shells can report as theirs, for the footer. Of another machine these are guesses,
    /// from the settings: its server does not say its name.
    pub hosts: Vec<String>,
    pub link: Link,
    /// As it last said.
    pub server: Server,
}

impl Machine {
    pub fn new(name: String, link: Link) -> Machine {
        Machine {
            whence: Whence::Settings,
            met: None,
            seen: None,
            hosts: vec![name.clone()],
            name,
            link,
            server: Server::Connecting(None),
        }
    }

    /// Which Kea it is. `None`: nobody met it yet.
    pub fn id(&self) -> Option<MachineId> {
        let now = self.server.last().and_then(|work| work.machine.clone());
        now.or_else(|| match &self.whence {
            Whence::Account(id) => Some(id.clone()),
            Whence::Settings => self.met.clone(),
        })
    }

    /// Before the first connection, only the names of one of the settings say it.
    pub fn is(&self, computer: &Computer) -> bool {
        match self.id() {
            Some(id) => id == computer.machine,
            None => self
                .hosts
                .iter()
                .any(|host| same_host(host, &computer.host)),
        }
    }
}

/// Whether the window has the other machines of the settings. It opens them once.
#[derive(Clone, Copy, PartialEq)]
pub enum Others {
    Open,
    /// The file was wrong when the window opened. The footer says it, else their panes would look lost.
    Unknown,
}

/// The machines of a profile, this one first. An error is for the person.
pub fn open(
    profile: Profile,
    look: &watch::Receiver<Look>,
    wake: &Wake,
) -> Result<(Vec<Machine>, Others), String> {
    let (others, are) = match kea_client::Machine::all(&profile) {
        Ok(others) => (others, Others::Open),
        Err(_) => (Vec::new(), Others::Unknown),
    };
    // The `kea` beside this program: the folder that an installed app is in, or `target`.
    let this = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let here = Way::Here {
        socket: profile.socket()?,
        kea: this.with_file_name("kea"),
        profile: profile.name().to_owned(),
    };
    let link = Link::open(here, look.clone(), wake.clone())?;
    let mut machines = vec![Machine::new(sidebar::machine(), link)];
    for other in others {
        let hosts: Vec<_> = other
            .addresses()
            .iter()
            .map(|address| host(address))
            .collect();
        let name = other.name().to_owned();
        let met = other.identity().ok().flatten();
        let way = Way::There {
            machine: Box::new(other),
            account: None,
            had: had::folder(&profile)?,
        };
        let mut machine = Machine::new(name, Link::open(way, look.clone(), wake.clone())?);
        machine.hosts.extend(hosts);
        machine.met = met;
        machines.push(machine);
    }
    Ok((machines, are))
}

/// A computer of the account. The window reaches it over the connection that it made to the server here.
pub fn of_account(
    profile: &Profile,
    computer: &Computer,
    here: &MachineId,
    look: &watch::Receiver<Look>,
    wake: &Wake,
) -> Result<Machine, String> {
    let Computer { machine, host, .. } = computer;
    // No test connects with anything.
    #[cfg(test)]
    let link = {
        let _ = (profile, here, look, wake);
        Link::fake().0
    };
    #[cfg(not(test))]
    let link = {
        let found = kea_client::Machine::of_account(profile, host)?;
        let way = Way::There {
            machine: Box::new(found.ok_or_else(|| format!("{host:?} is no name of a computer"))?),
            account: Some(crate::link::OfAccount {
                machine: machine.clone(),
                here: here.clone(),
            }),
            had: had::folder(profile)?,
        };
        Link::open(way, look.clone(), wake.clone())?
    };
    Ok(Machine {
        whence: Whence::Account(machine.clone()),
        ..Machine::new(host.clone(), link)
    })
}

/// Forgets what all other machines had.
pub fn keep_only(profile: &Profile, machines: &[MachineId]) {
    if !cfg!(test)
        && let Ok(folder) = had::folder(profile)
    {
        had::keep_only(&folder, machines);
    }
}

/// The short name in an address for `ssh`, such as `ssh://me@pc.example.org:2222`.
fn host(address: &str) -> String {
    let address = address.strip_prefix("ssh://").unwrap_or(address);
    let host = address.rsplit('@').next().unwrap_or(address);
    short(host.split(':').next().unwrap_or(host)).to_owned()
}

/// What there is now on each machine that is connected.
pub fn works(machines: &[Machine]) -> impl Iterator<Item = (At, &Machine, &Work)> {
    let machines = machines.iter().enumerate();
    machines.filter_map(|(at, machine)| Some((At(at), machine, &**machine.server.now()?)))
}
