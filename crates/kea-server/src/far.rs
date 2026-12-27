//! The connections between this server and those of other machines.
//!
//! - It stays connected to each machine of its settings, and lends that connection to the server there.
//! - That server uses it backwards: a command there with `--on` this machine goes over it. Then this server lends
//!   the next one. So each use has a connection of its own, and none can hold up another.
//! - What comes backwards is a caller of that machine ([`crate::connection::serve_back`]).

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_protocol::client::{
    ALIVE_EVERY, ALIVE_MISSED, Connections, Event, FromClient, FromMachine, MachineLink, Tell,
    ToMachine,
};
use kea_protocol::frame::{self, TooLong};
use kea_protocol::hello::MachineId;
use kea_protocol::state::There;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{Notify, Semaphore, oneshot};
use tokio::task::AbortHandle;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout, timeout_at};

use crate::connection;
use crate::core::{Core, Phase};
use crate::login::State;
use crate::{Lent, sys};

/// The longest pause between two tries.
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// A connection that lived this long was a good one: the pauses begin anew.
const LIVES: Duration = Duration::from_secs(10);
/// So many uses of one machine at the same time.
const MOST_USED: usize = 32;
/// How long a use waits for a machine that lends the next connection just now.
const NEXT: Duration = Duration::from_secs(10);
/// How long after a use the next connection is still expected.
const EXPECTED: Duration = Duration::from_secs(15);
/// How long the other server has to say that it begins.
const BEGINS: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Far {
    inner: Mutex<Inner>,
    /// A machine lent a connection.
    lent: Notify,
}

#[derive(Default)]
struct Inner {
    /// To the machines of the settings, by their names.
    out: BTreeMap<String, Out>,
    /// From machines that lent a connection, since this server runs.
    lenders: HashMap<MachineId, Lender>,
    /// For the number of each spare.
    last: u64,
}

struct Out {
    link: MachineLink,
    /// Its Kea, once it was met.
    machine: Option<MachineId>,
    task: AbortHandle,
}

struct Lender {
    host: String,
    /// Those that nobody uses, each with its number.
    spares: Vec<(u64, oneshot::Sender<Wanted>)>,
    used: usize,
    last: Last,
}

impl Lender {
    fn is_there(&self) -> bool {
        !self.spares.is_empty() || self.used > 0 || matches!(self.last, Last::Used(_))
    }
}

/// Why the last spare that left did so.
#[derive(Clone, Copy)]
enum Last {
    /// Somebody took it, so the next one is on its way.
    Used(Instant),
    /// Seconds since 1970.
    Lost(u64),
}

type Wanted = oneshot::Sender<UnixStream>;

/// A connection that somebody here uses.
pub struct Use {
    pub stream: UnixStream,
    core: Arc<Core>,
    machine: MachineId,
}

impl Drop for Use {
    fn drop(&mut self) {
        if let Some(lender) = self.core.far.lock().lenders.get_mut(&self.machine) {
            lender.used -= 1;
        }
    }
}

impl Far {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a connection from this Kea is there.
    pub fn is_from(&self, machine: &MachineId) -> bool {
        let inner = self.lock();
        inner.lenders.get(machine).is_some_and(Lender::is_there)
    }

    fn says(&self, name: &str, link: MachineLink, machine: Option<&MachineId>) {
        if let Some(out) = self.lock().out.get_mut(name) {
            out.link = match (out.link, link) {
                // Since the first loss.
                (MachineLink::Away { since }, MachineLink::Away { .. }) => {
                    MachineLink::Away { since }
                }
                (_, link) => link,
            };
            out.machine = machine.cloned().or(out.machine.take());
        }
    }
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

/// Stays connected to the machines that the settings name now, and to no others.
pub fn connect(core: &Arc<Core>) {
    let names = (core.others.machines)();
    let mut inner = core.far.lock();
    inner.out.retain(|name, out| {
        let stays = names.contains(name);
        if !stays {
            out.task.abort();
        }
        stays
    });
    for name in names {
        inner.out.entry(name.clone()).or_insert_with(|| Out {
            link: MachineLink::Connecting,
            machine: None,
            task: tokio::spawn(stay(core.clone(), name)).abort_handle(),
        });
    }
}

/// The keys of the person are with the program that their login shell names, which is not always that of this server.
fn agent(core: &Core) -> Option<OsString> {
    let login = match &*core.login.state() {
        State::Good(login) => login.clone(),
        _ => return None,
    };
    let mut all = login.0.iter();
    let found = all.find(|(name, _)| OsString::from(name.clone()) == "SSH_AUTH_SOCK");
    found.map(|(_, value)| value.clone().into())
}

/// Lends one connection after the other to this machine, for as long as the server runs.
async fn stay(core: Arc<Core>, name: String) {
    let places = Arc::new(Semaphore::new(MOST_USED));
    let mut tried: u32 = 0;
    loop {
        let Ok(place) = places.clone().acquire_owned().await else {
            return;
        };
        let own = There {
            machine: core.machine.clone(),
            host: sys::host_name(),
            pane: None,
            name: None,
        };
        let began = Instant::now();
        let lent = async {
            let Lent { machine, begun } =
                (core.others.lends)(name.clone(), own, agent(&core)).await?;
            if machine == core.machine {
                return Ok(None);
            }
            core.far.says(&name, MachineLink::Connected, Some(&machine));
            let (stream, keep) = begun.await?;
            Ok::<_, String>(Some((machine, stream, keep)))
        };
        match lent.await {
            Ok(None) => return core.far.says(&name, MachineLink::Itself, None),
            Ok(Some((machine, stream, keep))) => {
                tried = 0;
                let serve = connection::serve_back(core.clone(), stream, machine, name.clone());
                tokio::spawn(async move {
                    serve.await;
                    drop((keep, place));
                });
            }
            // Nobody is told: a machine that sleeps is no error.
            Err(_) => {
                core.far
                    .says(&name, MachineLink::Away { since: now() }, None);
                if began.elapsed() >= LIVES {
                    tried = 0;
                }
                let pause = Duration::from_millis(500).saturating_mul(1 << tried.min(10));
                sleep(pause.min(LONGEST_PAUSE)).await;
                tried = tried.saturating_add(1);
            }
        }
    }
}

/// A connection that another server lent to this one, until somebody takes it or it is lost.
pub async fn keep(core: &Arc<Core>, mut stream: UnixStream, buffer: Vec<u8>, there: There) {
    let machine = there.machine;
    let (want, wanted) = oneshot::channel();
    let number = {
        let mut inner = core.far.lock();
        inner.last += 1;
        let number = inner.last;
        let lender = inner
            .lenders
            .entry(machine.clone())
            .or_insert_with(|| Lender {
                host: String::new(),
                spares: Vec::new(),
                used: 0,
                last: Last::Lost(now()),
            });
        lender.host = there.host;
        lender.spares.push((number, want));
        number
    };
    core.far.lent.notify_waiters();
    let parked = park(&mut stream, buffer, wanted);
    let taken = tokio::select! {
        taken = parked => taken,
        () = core.reaches(Phase::Closed) => None,
    };
    match taken {
        // Nobody may wait any more.
        Some(wanted) => drop(wanted.send(stream)),
        None => {
            if let Some(lender) = core.far.lock().lenders.get_mut(&machine) {
                lender.spares.retain(|(one, _)| *one != number);
                lender.last = Last::Lost(now());
            }
        }
    }
}

/// Only the signs of life go over it. When somebody wants it, this gives them once the other side began.
/// `None`: it is lost.
async fn park(
    stream: &mut UnixStream,
    mut buffer: Vec<u8>,
    mut wanted: oneshot::Receiver<Wanted>,
) -> Option<Wanted> {
    let mut alive = interval(ALIVE_EVERY);
    alive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut missed = 0;
    let wanted = loop {
        while said(&mut buffer)?.is_some() {}
        let (mut reader, mut writer) = stream.split();
        tokio::select! {
            read = reader.read_buf(&mut buffer) => {
                if read.ok()? == 0 {
                    return None;
                }
                missed = 0;
            }
            _ = alive.tick() => {
                missed += 1;
                if missed > ALIVE_MISSED {
                    return None;
                }
                write(&mut writer, Event::Alive {}.encode()).await?;
            }
            wanted = &mut wanted => break wanted.ok()?,
        }
    };
    let begins = async {
        write(stream, Event::Begin {}.encode()).await?;
        loop {
            while let Some(message) = said(&mut buffer)? {
                if let FromClient::Tell(Tell::Begun {}) = message {
                    return Some(());
                }
            }
            if stream.read_buf(&mut buffer).await.ok()? == 0 {
                return None;
            }
        }
    };
    timeout(BEGINS, begins).await.ok()??;
    Some(wanted)
}

/// The next whole frame. `None`: it makes no sense.
fn said(buffer: &mut Vec<u8>) -> Option<Option<FromClient>> {
    let Some((frame, len)) = frame::split(buffer).ok()? else {
        return Some(None);
    };
    let message = FromClient::decode(frame).ok()?;
    buffer.drain(..len);
    Some(Some(message))
}

async fn write(
    to: &mut (impl AsyncWriteExt + Unpin),
    frame: Result<Vec<u8>, TooLong>,
) -> Option<()> {
    timeout(BEGINS, to.write_all(&frame.ok()?)).await.ok()?.ok()
}

/// A connection from the machine with this ID, or else with this host name.
pub async fn join(
    core: &Arc<Core>,
    name: &str,
    machine: Option<&MachineId>,
) -> Result<Use, &'static str> {
    let until = Instant::now() + NEXT;
    loop {
        let lent = core.far.lent.notified();
        tokio::pin!(lent);
        // Before the look, so that none is missed.
        lent.as_mut().enable();
        let spare = {
            let mut inner = core.far.lock();
            let found = inner.lenders.iter_mut().find(|(id, lender)| match machine {
                Some(machine) => *id == machine,
                None => lender.host.eq_ignore_ascii_case(name),
            });
            let Some((id, lender)) = found else {
                return Err("none");
            };
            match lender.spares.pop() {
                Some((_, spare)) => {
                    lender.last = Last::Used(Instant::now());
                    lender.used += 1;
                    Some((id.clone(), spare))
                }
                None => match lender.last {
                    Last::Used(at) if lender.used > 0 || at.elapsed() < EXPECTED => None,
                    _ => return Err("none"),
                },
            }
        };
        let Some((machine, spare)) = spare else {
            match timeout_at(until, lent).await {
                Ok(()) => continue,
                Err(_) => return Err("none that is free"),
            }
        };
        let (give, given) = oneshot::channel();
        let _ = spare.send(give);
        match given.await {
            Ok(stream) => {
                return Ok(Use {
                    stream,
                    core: core.clone(),
                    machine,
                });
            }
            // It was lost before anybody noticed.
            Err(_) => {
                if let Some(lender) = core.far.lock().lenders.get_mut(&machine) {
                    lender.used -= 1;
                    lender.last = Last::Lost(now());
                }
            }
        }
    }
}

pub fn connections(core: &Arc<Core>) -> Connections {
    connect(core);
    let inner = core.far.lock();
    let to = inner.out.iter().map(|(name, out)| ToMachine {
        name: name.clone(),
        machine: out.machine.clone(),
        link: out.link,
    });
    let from = inner.lenders.iter().map(|(machine, lender)| FromMachine {
        machine: machine.clone(),
        host: lender.host.clone(),
        link: match lender.last {
            Last::Lost(since) if !lender.is_there() => MachineLink::Away { since },
            _ => MachineLink::Connected,
        },
    });
    Connections {
        to: to.collect(),
        from: from.collect(),
    }
}
