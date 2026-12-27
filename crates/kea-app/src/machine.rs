//! The machines of the window. Each server counts its panes, tabs, and projects from 1, so such a number
//! means something only together with its machine.

use kea_client::{Look, Profile};
use tokio::sync::watch;

use crate::footer::short;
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

pub struct Machine {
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
            hosts: vec![name.clone()],
            name,
            link,
            server: Server::Connecting,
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
        let mut machine = Machine::new(
            name,
            Link::open(Way::There(other), look.clone(), wake.clone())?,
        );
        machine.hosts.extend(hosts);
        machines.push(machine);
    }
    Ok((machines, are))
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
