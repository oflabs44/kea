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
    ToMachine, same_host,
};
use kea_protocol::frame::{self, TooLong};
use kea_protocol::hello::MachineId;
use kea_protocol::state::There;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{Notify, Semaphore, oneshot, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout, timeout_at};

use crate::connection;
use crate::core::{Core, Phase};
use crate::login::State;
use crate::{Lent, NoLend, sys};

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
/// So many lent connections wait at a machine, so that a second use right after one need not wait for a sign-in.
const SPARES: usize = 2;
/// The pause after a try that can have asked the person, or that cannot help. Somebody who wants the machine ends it.
const QUIET: Duration = Duration::from_secs(60 * 60);
/// A machine that lent nothing for so long is forgotten.
const FORGET: Duration = Duration::from_secs(24 * 60 * 60);
/// How long the other server has to say that it begins.
const BEGINS: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Far {
    inner: Mutex<Inner>,
    /// A machine lent a connection.
    lent: Notify,
    /// A machine that was not there is.
    arrived: watch::Sender<()>,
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
    /// Somebody wants it now.
    wake: Arc<Notify>,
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
        let expects = matches!(self.last, Last::Used(at) if at.elapsed() < EXPECTED);
        !self.spares.is_empty() || self.used > 0 || expects
    }

    /// Of one that is not there.
    fn away_since(&self) -> u64 {
        match self.last {
            Last::Used(at) => now().saturating_sub(at.elapsed().as_secs()),
            Last::Lost(since) => since,
        }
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

    pub fn arrivals(&self) -> watch::Receiver<()> {
        self.arrived.subscribe()
    }

    fn says(&self, name: &str, link: MachineLink, machine: Option<&MachineId>) {
        if let Some(out) = self.lock().out.get_mut(name) {
            // Away since the first loss.
            let still_away = matches!(out.link, MachineLink::Away { .. })
                && matches!(link, MachineLink::Away { .. });
            if !still_away {
                out.link = link;
            }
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
    let Some(names) = (core.others.machines)() else {
        return;
    };
    let mut inner = core.far.lock();
    inner.out.retain(|name, out| {
        let stays = names.contains(name);
        if !stays {
            out.task.abort();
        }
        stays
    });
    for name in names {
        inner.out.entry(name.clone()).or_insert_with(|| {
            let wake = Arc::new(Notify::new());
            Out {
                link: MachineLink::Connecting,
                machine: None,
                task: tokio::spawn(stay(core.clone(), name, wake.clone())).abort_handle(),
                wake,
            }
        });
    }
}

/// The keys of the person are with the program that their login shell names, which is not always that of this server.
pub fn agent(core: &Core) -> Option<OsString> {
    let login = match &*core.login.state() {
        State::Good(login) => login.clone(),
        _ => return None,
    };
    let mut all = login.0.iter();
    let found = all.find(|(name, _)| OsString::from(name.clone()) == "SSH_AUTH_SOCK");
    found.map(|(_, value)| value.clone().into())
}

/// Keeps connections lent to this machine, for as long as the server runs.
async fn stay(core: Arc<Core>, name: String, wake: Arc<Notify>) {
    let places = Arc::new(Semaphore::new(MOST_USED));
    // Each one ends when it is used (`true`) or lost.
    let mut spares = JoinSet::new();
    // When it was reached, until something fails.
    let mut reached: Option<Instant> = None;
    let mut tried: u32 = 0;
    loop {
        let mut lost = false;
        while let Some(ended) = spares.try_join_next() {
            match ended {
                Ok(true) => tried = 0,
                _ => lost = true,
            }
        }
        let failed = if lost {
            NoLend::Away
        } else if spares.len() < SPARES {
            match lend(&core, &name, &places, &mut spares).await {
                Ok(Reached::Other) => {
                    reached.get_or_insert_with(Instant::now);
                    continue;
                }
                Ok(Reached::Itself) => return core.far.says(&name, MachineLink::Itself, None),
                Err(why) => why,
            }
        } else if let Some(Ok(true)) = spares.join_next().await {
            tried = 0;
            continue;
        } else {
            NoLend::Away
        };
        // Not the time of the try: one that hangs is no good connection.
        if reached.take().is_some_and(|at| at.elapsed() >= LIVES) {
            tried = 0;
        }
        // Nobody is told: a machine that sleeps is no error.
        let link = match failed {
            NoLend::Away => {
                if spares.is_empty() {
                    let since = now();
                    core.far.says(&name, MachineLink::Away { since }, None);
                }
                let pause = Duration::from_millis(500).saturating_mul(1 << tried.min(10));
                sleep(pause.min(LONGEST_PAUSE)).await;
                tried = tried.saturating_add(1);
                continue;
            }
            NoLend::SignInRefused(why) => MachineLink::SignInRefused { why },
            NoLend::TooOld => MachineLink::TooOld,
        };
        // Before anybody can see it: who looks right then wakes it too.
        let woken = wake.notified();
        tokio::pin!(woken);
        woken.as_mut().enable();
        core.far.says(&name, link, None);
        tokio::select! {
            () = woken => {}
            () = sleep(QUIET) => {}
        }
    }
}

/// Which Kea a try reached.
enum Reached {
    Other,
    /// The entry of the settings leads to this one.
    Itself,
}

/// Lends one more connection, which `spares` waits on.
async fn lend(
    core: &Arc<Core>,
    name: &str,
    places: &Arc<Semaphore>,
    spares: &mut JoinSet<bool>,
) -> Result<Reached, NoLend> {
    let place = places.clone().acquire_owned().await;
    let place = place.map_err(|_| NoLend::Away)?;
    let own = There {
        machine: core.machine.clone(),
        host: sys::host_name(),
        pane: None,
        name: None,
        project: None,
        guest_of: None,
    };
    let Lent { machine, begun } = (core.others.lends)(name.to_owned(), own, agent(core)).await?;
    if machine == core.machine {
        return Ok(Reached::Itself);
    }
    core.far.says(name, MachineLink::Connected, Some(&machine));
    let (core, name) = (core.clone(), name.to_owned());
    spares.spawn(async move {
        let Ok((stream, keep)) = begun.await else {
            return false;
        };
        let serve = connection::serve_back(core, stream, machine, name);
        tokio::spawn(async move {
            serve.await;
            drop((keep, place));
        });
        true
    });
    Ok(Reached::Other)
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
        let was_there = lender.is_there();
        lender.host = there.host;
        lender.spares.push((number, want));
        if !was_there {
            core.far.arrived.send_replace(());
        }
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
            if let Some(out) = inner.out.get(name) {
                out.wake.notify_waiters();
            }
            // One that is gone can have the same host name, such as a Kea that was set up anew.
            let found = inner.lenders.iter_mut().find(|(id, lender)| {
                lender.is_there()
                    && match machine {
                        Some(machine) => *id == machine,
                        None => same_host(&lender.host, name),
                    }
            });
            let Some((id, lender)) = found else {
                return Err("none");
            };
            // Without a spare, the next one is on its way.
            lender.spares.pop().map(|(_, spare)| {
                lender.last = Last::Used(Instant::now());
                lender.used += 1;
                (id.clone(), spare)
            })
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
    let mut inner = core.far.lock();
    inner.lenders.retain(|_, lender| {
        lender.is_there() || now().saturating_sub(lender.away_since()) < FORGET.as_secs()
    });
    let to = inner.out.iter().map(|(name, out)| {
        // Whoever looks may have just unlocked their keys.
        out.wake.notify_waiters();
        ToMachine {
            name: name.clone(),
            machine: out.machine.clone(),
            link: out.link.clone(),
        }
    });
    let from = inner.lenders.iter().map(|(machine, lender)| FromMachine {
        machine: machine.clone(),
        host: lender.host.clone(),
        link: match lender.is_there() {
            true => MachineLink::Connected,
            false => MachineLink::Away {
                since: lender.away_since(),
            },
        },
    });
    Connections {
        to: to.collect(),
        from: from.collect(),
    }
}
