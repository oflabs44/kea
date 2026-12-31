//! The connections between this server and those of other machines.
//!
//! - It stays connected to each machine of its settings, and lends that connection to the server there.
//! - That server uses it backwards: a command there with `--on` this machine goes over it. Then this server lends
//!   the next one, or as many as are waited for there. So each use has a connection of its own, and none can hold up
//!   another.
//! - What comes backwards is a caller of that machine ([`crate::connection::serve_back`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kea_protocol::client::{
    ALIVE_EVERY, ALIVE_MISSED, Connections, Event, FromClient, FromMachine, MachineLink,
    QUIET_AFTER_REFUSAL, Tell, ToMachine, Tried, same_host,
};
use kea_protocol::frame::{self, TooLong};
use kea_protocol::hello::MachineId;
use kea_protocol::state::{Computer, There};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::futures::Notified;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, broadcast, oneshot, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, MissedTickBehavior, interval, timeout, timeout_at};

use crate::connection;
use crate::core::{Core, Phase};
use crate::login::State;
use crate::{Lent, NoLend, sys};

/// The longest pause between two tries.
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// So often a pause looks whether the network changed.
const LOOKS: Duration = Duration::from_secs(5);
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
/// More than the spares are lent only up to so many in all, so that they fit in one login: `sshd` takes 10 there as it
/// comes, and one that has just ended can still count.
const ONE_LOGIN: usize = 8;
/// A machine that lent nothing for so long is forgotten.
const FORGET: Duration = Duration::from_secs(24 * 60 * 60);
/// How long somebody waits for a try: longer than one that hangs, and the one after it.
const TRIED: Duration = Duration::from_secs(30);
/// How long somebody waits for a connection from there, once its own computer was asked for it.
const COMES_BACK: Duration = Duration::from_secs(15);
/// How long the other server has to say that it begins.
const BEGINS: Duration = Duration::from_secs(5);
/// Why a machine is away that was connected.
const LOST: &str = "the connection was lost";

#[derive(Default)]
pub struct Far {
    inner: Mutex<Inner>,
    /// A machine lent a connection.
    lent: Notify,
    /// A machine that was not there is.
    arrived: watch::Sender<()>,
    /// Somebody wants a connection from another machine. Each client from one listens.
    wanted: Wanting,
}

struct Wanting(broadcast::Sender<()>);

impl Default for Wanting {
    fn default() -> Wanting {
        Wanting(broadcast::Sender::new(1))
    }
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
    /// A try can work now.
    wake: Arc<Notify>,
    tries: watch::Sender<Count>,
}

/// The tries of one machine, counted.
#[derive(Clone, Copy, Default)]
struct Count {
    begun: u64,
    /// The last one whose end is known.
    ended: u64,
}

struct Lender {
    host: String,
    /// Those that nobody uses, each with its number.
    spares: Vec<(u64, oneshot::Sender<Wanted>)>,
    used: usize,
    /// So many wait for the next one.
    waits: usize,
    last: Last,
}

impl Lender {
    fn is_there(&self) -> bool {
        let expects = matches!(self.last, Last::Used(at) if at.elapsed() < EXPECTED);
        !self.spares.is_empty() || self.used > 0 || expects
    }

    fn link(&self) -> MachineLink {
        match self.is_there() {
            true => MachineLink::Connected { over: None },
            false => MachineLink::Away {
                since: self.away_since(),
                why: None,
            },
        }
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

/// Somebody wants it, and so many more wait for another one.
struct Wanted {
    give: oneshot::Sender<UnixStream>,
    waits: usize,
}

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

/// Somebody waits for the next connection of this machine.
struct Waits<'a> {
    far: &'a Far,
    machine: MachineId,
}

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        if let Some(lender) = self.far.lock().lenders.get_mut(&self.machine) {
            lender.waits -= 1;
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

    pub fn wishes(&self) -> broadcast::Receiver<()> {
        self.wanted.0.subscribe()
    }

    /// They left the account. One that is there stays until it goes.
    pub fn forget(&self, left: &[MachineId]) {
        let mut inner = self.lock();
        (inner.lenders).retain(|machine, lender| lender.is_there() || !left.contains(machine));
    }

    /// To the machine with this name in the settings.
    fn link_to(&self, name: &str) -> Option<MachineLink> {
        self.lock().out.get(name).map(|out| out.link.clone())
    }

    /// The Kea of the machine with this name in the settings.
    fn met(&self, name: &str) -> Option<MachineId> {
        self.lock().out.get(name)?.machine.clone()
    }

    fn begins(&self, name: &str) {
        if let Some(out) = self.lock().out.get(name) {
            out.tries.send_modify(|tries| tries.begun += 1);
        }
    }

    fn says(&self, name: &str, link: MachineLink, machine: Option<&MachineId>) {
        if let Some(out) = self.lock().out.get_mut(name) {
            out.link = match (&out.link, link) {
                // Away since the first loss, with the last reason.
                (MachineLink::Away { since, .. }, MachineLink::Away { why, .. }) => {
                    MachineLink::Away { since: *since, why }
                }
                (_, link) => link,
            };
            out.machine = machine.cloned().or(out.machine.take());
            out.tries.send_modify(|tries| tries.ended = tries.begun);
        }
    }

    /// The last connection from before the try that runs now is gone. What becomes of that try is still open.
    fn lost_last(&self, name: &str) {
        if let Some(out) = self.lock().out.get_mut(name)
            && matches!(out.link, MachineLink::Connected { .. })
        {
            let (since, why) = (now(), Some(LOST.to_owned()));
            out.link = MachineLink::Away { since, why };
        }
    }
}

/// A computer of the account is there now, or was until now.
fn saw(core: &Arc<Core>, machine: &MachineId) {
    // For one that is not in the account, this changes nothing.
    let _ = core.act(|draft| {
        draft.model.saw(machine, now());
        Ok(())
    });
}

/// This server stops, and the next one says since when the others are away.
pub fn leaves(core: &Arc<Core>) {
    let there: Vec<_> = (core.far.lock().lenders.iter())
        .filter(|(_, lender)| lender.is_there())
        .map(|(machine, _)| machine.clone())
        .collect();
    there.iter().for_each(|machine| saw(core, machine));
}

pub fn now() -> u64 {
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
                tries: watch::Sender::default(),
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
///
/// While nothing is lent, it opens one at a time: each try can ask the person for their key. After that, as many at once
/// as somebody there waits for: they share the login of the first.
async fn stay(core: Arc<Core>, name: String, wake: Arc<Notify>) {
    let places = Arc::new(Semaphore::new(MOST_USED));
    let mut opens = JoinSet::new();
    // Each one ends when it is used or lost, and says of which round it is.
    let mut spares = JoinSet::new();
    // So many wait there for one.
    let mut waits = 0;
    // When it was reached, and over which address, until something fails.
    let mut reached: Option<(Instant, Option<String>)> = None;
    // Each failure begins a new one.
    let mut round: u64 = 0;
    let mut tried: u32 = 0;
    let woken = wake.notified();
    tokio::pin!(woken);
    loop {
        // From before the try: what comes while it runs counts for the pause after it.
        if opens.is_empty() {
            woken.set(wake.notified());
            woken.as_mut().enable();
        }
        let mut is_full = false;
        while opens.is_empty() || reached.is_some() {
            let free = opens.len() + spares.len();
            let taken = MOST_USED - places.available_permits();
            if free >= SPARES && (free >= waits || taken >= ONE_LOGIN) {
                break;
            }
            let Ok(place) = places.clone().try_acquire_owned() else {
                is_full = true;
                break;
            };
            // One at a time takes the addresses in their order, and so finds a better one that works again. Those beside it
            // do not wait for one that is silent.
            let over = match &reached {
                Some((_, over)) if !opens.is_empty() => over.clone(),
                _ => None,
            };
            core.far.begins(&name);
            let is_extra = free >= SPARES;
            opens.spawn(lend(core.clone(), name.clone(), over, place, is_extra));
        }
        let failed = tokio::select! {
            Some(opened) = opens.join_next() => match opened {
                Ok(Ok(Reached::Other(over, spare))) => {
                    let since = reached.map_or_else(Instant::now, |(since, _)| since);
                    reached = Some((since, over));
                    spares.spawn(async move { (round, spare.await) });
                    continue;
                }
                Ok(Ok(Reached::Itself)) => return core.far.says(&name, MachineLink::Itself, None),
                Ok(Err(why)) => why,
                Err(e) => NoLend::Away(e.to_string()),
            },
            Some(ended) = spares.join_next() => match ended {
                Ok((_, Ended::Used { more })) => {
                    waits = more;
                    tried = 0;
                    continue;
                }
                Ok((_, Ended::Unneeded)) => {
                    waits = 0;
                    continue;
                }
                // Its round has failed already, so it says nothing of the try that runs now, or of what that reached.
                Ok((of, Ended::Lost)) if of != round => {
                    if spares.is_empty() && reached.is_none() {
                        core.far.lost_last(&name);
                    }
                    continue;
                }
                Ok((_, Ended::Lost)) | Err(_) => NoLend::Away(LOST.to_owned()),
            },
            // Until a use ends. Only then: else a place is free at once, and this would never rest.
            _ = places.acquire(), if is_full => continue,
        };
        // They go the same way, and the next try is alone again.
        opens = JoinSet::new();
        round += 1;
        waits = 0;
        // Not the time of the try: one that hangs is no good connection.
        if let Some((at, _)) = reached.take() {
            if at.elapsed() >= LIVES {
                tried = 0;
            }
            if let Some(machine) = core.far.met(&name) {
                saw(&core, &machine);
            }
        }
        // Nobody is told: a machine that sleeps is no error.
        let link = match failed {
            NoLend::Away(why) => {
                if spares.is_empty() {
                    let (since, why) = (now(), Some(why));
                    core.far.says(&name, MachineLink::Away { since, why }, None);
                }
                let pause = Duration::from_millis(500).saturating_mul(1 << tried.min(10));
                tried = match rest(pause.min(LONGEST_PAUSE), woken.as_mut()).await {
                    Rest::Over => tried.saturating_add(1),
                    Rest::Changed => 0,
                };
                continue;
            }
            NoLend::SignInRefused(why) => MachineLink::SignInRefused { why },
            NoLend::TooOld => MachineLink::TooOld,
        };
        core.far.says(&name, link, None);
        // A connection of somebody else that got through ends it, and whoever looks at the list.
        let _ = timeout(QUIET_AFTER_REFUSAL, woken.as_mut()).await;
    }
}

enum Rest {
    /// The time is over, or somebody wants a try now.
    Over,
    /// The computer woke up, or has another network. That can take a moment to work, so the pauses begin anew.
    Changed,
}

/// The pause after a loss. No system tells this in the same way as the others, so it looks now and then, and only while
/// a machine is away.
async fn rest(pause: Duration, mut woken: Pin<&mut Notified<'_>>) -> Rest {
    let (began, clock, network) = (Instant::now(), SystemTime::now(), sys::network());
    loop {
        let left = pause.saturating_sub(began.elapsed());
        if left.is_zero() || timeout(left.min(LOOKS), woken.as_mut()).await.is_ok() {
            return Rest::Over;
        }
        // Only the clock goes on while the computer sleeps.
        let slept = clock.elapsed().unwrap_or_default();
        if slept > began.elapsed() + LOOKS || sys::network() != network {
            return Rest::Changed;
        }
    }
}

/// Which Kea a try reached.
enum Reached {
    /// Over this address, and the connection that waits there now.
    Other(Option<String>, Spare),
    /// The entry of the settings leads to this one.
    Itself,
}

type Spare = Pin<Box<dyn Future<Output = Ended> + Send>>;

/// What became of a connection that waited at the other machine.
enum Ended {
    /// Somebody there uses it, and so many more wait for another one.
    Used {
        more: usize,
    },
    /// It was one more than the spares, and nobody wanted it. Whoever waited can have gone.
    Unneeded,
    Lost,
}

/// Lends one more connection. `first`: the address that it tries first. `is_extra`: it is more than the spares, so it
/// ends when nobody uses it for as long as somebody would wait.
async fn lend(
    core: Arc<Core>,
    name: String,
    first: Option<String>,
    place: OwnedSemaphorePermit,
    is_extra: bool,
) -> Result<Reached, NoLend> {
    let own = There {
        machine: core.machine.clone(),
        host: sys::host_name(),
        pane: None,
        name: None,
        app: None,
        project: None,
        guest_of: None,
    };
    let Lent {
        machine,
        over,
        begun,
    } = (core.others.lends)(name.clone(), own, agent(&core), first).await?;
    if machine == core.machine {
        return Ok(Reached::Itself);
    }
    let link = MachineLink::Connected { over: over.clone() };
    let was_there = matches!(core.far.link_to(&name), Some(MachineLink::Connected { .. }));
    core.far.says(&name, link, Some(&machine));
    if !was_there {
        core.far.arrived.send_replace(());
        saw(&core, &machine);
    }
    let spare = async move {
        let begun = match is_extra {
            true => match timeout(NEXT, begun).await {
                Ok(begun) => begun,
                Err(_) => return Ended::Unneeded,
            },
            false => begun.await,
        };
        let Ok((stream, keep, more)) = begun else {
            return Ended::Lost;
        };
        let serve = connection::serve_back(core, stream, machine, name);
        tokio::spawn(async move {
            serve.await;
            drop((keep, place));
        });
        Ended::Used { more }
    };
    Ok(Reached::Other(over, Box::pin(spare)))
}

/// A connection that another server lent to this one, until somebody takes it or it is lost.
pub async fn keep(core: &Arc<Core>, mut stream: UnixStream, buffer: Vec<u8>, there: There) {
    let machine = there.machine;
    let (want, wanted) = oneshot::channel();
    let (number, was_there) = {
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
                waits: 0,
                last: Last::Lost(now()),
            });
        let was_there = lender.is_there();
        lender.host = there.host;
        lender.spares.push((number, want));
        if !was_there {
            core.far.arrived.send_replace(());
        }
        (number, was_there)
    };
    if !was_there {
        saw(core, &machine);
    }
    core.far.lent.notify_waiters();
    let parked = park(&mut stream, buffer, wanted);
    let taken = tokio::select! {
        taken = parked => taken,
        () = core.reaches(Phase::Closed) => None,
    };
    match taken {
        // Nobody may wait any more.
        Some(wanted) => drop(wanted.give.send(stream)),
        None => {
            if let Some(lender) = core.far.lock().lenders.get_mut(&machine) {
                lender.spares.retain(|(one, _)| *one != number);
                lender.last = Last::Lost(now());
            }
            saw(core, &machine);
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
        let waits = wanted.waits;
        write(stream, Event::Begin { waits }.encode()).await?;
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
    let mut waiting: Option<Waits> = None;
    loop {
        let lent = core.far.lent.notified();
        tokio::pin!(lent);
        // Before the look, so that none is missed.
        lent.as_mut().enable();
        let spare = {
            let mut inner = core.far.lock();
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
            match lender.spares.pop() {
                Some((_, spare)) => {
                    lender.last = Last::Used(Instant::now());
                    lender.used += 1;
                    let waits = lender.waits - usize::from(waiting.is_some());
                    Some((id.clone(), spare, waits))
                }
                None => {
                    if waiting.is_none() {
                        lender.waits += 1;
                        let machine = id.clone();
                        waiting = Some(Waits {
                            far: &core.far,
                            machine,
                        });
                    }
                    None
                }
            }
        };
        let Some((machine, spare, waits)) = spare else {
            match timeout_at(until, lent).await {
                Ok(()) => continue,
                Err(_) => return Err("none that is free"),
            }
        };
        let (give, given) = oneshot::channel();
        drop(waiting.take());
        let _ = spare.send(Wanted { give, waits });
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

/// Only the machine with this name. Unlike [`connections`], it makes no try.
pub fn peek(core: &Core, name: &str) -> Connections {
    let inner = core.far.lock();
    let one = inner.out.get(name).map(|out| ToMachine {
        name: name.to_owned(),
        machine: out.machine.clone(),
        link: out.link.clone(),
    });
    Connections {
        to: one.into_iter().collect(),
        from: Vec::new(),
    }
}

/// Tries at once to connect with this machine, or with all, and waits for what becomes of it.
pub async fn try_now(core: &Arc<Core>, name: Option<String>) -> Vec<Tried> {
    connect(core);
    let names = match name {
        Some(name) => BTreeSet::from([name]),
        None => names(core),
    };
    let mut tries = JoinSet::new();
    for name in names {
        let core = core.clone();
        tries.spawn(async move { try_one(&core, &name).await });
    }
    let mut all = tries.join_all().await;
    all.sort_by(|one, other| one.name.cmp(&other.name));
    all
}

async fn try_one(core: &Core, name: &str) -> Tried {
    let (own, back) = (from_here(core, name), from_there(core, name));
    tokio::pin!(own, back);
    let (to, asked) = tokio::select! {
        biased;
        to = &mut own => match to {
            Some(MachineLink::Connected { .. } | MachineLink::Itself) => (to, 0),
            _ => (to, back.await),
        },
        asked = &mut back => {
            let came = matches!(link_from(core, name), Some(MachineLink::Connected { .. }));
            match came {
                true => (core.far.link_to(name), asked),
                false => (own.await, asked),
            }
        }
    };
    let from = link_from(core, name);
    Tried {
        name: name.to_owned(),
        to,
        from,
        asked,
    }
}

/// What becomes of a try to reach it that begins now. `None`: this server does not stay connected to it.
async fn from_here(core: &Core, name: &str) -> Option<MachineLink> {
    let link = || core.far.link_to(name);
    let (mut tries, before) = {
        let inner = core.far.lock();
        let out = inner.out.get(name)?;
        let tries = out.tries.subscribe();
        let before = tries.borrow().begun;
        out.wake.notify_waiters();
        (tries, before)
    };
    let ended = async {
        loop {
            // One that began earlier only counts when it worked.
            let ended = tries.borrow_and_update().ended;
            let is_there = matches!(
                link(),
                None | Some(MachineLink::Connected { .. } | MachineLink::Itself)
            );
            if is_there || ended > before || tries.changed().await.is_err() {
                return;
            }
        }
    };
    let _ = timeout(TRIED, ended).await;
    link()
}

/// Asks the clients from other machines to let their server connect, when nothing from this one is there, and waits for
/// it. Gives how many were asked.
async fn from_there(core: &Core, name: &str) -> usize {
    let mut arrivals = core.far.arrivals();
    let is_there = || {
        let from = link_from(core, name);
        matches!(from, Some(MachineLink::Connected { .. }))
    };
    if is_there() {
        return 0;
    }
    let asked = core.far.wanted.0.send(()).unwrap_or(0);
    if asked > 0 {
        let comes = async { while !is_there() && arrivals.changed().await.is_ok() {} };
        let _ = timeout(COMES_BACK, comes).await;
    }
    asked
}

/// The machines that lent a connection, and the computers of the account that were ever connected with this one, also
/// before this server ran.
fn known(core: &Core) -> Vec<FromMachine> {
    let computers = core.look(|model| model.computers.clone());
    let mut inner = core.far.lock();
    inner.lenders.retain(|_, lender| {
        lender.is_there() || now().saturating_sub(lender.away_since()) < FORGET.as_secs()
    });
    let lenders = inner.lenders.iter().map(|(machine, lender)| FromMachine {
        machine: machine.clone(),
        host: lender.host.clone(),
        link: lender.link(),
    });
    let mut all: Vec<_> = lenders.collect();
    for Computer {
        machine,
        host,
        seen,
    } in computers
    {
        let Some(since) = seen else { continue };
        match all.iter_mut().find(|one| one.machine == machine) {
            // This server can also have reached it by itself since then.
            Some(one) => {
                if let MachineLink::Away { since: lost, .. } = &mut one.link {
                    *lost = since.max(*lost);
                }
            }
            None => all.push(FromMachine {
                machine,
                host,
                link: MachineLink::Away { since, why: None },
            }),
        }
    }
    all
}

/// The machines that are connected with this one now, in either way, each with its name. And the names of those that are
/// not.
pub fn machines(core: &Core) -> (Vec<(MachineId, String)>, Vec<String>) {
    let (mut there, mut away) = (BTreeMap::new(), BTreeSet::new());
    for one in known(core) {
        let name = (core.others.name)(&one.machine).unwrap_or(one.host);
        match one.link {
            MachineLink::Connected { .. } => drop(there.insert(one.machine, name)),
            _ => drop(away.insert(name)),
        }
    }
    for (name, out) in &core.far.lock().out {
        match (&out.link, &out.machine) {
            (MachineLink::Connected { .. }, Some(machine)) => {
                there.insert(machine.clone(), name.clone());
            }
            (MachineLink::Itself, _) => {}
            _ => drop(away.insert(name.clone())),
        }
    }
    away.retain(|name| there.values().all(|one| one != name));
    (there.into_iter().collect(), away.into_iter().collect())
}

/// Of the machine that was met with this name of the settings, or else has this host name.
fn link_from(core: &Core, name: &str) -> Option<MachineLink> {
    let is_it = |one: &FromMachine| match (core.others.name)(&one.machine) {
        Some(known) => known == name,
        None => same_host(&one.host, name),
    };
    let all = known(core).into_iter().filter(is_it).map(|one| one.link);
    // One that is gone can have the same host name.
    all.max_by_key(|link| matches!(link, MachineLink::Connected { .. }))
}

/// Those of the settings, and those that only ever came from there.
fn names(core: &Core) -> BTreeSet<String> {
    let from = known(core).into_iter();
    let from = from.map(|one| (core.others.name)(&one.machine).unwrap_or(one.host));
    let from: BTreeSet<_> = from.collect();
    let inner = core.far.lock();
    inner.out.keys().cloned().chain(from).collect()
}

/// `reached`: a client got through to this machine, so only that one is tried at once. Else all are: whoever looks may
/// have just unlocked their keys.
pub fn connections(core: &Arc<Core>, reached: Option<&str>) -> Connections {
    connect(core);
    let from = known(core);
    let inner = core.far.lock();
    let to = inner.out.iter().map(|(name, out)| {
        if reached.is_none_or(|reached| reached == name) {
            out.wake.notify_waiters();
        }
        ToMachine {
            name: name.clone(),
            machine: out.machine.clone(),
            link: out.link.clone(),
        }
    });
    Connections {
        to: to.collect(),
        from,
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::*;
    use crate::login::Login;
    use crate::start::Starter;
    use crate::{Begun, Others, file, messages::Messages};

    type Answer = oneshot::Sender<Result<Lent, NoLend>>;

    /// A server with the machine `pc` in its settings. Each try to reach it waits for the answer of the test.
    fn server(folder: &std::path::Path) -> (Arc<Core>, mpsc::UnboundedReceiver<Answer>) {
        let (asks, tries) = mpsc::unbounded_channel();
        let others = Others {
            allows: Box::new(|_| Err(String::new())),
            place: Box::new(|| Err(String::new())),
            name: Box::new(|_| None),
            machines: Box::new(|| Some(vec!["pc".to_owned()])),
            lends: Box::new(move |_, _, _, _| {
                let (answer, answered) = oneshot::channel();
                let _ = asks.send(answer);
                Box::pin(async { answered.await.unwrap() })
            }),
            tells: Box::new(|_, _| Box::pin(async { Ok(()) })),
            ends: Box::new(|_, _| Box::pin(async { Some(Vec::new()) })),
        };
        let starter = Starter {
            folder: folder.to_owned(),
            profile: "test".to_owned(),
            binary: folder.join("kea"),
            machine: file::machine(folder).unwrap(),
        };
        let more = Box::new(|login: &kea_protocol::text::Environment| (login.clone(), None));
        let login = Login::new(folder.to_owned(), Begun::ByHand, more);
        let settings = (folder.join("settings.toml"), others);
        let (state, messages) = (file::load(folder).unwrap(), Messages::load(folder));
        let core = Core::new(state, starter, login, settings, messages).unwrap();
        (Arc::new(core), tries)
    }

    /// It is lost when the second value is dropped.
    fn lent() -> (Lent, oneshot::Sender<()>) {
        let (stays, lost) = oneshot::channel::<()>();
        let begun = async {
            let _ = lost.await;
            Err(NoLend::Away("lost".to_owned()))
        };
        let lent = Lent {
            machine: "f".repeat(32).try_into().unwrap(),
            over: None,
            begun: Box::pin(begun),
        };
        (lent, stays)
    }

    #[tokio::test]
    async fn a_spare_that_is_lost_late_does_not_end_the_next_try() {
        let folder = std::env::temp_dir().join(format!("kea-far-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (core, mut tries) = server(&folder);
        connect(&core);
        let mut spares = Vec::new();
        for _ in 0..SPARES {
            let (lent, stays) = lent();
            assert!(tries.recv().await.unwrap().send(Ok(lent)).is_ok());
            spares.push(stays);
        }
        drop(spares.pop());
        let next = tries.recv().await.unwrap();
        drop(spares.pop());
        while !matches!(core.far.link_to("pc"), Some(MachineLink::Away { .. })) {
            tokio::task::yield_now().await;
        }
        assert!(!next.is_closed(), "the late loss ended the next try");
        let (lent, _stays) = lent();
        let (link, _) = tokio::join!(from_here(&core, "pc"), async { next.send(Ok(lent)) });
        assert_eq!(link, Some(MachineLink::Connected { over: None }));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
