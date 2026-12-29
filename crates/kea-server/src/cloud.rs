//! The projects that are not local. The list of them is in the person's own Cloudflare account, behind one Worker (`crates/kea/src/cloud/worker.js`), and the files of each are a Git repository there (`files`).
//!
//! `cloud.json` has the way there, and what the account and this computer last agreed on. A difference to that on one
//! side is what changed there, also while this computer was away.

mod files;
pub mod work;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use kea_protocol::hello::MachineId;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{self, Owner, Place, ProjectId};
use kea_protocol::text::Text;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use crate::conversations::{self, Named, Whose};
use crate::core::Core;
use crate::far;
use crate::file;
use crate::model::{ProjectRef, Refusal, refuse};
use crate::notes;
use crate::registry::{Answer, Registry, choices, fields};
use crate::tasks;

const NAME: &str = "cloud.json";
/// Of `worker.js`, which says the same. Raise both when that file changes.
pub const VERSION: u64 = 4;
/// The first one that takes the entries of threads.
const HAS_THREADS: u64 = 4;
/// The pause before the next try: it grows from the first to the second.
const AGAIN: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));
/// Without an answer for two of them, the connection is lost, such as after a sleep of the computer.
const PING: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30);
/// A new Worker is not everywhere at once, and until then the account says that it does not know this computer.
const SPREADS: Duration = Duration::from_secs(10);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone, Serialize, Deserialize)]
struct Account {
    address: String,
    secret: String,
    /// The name of each project, by its ID there, as both sides had it last.
    known: BTreeMap<String, String>,
}

/// How this computer is connected to the account.
#[derive(Clone, Default)]
enum Link {
    /// Nobody logged in here.
    #[default]
    None,
    Connecting,
    Connected(mpsc::UnboundedSender<String>),
    /// The account does not know this computer.
    Refused,
    Away(String),
}

#[derive(Default)]
pub struct Cloud {
    inner: Mutex<Inner>,
    /// The way to the account is new.
    joined: Notify,
}

#[derive(Default)]
struct Inner {
    account: Option<Account>,
    link: Link,
    /// The version of the Worker, once it said it.
    worker: Option<u64>,
    /// The newest commit of each project in the account.
    heads: BTreeMap<String, Option<String>>,
    /// The keeper of the files of each project here.
    keepers: BTreeMap<String, Keeper>,
    /// The messages and the entries of threads that went over this connection.
    mailed: BTreeSet<String>,
    /// A task that came over this connection made no sense.
    has_skipped: bool,
    /// Who waits for which answer.
    asked: Vec<(String, oneshot::Sender<FromAccount>)>,
}

#[derive(Default)]
struct Keeper {
    wake: Arc<Notify>,
    /// Why the files here are not yet the same as in the account.
    waits: Option<String>,
}

#[derive(Clone, Deserialize)]
struct Listed {
    id: String,
    name: String,
    head: Option<String>,
    /// Which project it was before, on the computer that brought it: `<machine>:<number>`.
    origin: Option<String>,
}

#[derive(Clone, Deserialize)]
pub struct Computer {
    machine: MachineId,
    host: String,
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum FromAccount {
    Projects {
        /// Of the Worker.
        #[serde(default)]
        version: u64,
        all: Vec<Listed>,
        /// Of a Worker that knows tasks.
        #[serde(default)]
        account: String,
        #[serde(default)]
        computers: Vec<Computer>,
    },
    /// What another computer did with a task, or that a change of this one counts, or does not.
    Task(work::FromRow),
    /// An entry in the thread of a task, also one of this computer: then the account has it now.
    Entry(work::FromEntry),
    Mail {
        seq: u64,
        body: Value,
    },
    /// The account has this message of this computer.
    Mailed {
        id: String,
    },
    /// All that came while this computer was away is here.
    Synced {},
    Joined {
        hash: String,
    },
    Git {
        id: String,
        remote: String,
        token: String,
        /// In seconds.
        lives: u64,
    },
    /// It gives no access to the repository.
    Failed {
        id: String,
        why: String,
    },
}

impl FromAccount {
    /// What somebody waits for.
    fn key(&self) -> Option<&str> {
        match self {
            FromAccount::Joined { hash } => Some(hash),
            FromAccount::Git { id, .. } | FromAccount::Failed { id, .. } => Some(id),
            _ => None,
        }
    }
}

impl Cloud {
    pub fn load(folder: &std::path::Path) -> io::Result<Cloud> {
        let account = match std::fs::read(folder.join(NAME)) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let cloud = Cloud::default();
        cloud.lock().account = account;
        Ok(cloud)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn says(&self, link: Link) {
        self.lock().link = link;
    }

    /// `false`: it is not connected, and whoever connects next does all again.
    fn tell(&self, message: &Value) -> bool {
        match &self.lock().link {
            Link::Connected(to) => to.send(message.to_string()).is_ok(),
            _ => false,
        }
    }

    async fn ask(&self, key: &str, message: Value) -> Option<FromAccount> {
        let (answer, answered) = oneshot::channel();
        {
            let mut inner = self.lock();
            // An answer is for the first one with its key, so nobody who gave up may be before this one.
            inner.asked.retain(|(_, answer)| !answer.is_closed());
            inner.asked.push((key.to_owned(), answer));
        }
        if !self.tell(&message) {
            return None;
        }
        timeout(PATIENCE, answered).await.ok()?.ok()
    }

    /// The Worker in the account is from before the threads of tasks: what somebody writes there waits here.
    pub fn has_no_threads(&self) -> bool {
        self.lock()
            .worker
            .is_some_and(|version| version < HAS_THREADS)
    }

    fn answers(&self, answer: FromAccount) {
        let mut inner = self.lock();
        let mut asked = inner.asked.iter();
        if let Some(at) = asked.position(|(key, _)| Some(&**key) == answer.key()) {
            let _ = inner.asked.remove(at).1.send(answer);
        }
    }

    /// The computer with this name in the settings here, or else this host name.
    pub fn computer(&self, core: &Core, name: &str) -> Option<MachineId> {
        let others = core.look(|model| model.computers.clone());
        let is_named =
            |one: &&state::Computer| (core.others.name)(&one.machine).as_deref() == Some(name);
        let named = others.iter().find(is_named);
        let found = named.or_else(|| others.iter().find(|one| one.host == name))?;
        Some(found.machine.clone())
    }

    /// The ID for a project that is not local, or why there can be none.
    pub fn new_id(&self) -> Result<String, Refusal> {
        if self.lock().account.is_none() {
            let why = "this computer is not connected to your Cloudflare account yet: run 'kea cloud login', or make \
                       the project local";
            return refuse(Reason::InvalidParams, why);
        }
        file::random().or_else(|e| refuse(Reason::System, e.to_string()))
    }
}

/// Writes it down first, so that a crash cannot forget what was agreed on.
async fn save(core: &Core, account: Account) -> Result<(), String> {
    let bytes = serde_json::to_vec(&account).map_err(|e| e.to_string())?;
    let folder = core.starter.folder.clone();
    let saved = spawn_blocking(move || file::swap(&folder, NAME, &bytes)).await;
    saved
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("cannot write {NAME}: {e}"))?;
    core.cloud.lock().account = Some(account);
    Ok(())
}

/// For one more computer, and what the account keeps of it.
pub fn secret() -> io::Result<(String, String)> {
    let secret = file::random()? + &file::random()?;
    let hash = format!("{:x}", Sha256::digest(&secret));
    Ok((secret, hash))
}

/// Stays connected for as long as the server runs.
pub async fn run(core: Arc<Core>) {
    tokio::spawn(files::keep_all(core.clone()));
    let mut pause = AGAIN.0;
    loop {
        let account = core.cloud.lock().account.clone();
        let Some(account) = account else {
            core.cloud.joined.notified().await;
            continue;
        };
        core.cloud.says(Link::Connecting);
        match timeout(PATIENCE, connect(&account)).await {
            Ok(Ok(socket)) => {
                let since = Instant::now();
                let why = talk(&core, socket).await;
                // One that ends at once each time must not come back at once each time.
                if since.elapsed() > AGAIN.1 {
                    pause = AGAIN.0;
                }
                // Somebody joined, so it goes on with the new login at once.
                if matches!(core.cloud.lock().link, Link::Connecting) {
                    core.cloud.lock().asked.clear();
                    pause = AGAIN.0;
                    continue;
                }
                core.cloud.says(Link::Away(why));
            }
            Ok(Err(link)) => core.cloud.says(link),
            Err(_) => core.cloud.says(Link::Away("it does not answer".to_owned())),
        }
        core.cloud.lock().asked.clear();
        tokio::select! {
            () = core.cloud.joined.notified() => pause = AGAIN.0,
            () = sleep(pause) => pause = (pause * 2).min(AGAIN.1),
        }
    }
}

async fn connect(account: &Account) -> Result<Socket, Link> {
    let away = |e: Error| Link::Away(e.to_string());
    let mut request = account
        .address
        .as_str()
        .into_client_request()
        .map_err(away)?;
    let secret = HeaderValue::from_str(&format!("Bearer {}", account.secret));
    let secret = secret.map_err(|e| Link::Away(e.to_string()))?;
    request.headers_mut().insert("Authorization", secret);
    match connect_async(request).await {
        Ok((socket, _)) => Ok(socket),
        Err(Error::Http(answer)) if answer.status() == 404 => Err(Link::Refused),
        Err(e) => Err(away(e)),
    }
}

/// Gives why it ended.
async fn talk(core: &Arc<Core>, mut socket: Socket) -> String {
    let (to, mut out) = mpsc::unbounded_channel();
    core.cloud.says(Link::Connected(to));
    core.cloud.lock().mailed.clear();
    core.cloud.lock().has_skipped = false;
    let mut revisions = core.revisions();
    let mut works = core.messages.changes();
    // What is sent before that could be old already.
    let mut is_synced = false;
    let mut shared = BTreeSet::new();
    let mut list: Option<Vec<Listed>> = None;
    let mut ping = interval(PING);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    loop {
        let (mut is_news, mut has_work, mut again) = (false, false, false);
        tokio::select! {
            message = socket.next() => {
                heard = Instant::now();
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(_))) | None => return "it closed the connection".to_owned(),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return e.to_string(),
                };
                // Such as `pong`, or a word of a newer Worker.
                let Ok(message) = serde_json::from_str::<FromAccount>(&text) else {
                    continue;
                };
                match message {
                    FromAccount::Projects { version, all, account, computers } => {
                        if list.is_none() && let Err(why) = work::hello(core, account).await {
                            return why;
                        }
                        if let Err(why) = work::learn_computers(core, &computers).await {
                            return why;
                        }
                        if let Err(why) = learn_computers(core, computers) {
                            return why;
                        }
                        core.cloud.lock().worker = Some(version);
                        learn_heads(&core.cloud, &all);
                        list = Some(all);
                        is_news = true;
                    }
                    FromAccount::Task(row) => {
                        if let Err(why) = work::take(core, row).await {
                            return why;
                        }
                        // Whoever writes sends the entry first.
                        if is_synced && let Err(why) = work::tell_unsure(core).await {
                            return why;
                        }
                        continue;
                    }
                    FromAccount::Entry(entry) => {
                        if let Err(why) = work::take_entry(core, entry).await {
                            return why;
                        }
                        continue;
                    }
                    FromAccount::Mail { seq, body } => {
                        if let Err(why) = work::receive(core, seq, body).await {
                            return why;
                        }
                        continue;
                    }
                    FromAccount::Mailed { id } => {
                        if let Err(why) = work::is_mailed(core, id).await {
                            return why;
                        }
                        continue;
                    }
                    FromAccount::Synced {} => {
                        if let Err(why) = work::tell_unsure(core).await {
                            return why;
                        }
                        (is_synced, has_work, again) = (true, true, true);
                    }
                    answer => {
                        core.cloud.answers(answer);
                        continue;
                    }
                }
            }
            () = core.cloud.joined.notified() => {
                // The account keeps this connection open, also after an update of the Worker.
                core.cloud.says(Link::Connecting);
                return "somebody joined".to_owned();
            }
            Some(text) = out.recv() => {
                if let Err(e) = socket.send(Message::text(text)).await {
                    return e.to_string();
                }
                continue;
            }
            Ok(()) = revisions.changed() => {}
            Ok(()) = works.changed() => has_work = true,
            _ = ping.tick() => {
                if heard.elapsed() > PING * 2 {
                    return "it does not answer".to_owned();
                }
                if let Err(e) = socket.send(Message::text("ping")).await {
                    return e.to_string();
                }
                continue;
            }
        }
        if let Some(list) = &mut list
            && let Err(why) = agree(core, list, is_news).await
        {
            return why;
        }
        let now: BTreeSet<_> = core.look(|model| {
            let all = model.projects.iter();
            all.filter_map(|p| p.place.id().map(str::to_owned))
                .collect()
        });
        has_work |= now != shared;
        shared = now;
        if is_synced && has_work {
            let known = list.iter().flatten().map(|one| one.id.clone()).collect();
            if let Err(why) = work::send(core, known, again).await {
                return why;
            }
        }
    }
}

/// The other computers of the account now. One that left it goes for good.
fn learn_computers(core: &Arc<Core>, all: Vec<Computer>) -> Result<(), String> {
    let others = all.into_iter().filter(|one| one.machine != core.machine);
    let left = core.act(|draft| {
        let old = std::mem::take(&mut draft.model.computers);
        let before = |machine: &MachineId| old.iter().find(|one| one.machine == *machine)?.seen;
        // It can have been there before one of the two joined.
        let is_there = |machine: &MachineId| core.far.is_from(machine).then(far::now);
        let new = others.map(|Computer { machine, host }| state::Computer {
            seen: before(&machine).or_else(|| is_there(&machine)),
            machine,
            host,
        });
        let new: Vec<_> = new.collect();
        let is_gone = |one: &state::Computer| new.iter().all(|new| new.machine != one.machine);
        let gone = old.iter().filter(|one| is_gone(one));
        let gone: Vec<_> = gone.map(|one| one.machine.clone()).collect();
        draft.model.computers = new;
        Ok(gone)
    });
    let left = left.map_err(|refusal| refusal.why)?;
    core.far.forget(&left);
    Ok(())
}

fn learn_heads(cloud: &Cloud, all: &[Listed]) {
    let mut inner = cloud.lock();
    let heads = all.iter().map(|one| (one.id.clone(), one.head.clone()));
    let old = std::mem::replace(&mut inner.heads, heads.collect());
    for (id, keeper) in &inner.keepers {
        if old.get(id) != inner.heads.get(id) || keeper.waits.is_some() {
            keeper.wake.notify_one();
        }
    }
}

/// Makes the projects here and the list there the same. `is_news`: the list just came from the account. Else it has
/// what was told to the account too, and only what the account says counts as agreed on.
async fn agree(core: &Arc<Core>, list: &mut Vec<Listed>, is_news: bool) -> Result<(), String> {
    let Some(mut account) = core.cloud.lock().account.clone() else {
        return Ok(());
    };
    let before = account.known.clone();
    let mine: BTreeMap<String, (ProjectId, String)> = core.look(|model| {
        let mine = model.projects.iter().filter_map(|project| {
            let id = project.place.id()?.to_owned();
            Some((id, (project.id, project.name.clone())))
        });
        mine.collect()
    });
    let mut kept = Vec::new();
    for mut one in list.drain(..) {
        let last = account.known.get(&one.id);
        let said = one.name.clone();
        match mine.get(&one.id) {
            None if last.is_some() => {
                core.cloud.tell(&json!({ "t": "take", "id": one.id }));
                continue;
            }
            None => arrive(core, &one).await?,
            Some((_, name)) if *name == one.name => {}
            Some((_, name)) if last.is_some_and(|last| last != name) => {
                core.cloud
                    .tell(&json!({ "t": "rename", "id": one.id, "name": name }));
                one.name = name.clone();
            }
            Some((id, _)) => {
                let done = core.act(|draft| {
                    let name = draft.model.free_name(&one.name);
                    draft.model.project(&ProjectRef::Id(*id))?.name = name;
                    Ok(())
                });
                done.map_err(|refusal| refusal.why)?;
            }
        }
        if is_news {
            account.known.insert(one.id.clone(), said);
        }
        kept.push(one);
    }
    *list = kept;
    for (id, (project, name)) in mine {
        if list.iter().any(|one| one.id == id) {
            continue;
        }
        if account.known.contains_key(&id) {
            leave(core, project)?;
            continue;
        }
        let origin = origin(&core.machine, project);
        core.cloud
            .tell(&json!({ "t": "add", "id": id, "name": name, "origin": origin }));
        list.push(Listed {
            id,
            name,
            head: None,
            origin: Some(origin),
        });
    }
    let made = core.look(|model| {
        let named = |one: &Listed| {
            let mut all = model.projects.iter();
            let project = all.find(|project| project.place.id() == Some(&one.id))?;
            Some(Named {
                whose: Whose::Account {
                    id: one.id.clone(),
                    made: one.origin.clone(),
                },
                ..Named::of(&model.projects, project, &core.machine)
            })
        };
        list.iter().filter_map(named).collect()
    });
    // Only the account knows where a project was made.
    conversations::name(core, made, true).await;
    if is_news {
        let is_there = |id: &String| list.iter().any(|one| one.id == *id);
        account.known.retain(|id, _| is_there(id));
    }
    if account.known != before {
        // A project that is agreed on and not here counts as removed here. So it must be on the disk first.
        if !core.settled().await {
            return Err("the state cannot be written to the disk".to_owned());
        }
        // Somebody can have joined another account meanwhile.
        if core.cloud.lock().account.as_ref().map(|a| &a.secret) == Some(&account.secret) {
            save(core, account).await?;
        }
    }
    Ok(())
}

fn origin(machine: &MachineId, project: ProjectId) -> String {
    format!("{}:{}", String::from(machine.clone()), project.0)
}

/// A project that another computer made. What it started here before is in a place for guests. That place becomes the
/// project, so its panes, programs, and tasks go on as they are.
async fn arrive(core: &Arc<Core>, one: &Listed) -> Result<(), String> {
    let place = (core.others.place)()?;
    let name = one.name.clone();
    let made = spawn_blocking(move || notes::folder(&place, &name)).await;
    let made = made
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let new = core.act(|draft| {
        let guests = draft.model.projects.iter().find(|project| {
            let Owner::Guest { guest_of } = &project.owner else {
                return false;
            };
            let of = &guest_of.project;
            of.cloud.as_ref() == Some(&one.id)
                || one.origin == Some(origin(&guest_of.machine, of.id))
        });
        let guests = guests.map(|project| (project.id, project.name == one.name));
        let name = match guests {
            Some((_, true)) => one.name.clone(),
            _ => draft.model.free_name(&one.name),
        };
        let id = match guests {
            Some((id, _)) => id,
            None => draft.model.new_project(name.clone(), Vec::new()),
        };
        let project = draft.model.project(&ProjectRef::Id(id))?;
        (project.name, project.owner) = (name, Owner::Here {});
        project.notes_folder = Some(Text::from(made.clone().into_os_string()));
        project.place = Place::Cloud { id: one.id.clone() };
        Ok(())
    });
    new.map_err(|refusal| {
        notes::unmake(&made);
        refusal.why
    })
}

/// Another computer took the project out. One that is in use here stays, only here.
fn leave(core: &Arc<Core>, id: ProjectId) -> Result<(), String> {
    let left = core.act(|draft| {
        let project = draft.model.project(&ProjectRef::Id(id))?;
        project.place = Place::Local;
        let is_empty = project.tabs.is_empty() && project.hidden.is_empty();
        let model = &mut draft.model;
        let mut tasks = model.tasks.iter();
        let mut workers = model.workers.iter();
        if is_empty
            && !tasks.any(|task| task.project == id && !tasks::is_done(task))
            && !workers.any(|worker| worker.project == Some(id) && worker.has_others())
        {
            model.projects.retain(|project| project.id != id);
        }
        Ok(())
    });
    left.map_err(|refusal| refusal.why)
}

enum Connection {
    None,
    Connecting,
    Connected,
    Refused,
    Away,
}

choices! {
    Connection {
        None = "none", Connecting = "connecting", Connected = "connected", Refused = "refused", Away = "away",
    }
}

fields! {
    struct Nothing {}

    struct ProjectLocal {
        /// The project
        project: ProjectRef,
        /// It is not local any more: it goes to your Cloudflare account, and so to all your computers
        off: Option<bool>,
    }

    struct Join {
        /// What `kea cloud invite` gave on another computer
        code: String,
    }

    struct Invited {
        /// The command for the other computer. It lets that one in for good, so give it to nobody else
        command: String,
    }

    struct Shown {
        /// How this computer is connected to your Cloudflare account. `refused`: the account does not know this computer
        connection: Connection,
        /// Why it is not connected
        why: Option<String>,
        /// The Worker in your account is older than this Kea, and what to do about it
        update: Option<String>,
        /// Each project whose files here are not yet the same as in the account, with the reason
        waits: Vec<String>,
    }
}

pub fn add(all: &mut Registry) {
    all.add_work(
        "project.local",
        "Make a project local: only on this computer. It leaves your Cloudflare account and your other computers, but \
         stays on one while it is in use there. All folders, and the repository in your account, stay. With `--off`, \
         it goes to your account, and so to all your computers",
        project_local,
    );
    all.add_work(
        "cloud.join",
        "Connect this computer to your Cloudflare account, with a code from another one",
        join,
    );
    all.add_wait(
        "cloud.invite",
        "Print the command that connects another computer of yours to your Cloudflare account",
        invite,
    );
    all.add_wait(
        "cloud.show",
        "Show how this computer is connected to your Cloudflare account, and which projects wait for something",
        show,
    );
}

async fn project_local(core: Arc<Core>, args: ProjectLocal) -> Result<Answer<Nothing>, Refusal> {
    let (is_guest, is_local) = core.look(|model| {
        let project = &model.projects[model.position(&args.project)?];
        Ok::<_, Refusal>((project.owner != Owner::Here {}, project.place.is_local()))
    })?;
    if is_guest {
        let why = "this is a place for a project of another machine. Do it on that one";
        return refuse(Reason::InvalidParams, why);
    }
    let place = match args.off {
        Some(true) if !is_local => return Ok(Nothing {}.into()),
        Some(true) => {
            let id = core.cloud.new_id()?;
            crate::commands::notes_of(&core, &args.project).await?;
            Place::Cloud { id }
        }
        Some(false) | None => Place::Local,
    };
    core.act(|draft| {
        draft.model.project(&args.project)?.place = place;
        Ok(())
    })?;
    Ok(Nothing {}.into())
}

async fn join(core: Arc<Core>, args: Join) -> Result<Answer<Shown>, Refusal> {
    let read = args.code.trim().rsplit_once('/');
    let is_secret = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let is_address = |a: &str| a.starts_with("wss://") || a.starts_with("ws://127.0.0.1:");
    let Some((address, secret)) = read.filter(|(a, s)| is_address(a) && is_secret(s)) else {
        let why = "this is no code of 'kea cloud invite'";
        return refuse(Reason::InvalidParams, why);
    };
    let before = core.cloud.lock().account.clone();
    // The same account again, such as after a second login, still knows what was agreed on.
    let same = before.filter(|before| before.address == address);
    let account = Account {
        address: address.to_owned(),
        secret: secret.to_owned(),
        known: same.map(|before| before.known).unwrap_or_default(),
    };
    let saved = save(&core, account).await;
    saved.or_else(|why| refuse(Reason::System, why))?;
    core.cloud.says(Link::Connecting);
    core.cloud.joined.notify_one();
    let begin = Instant::now();
    loop {
        let longest = match core.cloud.lock().link {
            Link::Connecting => PATIENCE,
            Link::Refused => SPREADS,
            _ => break,
        };
        if begin.elapsed() >= longest {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    Ok(shown(&core).into())
}

async fn invite(core: Arc<Core>, _: Nothing) -> Result<Answer<Invited>, Refusal> {
    let account = core.cloud.lock().account.clone();
    let Some(account) = account else {
        let why = "this computer is not connected to your Cloudflare account. Log in with 'kea cloud login'";
        return refuse(Reason::InvalidParams, why);
    };
    let (secret, hash) = secret().or_else(|e| refuse(Reason::System, e.to_string()))?;
    let asked = core
        .cloud
        .ask(&hash, json!({ "t": "join", "hash": hash }))
        .await;
    if asked.is_none() {
        let why = "your Cloudflare account does not answer now. See 'kea cloud show'";
        return refuse(Reason::NoAnswer, why);
    }
    let command = format!("kea cloud join {}/{secret}", account.address);
    Ok(Invited { command }.into())
}

async fn show(core: Arc<Core>, _: Nothing) -> Result<Answer<Shown>, Refusal> {
    Ok(shown(&core).into())
}

fn shown(core: &Core) -> Shown {
    let names: BTreeMap<String, String> = core.look(|model| {
        let all = model.projects.iter();
        all.filter_map(|p| Some((p.place.id()?.to_owned(), p.name.clone())))
            .collect()
    });
    let inner = core.cloud.lock();
    let (connection, why) = match &inner.link {
        Link::None => (Connection::None, None),
        Link::Connecting => (Connection::Connecting, None),
        Link::Connected(_) => (Connection::Connected, None),
        Link::Refused => (Connection::Refused, None),
        Link::Away(why) => (Connection::Away, Some(why.clone())),
    };
    let waits = inner.keepers.iter().filter_map(|(id, keeper)| {
        let (name, why) = (names.get(id)?, keeper.waits.as_ref()?);
        Some(format!("{name}: {why}"))
    });
    let is_old = inner.worker.is_some_and(|version| version < VERSION);
    let update =
        "the Worker in your account is older than this Kea. Update it with 'kea cloud login'";
    Shown {
        connection,
        why,
        update: is_old.then(|| update.to_owned()),
        waits: waits.collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_answer_goes_to_who_still_waits() {
        let cloud = Cloud::default();
        let (to, _out) = mpsc::unbounded_channel();
        cloud.says(Link::Connected(to));
        // Its answer was lost, and it gave up.
        assert!(
            timeout(Duration::ZERO, cloud.ask("a", json!({})))
                .await
                .is_err()
        );
        let answer = FromAccount::Joined {
            hash: "a".to_owned(),
        };
        let (got, ()) = tokio::join!(cloud.ask("a", json!({})), async { cloud.answers(answer) });
        assert!(got.is_some());
    }
}
