//! The state, and the one way to change it.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use kea_protocol::client::{Called, Changed, Command, Event, Kind, Look, PaneName, Turn};
use kea_protocol::hello::MachineId;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    PaneId, Position, Project, ProjectId, State, TabId, WorkerId, with_worker,
};
use kea_protocol::text::Text;
use kea_protocol::worker::{Exit, ProgramId};
use kea_term::Colors;
use serde_json::Value;
use tokio::sync::{Semaphore, broadcast, watch};

use crate::Begun;
use crate::Others;
use crate::archive::Archives;
use crate::claude::Claude;
use crate::cloud::Cloud;
use crate::commands;
use crate::conversations::{Reads, Saves};
use crate::editor::{self, Editor};
use crate::engine::{Engine, Terminal};
use crate::file::{self, Loaded, MAX_STATE, Saver};
use crate::guests::Guests;
use crate::link::{self, Link, Origin};
use crate::login::Login;
use crate::mark;
use crate::messages::Messages;
use crate::model::{HIGHEST, Model, Refusal, refuse};
use crate::notify::{self, Notifications};
use crate::pick;
use crate::plugin::{self, Plugins};
use crate::registry::{Answer, Handler, Object, Registry};
use crate::removal::Removals;
use crate::resume::Resumes;
use crate::start::Starter;
use crate::streams::Streams;
use crate::watch::Watches;

/// What a command works on: a copy of the state, which becomes the state when it is done.
pub struct Draft {
    pub model: Model,
    pub machine: MachineId,
    /// The home folder of the server.
    pub home: Text,
}

/// The life of the server.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    Serving,
    /// Somebody wants it to stop.
    Stopping,
    /// Nobody can connect any more. What still waits gets its last answer.
    Closed,
}

pub struct Core {
    pub machine: MachineId,
    pub starter: Starter,
    pub begun: Begun,
    pub login: Arc<Login>,
    pub messages: Messages,
    pub watches: Watches,
    pub resumes: Resumes,
    pub conversations: Reads,
    pub saves: Saves,
    /// The screens of all terminals.
    pub engine: Engine,
    /// What the clients get of them.
    pub streams: Streams,
    /// How many clients there were.
    pub clients: AtomicU64,
    /// The client whose look the programs have. `None`: it is gone, and its look stays until another one says its own.
    look_of: Mutex<Option<u64>>,
    /// The client, and what a command wants of its window.
    tells: broadcast::Sender<(u64, Event)>,
    turns: broadcast::Sender<Turn>,
    /// Whether that look is a light one. `None`: no window said it yet.
    is_light: watch::Sender<Option<bool>>,
    /// How many windows are open. Only they show a question.
    pub windows: AtomicUsize,
    /// The places for open pickers.
    pub picks: Arc<Semaphore>,
    /// Whoever gets parsers for the finer colours holds it.
    pub colours: tokio::sync::Mutex<()>,
    /// Whether somebody was told what a logout does to the programs.
    pub told_lingering: AtomicBool,
    /// Each end of a program. A pane that somebody ends goes with it, so the state has no place for
    /// this.
    ends: broadcast::Sender<(Terminal, Exit)>,
    phase: watch::Sender<Phase>,
    registry: Registry,
    pub plugins: Plugins,
    pub home: PathBuf,
    /// The file with the variables of the person.
    pub settings: PathBuf,
    pub others: Others,
    pub far: crate::far::Far,
    pub cloud: Cloud,
    pub archives: Archives,
    pub guests: Guests,
    pub removals: Removals,
    claude: OnceLock<Claude>,
    run: String,
    /// Never held over an `.await`.
    current: Mutex<Current>,
    revision: watch::Sender<u64>,
    saver: Saver<Vec<u8>>,
    pub notifications: Saver<Arc<Notifications>>,
}

struct Current {
    revision: u64,
    model: Model,
    /// The revision that changed each project last.
    changed: BTreeMap<ProjectId, u64>,
    /// The revision that changed the notifications last.
    notified: u64,
    /// The revision that changed the tasks last, as clients see them.
    tasks_changed: u64,
    /// The last revision that the disk gets. Later ones changed only what is not saved.
    to_save: u64,
    /// One for each worker of the model.
    links: BTreeMap<WorkerId, Link>,
    /// One for each Neovim that runs.
    editors: BTreeMap<(WorkerId, ProgramId), editor::Kept>,
    /// What the next one goes on with, for each Neovim that restarts.
    left: BTreeMap<ProgramId, editor::Left>,
}

/// How long a command can take.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    NoTime,
    /// It waits for a worker, so others must not wait for it.
    Long,
    /// It waits for something that can never come, and changes nothing. So it ends when nobody
    /// waits for it any more.
    AnyTime,
}

/// What a command did to the state.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// Nothing that is on the disk.
    Nothing,
    Changed,
}

/// How large the state may be.
enum Limit {
    /// For what somebody asks for.
    Most,
    /// For what is already so. The largest state has room for it.
    None,
}

impl Core {
    pub fn new(
        loaded: Loaded,
        starter: Starter,
        login: Login,
        (settings, others): (PathBuf, Others),
        messages: Messages,
    ) -> io::Result<Core> {
        let cloud = Cloud::load(&starter.folder)?;
        let Loaded {
            revision,
            saved,
            mut model,
        } = loaded;
        let folder = &starter.folder;
        let saver = Saver::start(folder, file::NAME, saved, |bytes: &Vec<u8>| {
            Cow::from(bytes)
        })?;
        model.tasks = Arc::new(messages.tasks());
        crate::tasks::hand_over_from_gone(&mut model.tasks, &model.projects);
        model.notifications = Arc::new(notify::load(folder));
        let notified = model.notifications.revision;
        let notifications = Saver::start(folder, notify::NAME, notified, notify::encode)?;
        if saved < revision {
            saver.save(revision, file::encode(revision, &model));
        }
        Ok(Core {
            saver,
            notifications,
            machine: starter.machine.clone(),
            registry: commands::all(),
            plugins: Plugins::default(),
            begun: login.begun,
            home: login.home.clone(),
            settings,
            others,
            far: Default::default(),
            cloud,
            archives: Archives::default(),
            guests: Guests::default(),
            removals: Removals::default(),
            claude: OnceLock::new(),
            messages,
            watches: Watches::default(),
            conversations: Reads::default(),
            saves: Saves::new(&starter.folder),
            resumes: Resumes::load(&starter.folder)?,
            login: Arc::new(login),
            engine: Engine::start(mark::open(&starter.folder)?)?,
            streams: Streams::default(),
            clients: AtomicU64::new(0),
            look_of: Mutex::new(None),
            tells: broadcast::Sender::new(16),
            turns: broadcast::Sender::new(256),
            is_light: watch::Sender::new(None),
            windows: AtomicUsize::new(0),
            colours: tokio::sync::Mutex::new(()),
            picks: Arc::new(Semaphore::new(pick::MOST_OPEN)),
            starter,
            told_lingering: AtomicBool::new(false),
            ends: broadcast::Sender::new(256),
            phase: watch::Sender::new(Phase::Serving),
            run: file::random()?,
            revision: watch::Sender::new(revision),
            current: Mutex::new(Current {
                revision,
                changed: model.projects.iter().map(|p| (p.id, revision)).collect(),
                tasks_changed: revision,
                model,
                notified: revision,
                to_save: revision,
                links: BTreeMap::new(),
                editors: BTreeMap::new(),
                left: BTreeMap::new(),
            }),
        })
    }

    /// A panic in a command leaves the state as it was, because the command had a copy.
    fn current(&self) -> MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn position(&self, revision: u64) -> Position {
        Position {
            run: self.run.clone(),
            revision,
        }
    }

    pub fn commands(&self) -> Vec<Command> {
        [self.registry.list(), self.plugins.commands()].concat()
    }

    pub fn describe(&self, command: &str) -> Result<Command, Refusal> {
        let own = self.registry.describe(command).cloned();
        own.or_else(|no| self.plugins.describe(command).ok_or(no))
    }

    /// How long a command can take.
    pub fn takes(&self, command: &str) -> Takes {
        match self.registry.handler(command) {
            Ok(Handler::Work(_)) => Takes::Long,
            Ok(Handler::Wait(_)) => Takes::AnyTime,
            Err(_) if self.plugins.describe(command).is_some() => Takes::AnyTime,
            Ok(Handler::Change(_)) | Err(_) => Takes::NoTime,
        }
    }

    /// A name becomes the number of its pane here, once: so a command has the same pane to its end, also when
    /// somebody renames it meanwhile.
    pub fn numbered(&self, pane: PaneName) -> Result<PaneName, Refusal> {
        let PaneName::Text(text) = &pane else {
            return Ok(pane);
        };
        let (name, from) = match with_worker(text) {
            Some((name, worker)) => (name, Some(worker)),
            None => (&text[..], None),
        };
        // What is in `KEA_PANE`.
        if name.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(pane);
        }
        (self.look(|model| model.named(name, from.as_ref()))).map(PaneName::Id)
    }

    fn with_numbers(&self, command: &str, mut args: Object) -> Result<Object, Refusal> {
        for field in &self.describe(command)?.args {
            if field.kind == Kind::Pane
                && let Some(value) = args.get_mut(&field.name)
                && let Value::String(text) = value
                && let PaneName::Id(PaneId(id)) = self.numbered(PaneName::Text(text.clone()))?
            {
                *value = id.into();
            }
        }
        Ok(args)
    }

    /// Runs a command, and waits until its change is on disk or cannot be written. One that changed
    /// nothing waits for nothing. Do not drop it halfway when the command is slow.
    pub async fn call(self: &Arc<Self>, command: &str, args: Object) -> Result<Called, Refusal> {
        let args = self.with_numbers(command, args)?;
        let handler = match self.registry.handler(command) {
            Ok(handler) => handler,
            Err(no) => {
                let own = self.plugins.describe(command).ok_or(no)?;
                &Handler::Wait(Box::new(move |core, args| {
                    let own = own.clone();
                    Ok(Box::pin(async move {
                        let from = plugin::caller(&core);
                        plugin::can_call(&core, &own, from)?;
                        core.plugins.call(own, args, from).await
                    }))
                }))
            }
        };
        let (revision, effect, Answer { result, notices }) = match handler {
            Handler::Change(run) => {
                let (revision, effect, result) = self.change(|draft| run(draft, args))?;
                (revision, effect, Answer::from(result))
            }
            Handler::Wait(run) => {
                let answer = tokio::select! {
                    biased;
                    answer = run(self.clone(), args)? => answer?,
                    () = self.reaches(Phase::Closed) => {
                        return refuse(Reason::Stopped, "the server was stopped");
                    }
                };
                (0, Effect::Nothing, answer)
            }
            Handler::Work(run) => {
                let answer = tokio::select! {
                    // First, for the command that stops the server.
                    biased;
                    answer = run(self.clone(), args)? => answer?,
                    () = self.reaches(Phase::Closed) => {
                        let why = "the server was stopped before this was done. If it had begun, \
                                   such as the end of a pane, it goes on when a server runs again";
                        return refuse(Reason::Stopped, why);
                    }
                };
                (self.current().to_save, Effect::Changed, answer)
            }
        };
        let saved = match effect {
            Effect::Changed => self.tried(revision).await,
            // The last write that ended, whoever it was for.
            Effect::Nothing => {
                let progress = self.saver.progress.borrow();
                progress.saved >= progress.tried
            }
        };
        let revision = revision.max(self.current().revision);
        Ok(Called {
            revision,
            saved,
            result,
            notices,
        })
    }

    pub fn enter(&self, phase: Phase) {
        self.phase.send_if_modified(|now| {
            let is_later = phase > *now;
            *now = phase.max(*now);
            is_later
        });
    }

    pub fn is_stopping(&self) -> bool {
        *self.phase.borrow() >= Phase::Stopping
    }

    /// Waits until the server is there, or further.
    pub async fn reaches(&self, phase: Phase) {
        // The sender is in `self`.
        let _ = self.phase.subscribe().wait_for(|now| *now >= phase).await;
    }

    /// Waits until a revision is on disk or cannot be written, and says which.
    pub async fn tried(&self, revision: u64) -> bool {
        self.saver.tried(revision).await
    }

    /// The same for everything until now, also for how the programs go on: the next server needs both.
    pub async fn settled(&self) -> bool {
        let revision = self.current().to_save;
        self.resumes.settled().await;
        self.tried(revision).await
    }

    /// Changes the state as somebody asks, or refuses it and changes nothing.
    pub fn act<R>(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Draft) -> Result<R, Refusal>,
    ) -> Result<R, Refusal> {
        self.change(change).map(|(_, _, result)| result)
    }

    fn change<R>(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Draft) -> Result<R, Refusal>,
    ) -> Result<(u64, Effect, R), Refusal> {
        self.change_within(Limit::Most, change)
    }

    /// Takes over what a worker says. `None` only when the server has no revisions left.
    pub fn learn<R>(self: &Arc<Self>, change: impl FnOnce(&mut Model) -> R) -> Option<R> {
        let change = |draft: &mut Draft| Ok(change(&mut draft.model));
        let changed = self.change_within(Limit::None, change);
        changed.ok().map(|(_, _, result)| result)
    }

    /// The only place that changes the state.
    fn change_within<R>(
        self: &Arc<Self>,
        limit: Limit,
        change: impl FnOnce(&mut Draft) -> Result<R, Refusal>,
    ) -> Result<(u64, Effect, R), Refusal> {
        let mut current = self.current();
        let mut draft = Draft {
            model: current.model.clone(),
            machine: self.machine.clone(),
            home: self.home.clone().into_os_string().into(),
        };
        let result = change(&mut draft)?;
        let mut model = draft.model;
        let same_projects = model.projects == current.model.projects;
        let same_sidebar = model.order == current.model.order
            && model.top == current.model.top
            && model.bottom == current.model.bottom
            && model.folded == current.model.folded;
        let same_computers = model.computers == current.model.computers;
        // A number is used only once, also after a new start.
        let is_saved = same_projects
            && same_sidebar
            && same_computers
            && model.next_id == current.model.next_id
            && model.person.is_saved_as(&current.model.person);
        // What waited for a pane that is gone waits for another one now, or what waits in a project stops or goes on.
        let mut wakes = false;
        if !same_projects {
            model.forget_statuses();
            model.forget_panes();
            model.forget_orchestrators();
            let before = model.tasks.clone();
            crate::tasks::hand_over_from_gone(&mut model.tasks, &model.projects);
            let stages = |model: &Model| {
                let all = model.projects.iter();
                all.map(|one| (one.id, one.stage)).collect::<Vec<_>>()
            };
            wakes = !Arc::ptr_eq(&before, &model.tasks) || stages(&model) != stages(&current.model);
            model.forget_questions();
            model.forget_words();
        }
        let list = &model.notifications;
        let same_notifications = list.revision == current.model.notifications.revision;
        if same_projects
            && same_notifications
            && same_sidebar
            && same_computers
            && model.workers == current.model.workers
            && model.statuses == current.model.statuses
            && model.linked == current.model.linked
            && model.person == current.model.person
            && model.questions == current.model.questions
            && model.tasks == current.model.tasks
            && model.footer == current.model.footer
            && model.views == current.model.views
        {
            return Ok((current.revision, Effect::Nothing, result));
        }
        model.check()?;
        if current.revision >= HIGHEST {
            return refuse(Reason::NoRoom, "the server has no new revisions left");
        }
        let revision = current.revision + 1;
        if !is_saved {
            let mut bytes = file::encode(revision, &model);
            if bytes.len() > MAX_STATE {
                // They are only hints, and hiding a pane must not be refused for one.
                model.forget_places();
                bytes = file::encode(revision, &model);
            }
            if matches!(limit, Limit::Most) && bytes.len() > MAX_STATE {
                return refuse(Reason::NoRoom, "the server has too many projects and panes");
            }
            // Under the lock, so that an older state never takes the place of a newer one.
            self.saver.save(revision, bytes);
            current.to_save = revision;
        }
        if !same_notifications {
            let list = model.notifications.clone();
            self.notifications.save(list.revision, list);
            current.notified = revision;
        }
        let changed = (model.projects.iter())
            .map(|new| {
                let old = current.model.projects.iter().find(|old| old.id == new.id);
                let same = old.is_some_and(|old| old == new);
                let before = current.changed.get(&new.id).filter(|_| same);
                (new.id, before.copied().unwrap_or(revision))
            })
            .collect();
        current.changed = changed;
        // A project and what the agents say tell which tasks have no agent.
        let same_tasks = same_projects
            && model.statuses == current.model.statuses
            && model.tasks == current.model.tasks;
        if !same_tasks && model.shown_tasks() != current.model.shown_tasks() {
            current.tasks_changed = revision;
        }
        current.revision = revision;
        current.model = model;
        if wakes {
            self.messages.wake();
        }
        self.link_workers(&mut current, revision);
        self.link_editors(&mut current);
        self.revision.send_replace(revision);
        let effect = match same_projects && same_sidebar {
            true => Effect::Nothing,
            false => Effect::Changed,
        };
        Ok((revision, effect, result))
    }

    /// Gives each new worker of the model a link, which starts it, and drops the links of those
    /// that are gone.
    fn link_workers(self: &Arc<Self>, current: &mut Current, revision: u64) {
        let Current { model, links, .. } = current;
        links.retain(|id, _| model.workers.iter().any(|worker| worker.id == *id));
        for worker in &model.workers {
            if let Some(project) = worker.project
                && !links.contains_key(&worker.id)
            {
                let origin = Origin::New(project, revision);
                let link = link::connect(self.clone(), worker.id.clone(), origin);
                links.insert(worker.id.clone(), link);
            }
        }
    }

    /// The same for each Neovim that runs. It finds one that ran before this server.
    fn link_editors(self: &Arc<Self>, current: &mut Current) {
        let running = current.model.neovims();
        let left = &current.left;
        current.editors.retain(|id, kept| {
            let runs = running.contains(id);
            if !runs && !left.contains_key(&id.1) {
                kept.editor.takes_no_more();
            }
            runs
        });
        for (worker, program) in running {
            (current.editors.entry((worker.clone(), program))).or_insert_with(|| {
                let left = current.left.remove(&program).unwrap_or_default();
                editor::connect(self.clone(), worker, program, left)
            });
        }
    }

    /// Keeps it for the Neovim that starts in place of this one.
    pub fn leaves(&self, program: ProgramId, left: editor::Left) {
        self.current().left.insert(program, left);
    }

    /// No other one starts after all.
    pub fn leaves_nothing(&self, program: ProgramId) {
        let mut current = self.current();
        let is_there = current.editors.keys().any(|(_, known)| *known == program);
        if let Some(left) = current.left.remove(&program)
            && !is_there
        {
            left.takes_no_more();
        }
    }

    pub fn editor(&self, worker: &WorkerId, program: ProgramId) -> Option<Editor> {
        let current = self.current();
        let kept = current.editors.get(&(worker.clone(), program));
        kept.map(|kept| kept.editor.clone())
    }

    /// Every Neovim that runs.
    pub fn editors(&self) -> Vec<Editor> {
        let current = self.current();
        let kept = current.editors.values();
        kept.map(|kept| kept.editor.clone()).collect()
    }

    /// A client says how it looks. That counts unless the programs have the look of another one.
    pub fn says_look(&self, client: u64, look: &Look) {
        let mut of = self.look_of.lock().unwrap_or_else(PoisonError::into_inner);
        if of.is_none_or(|of| of == client) {
            *of = Some(client);
            self.wear(look);
        }
    }

    /// Somebody types there, so its look counts from now on. It is asked at each key, and mostly nothing is new.
    pub fn types_with_look(&self, client: u64, look: &Look) {
        let mut of = self.look_of.lock().unwrap_or_else(PoisonError::into_inner);
        if *of != Some(client) {
            *of = Some(client);
            self.wear(look);
        }
    }

    /// The window where the person typed last goes to this tab.
    pub fn shows_tab(&self, tab: TabId) {
        self.tell_window(Event::Shows { tab });
    }

    /// Without a page, it goes back from the one that it shows.
    pub fn shows_page(&self, page: Option<String>, account: Option<String>) {
        self.tell_window(Event::Page { page, account });
    }

    /// For the window where the person typed last. Without a window, nothing happens.
    pub fn tell_window(&self, event: Event) {
        let of = *(self.look_of.lock()).unwrap_or_else(PoisonError::into_inner);
        if let Some(client) = of {
            // An error: no client is there.
            let _ = self.tells.send((client, event));
        }
    }

    pub fn told_windows(&self) -> broadcast::Receiver<(u64, Event)> {
        self.tells.subscribe()
    }

    pub fn forgets_look(&self, client: u64) {
        let mut of = self.look_of.lock().unwrap_or_else(PoisonError::into_inner);
        of.take_if(|of| *of == client);
    }

    fn wear(&self, look: &Look) {
        self.engine.look(kea_term::Look {
            colors: Colors::new(look.text, look.background, &look.palette),
            cursor: look.cursor,
            is_light: look.light,
        });
        self.is_light.send_if_modified(|is_light| {
            let before = is_light.replace(look.light);
            before != *is_light
        });
    }

    pub fn is_light(&self) -> watch::Receiver<Option<bool>> {
        self.is_light.subscribe()
    }

    /// The person has the keys in an editor pane. It is asked at each key, and mostly nothing is new.
    pub fn person_types_in(self: &Arc<Self>, pane: PaneId) {
        if !self.look(|model| model.person.is_in(pane)) {
            self.learn(|model| model.person.goes_to(pane));
        }
    }

    /// Once, at the start.
    pub fn start_claude(self: &Arc<Self>, wanted: Result<bool, String>) {
        self.claude.get_or_init(|| Claude::start(self, wanted));
    }

    pub fn claude(&self) -> &Claude {
        self.claude.get().unwrap_or(&Claude::Off)
    }

    /// The person types into a terminal. The same as [`Core::person_types_in`], for the agents.
    pub fn person_talks_to(self: &Arc<Self>, (worker, program): &Terminal) {
        if let Some(pane) = self.look(|model| model.newly_talks_to(worker, *program)) {
            self.learn(|model| model.person.talks_to(pane));
        }
    }

    /// Looks for the workers that run. It waits for none of them. Once, at the start.
    pub fn find_workers(self: &Arc<Self>) -> io::Result<()> {
        let folders = self.starter.folders()?;
        {
            let mut current = self.current();
            let mut model = current.model.clone();
            model.look_for(folders);
            for worker in &model.workers {
                let link = link::connect(self.clone(), worker.id.clone(), Origin::Found);
                current.links.insert(worker.id.clone(), link);
            }
            // No client saw anything yet, so this is still the first revision. It is made from
            // the saved one at each start, so it need not be saved.
            current.model = model;
            self.link_editors(&mut current);
        }
        Ok(())
    }

    pub fn tell_end(&self, terminal: Terminal, exit: Exit) {
        // Mostly nobody waits.
        let _ = self.ends.send((terminal, exit));
    }

    /// Those that come from now on.
    pub fn ends(&self) -> broadcast::Receiver<(Terminal, Exit)> {
        self.ends.subscribe()
    }

    pub fn tell_turn(&self, turn: Turn) {
        // Mostly nobody waits.
        let _ = self.turns.send(turn);
    }

    /// Those that end from now on.
    pub fn turns(&self) -> broadcast::Receiver<Turn> {
        self.turns.subscribe()
    }

    pub fn link(&self, worker: &WorkerId) -> Option<Link> {
        self.current().links.get(worker).cloned()
    }

    /// Reads the state, for something that changes nothing.
    pub fn look<R>(&self, look: impl FnOnce(&Model) -> R) -> R {
        look(&self.current().model)
    }

    /// Waits until the state is so.
    pub async fn until(&self, mut so: impl FnMut(&Model) -> bool) {
        let mut revisions = self.revisions();
        loop {
            revisions.borrow_and_update();
            if self.look(&mut so) {
                return;
            }
            // The sender is in `self`.
            let _ = revisions.changed().await;
        }
    }

    pub fn state(&self) -> State {
        let current = self.current();
        State {
            machine: self.machine.clone(),
            position: self.position(current.revision),
            projects: copy(&current.model.projects),
            order: current.model.order.clone(),
            top: current.model.top.clone(),
            bottom: current.model.bottom.clone(),
            folded: current.model.folded.clone(),
            workers: current.model.workers.clone(),
            statuses: current.model.shown_statuses(),
            seen: current.model.seen(),
            questions: current.model.open_questions(),
            notifications: current.model.notifications.list.clone(),
            tasks: current.model.shown_tasks(),
            footer: current.model.footer.clone(),
            views: current.model.views.clone(),
            computers: current.model.computers.clone(),
        }
    }

    /// Wakes up with each new revision.
    pub fn revisions(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    /// The same as [`Core::since`], with only what [`Project::is_shown_to`] this other computer.
    pub fn since_for_account(&self, after: Option<&Position>, to: Option<&MachineId>) -> Changed {
        let current = self.current();
        let mut changed = self.changed(&current, after);
        let model = &current.model;
        let own = || model.projects.iter().filter(|one| one.is_shown_to(to));
        let ids: HashSet<_> = own().map(|project| project.id).collect();
        let has = |project: Option<ProjectId>| project.is_some_and(|id| ids.contains(&id));
        let has_pane = |pane: PaneId| {
            let project = model.project_with(pane).ok();
            has(project.map(|at| model.projects[at].id))
        };
        // One that is local from now on takes its tasks along, and one that is not any more brings them.
        if !changed.changed.is_empty() {
            changed.tasks = Some(model.shown_tasks());
            changed.notifications = Some(model.notifications.list.clone());
        }
        changed.projects.retain(|id| ids.contains(id));
        changed.changed.retain(|project| project.is_shown_to(to));
        let keys: HashSet<_> = own().map(|project| project.key(&self.machine)).collect();
        changed.order.retain(|key| keys.contains(key));
        changed.top.retain(|key| keys.contains(key));
        changed.bottom.retain(|key| keys.contains(key));
        changed.folded.retain(|key| keys.contains(key));
        changed.workers.retain(|worker| has(worker.project));
        changed.statuses.retain(|status| has_pane(status.pane));
        changed.seen = changed.seen.filter(|seen| has_pane(seen.pane));
        changed.questions.retain(|question| has_pane(question.pane));
        if let Some(notifications) = &mut changed.notifications {
            notifications.retain(|one| has(one.project));
        }
        if let Some(tasks) = &mut changed.tasks {
            tasks.retain(|task| has(Some(task.project)));
            tasks.iter_mut().for_each(|task| task.hide_local(to));
        }
        changed.footer.retain(|word| has(word.project));
        // A window of another machine shows only the page of an account, and that belongs to no project.
        (changed.views).retain(|view| view.page.is_some() && !view.accounts.is_empty());
        changed.views.iter_mut().for_each(|view| view.off.clear());
        changed
    }

    /// What a client needs that saw `after` last. Everything, when it saw nothing of this run.
    pub fn since(&self, after: Option<&Position>) -> Changed {
        self.changed(&self.current(), after)
    }

    fn changed(&self, current: &Current, after: Option<&Position>) -> Changed {
        let after = after.filter(|p| p.run == self.run && p.revision <= current.revision);
        let is_new = |project: &&Arc<Project>| match after {
            None => true,
            Some(after) => current.changed.get(&project.id) > Some(&after.revision),
        };
        let projects = &current.model.projects;
        Changed {
            position: self.position(current.revision),
            projects: projects.iter().map(|project| project.id).collect(),
            order: current.model.order.clone(),
            top: current.model.top.clone(),
            bottom: current.model.bottom.clone(),
            folded: current.model.folded.clone(),
            changed: copy(projects.iter().filter(is_new)),
            workers: current.model.workers.clone(),
            statuses: current.model.shown_statuses(),
            seen: current.model.seen().map(Box::new),
            questions: current.model.open_questions(),
            notifications: (after.is_none_or(|after| current.notified > after.revision))
                .then(|| current.model.notifications.list.clone()),
            tasks: after
                .is_none_or(|after| current.tasks_changed > after.revision)
                .then(|| current.model.shown_tasks()),
            footer: current.model.footer.clone(),
            views: current.model.views.clone(),
            computers: current.model.computers.clone(),
        }
    }
}

fn copy<'a>(projects: impl IntoIterator<Item = &'a Arc<Project>>) -> Vec<Project> {
    projects.into_iter().map(|p| (**p).clone()).collect()
}
