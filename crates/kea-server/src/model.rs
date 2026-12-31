//! The projects with their tabs and panes, and the rules for them.
//!
//! A command changes a copy. [`Model::check`] then says if the copy may become the state, and it
//! also checks what was on disk. So a rule is in one place, and a refused command changes nothing.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kea_protocol::frame::MAX_JSON;
use kea_protocol::hello::MachineId;
use kea_protocol::rpc::{Cause, Reason};
use kea_protocol::state::{
    After, Agent, AgentRole, Axis, Computer, Content, Context, Direction, Editor, FooterWord,
    Guest, HiddenPane, Label, Layout, Life, Owner, Pane, PaneId, PaneStatus, Part, PluginView,
    Project, ProjectId, ProjectKey, Reported, ScreenState, Section, Seen, Stage, Status, Tab,
    TabId, Task, Terminal, View, Was, Who, Window, Worker, WorkerId, WorkerState,
};
use kea_protocol::text::Text;
use kea_protocol::worker::{Exit, Kind, Listed, Program, ProgramId, ProgramState};

use crate::deaths::{self, Event, Takes};
use crate::editor::At;
use crate::file;
use crate::hears::Hears;
use crate::messages;
use crate::notify::Notifications;
use crate::person::{self, Person};
use crate::questions;
use crate::registry::folded;
use crate::tasks;

/// What the tab of an orchestrator is called, and the orchestrator itself without a name.
pub const LEAD: &str = "Orchestrator";

/// The whole of a split.
const WHOLE: u16 = 10_000;
/// The smallest part that a split or a resize makes: 1 percent.
const SMALLEST: u16 = 100;
/// The most splits inside each other. JSON readers have a limit too: 128 levels for `serde_json`,
/// and a split takes four.
const DEEPEST: usize = 16;
/// The most panes in one tab. Not the most parts of a split: closing a pane can join two splits,
/// and a close is never refused.
const MOST_PANES: usize = 256;
const LONGEST_NAME: usize = 200;
/// The system takes no longer one on Linux, and a shorter one on macOS.
const LONGEST_PATH: usize = 4096;

/// The highest number for an ID or a revision: above it, not every language can read them. No use
/// of Kea gets there, only a state file that somebody changed.
pub const HIGHEST: u64 = 1 << 53;

/// The highest ID that a worker is believed. A real one was given by a server, so it is far below.
/// Half of all numbers are left, whatever a broken worker says.
const HIGHEST_LISTED: u64 = HIGHEST / 2;

/// The most room for the programs of one worker that no pane has, and for those of all workers, as
/// JSON. With the largest state, they fit in one message.
const OTHERS_OF_ONE: usize = MAX_JSON / 16;
const OTHERS_OF_ALL: usize = MAX_JSON / 4;

type Terminals = Vec<(PaneId, Terminal)>;

/// Why a command is not done.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub reason: Reason,
    pub cause: Option<Cause>,
    pub why: String,
}

impl Refusal {
    pub fn new(reason: Reason, why: impl Into<String>) -> Refusal {
        Refusal {
            reason,
            cause: None,
            why: why.into(),
        }
    }
}

pub fn refuse<T>(reason: Reason, why: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal::new(reason, why))
}

/// What a new pane will have.
#[derive(Clone)]
pub enum Runs {
    Program {
        command: Text,
        interactive: bool,
        after: After,
    },
    /// The view of this plugin.
    View(String),
}

/// Which project a command means.
pub enum ProjectRef {
    Id(ProjectId),
    Name(String),
}

/// On which side of another project.
#[derive(Clone, Copy)]
pub enum Side {
    Before,
    After,
}

/// Where a project goes in the sidebar.
#[derive(Clone, Copy)]
pub enum NewPlace<T> {
    /// To the top of the list, or below the others that are fixed there. One that is fixed there already stays where it is.
    Into(Section),
    /// Into the section that the other one is in.
    Beside(Side, T),
}

/// Which pane a command means.
pub enum PaneRef {
    Id(PaneId),
    /// What a program has in `KEA_PANE`: its own pane. The worker says which Kea it is from: after
    /// the state was lost, another pane can have the same number.
    Own(PaneId, WorkerId),
}

fn axis_of(direction: Direction) -> Axis {
    match direction {
        Direction::Right | Direction::Left => Axis::Row,
        Direction::Up | Direction::Down => Axis::Column,
    }
}

/// The two in the order of the split, when `new` is on that side of `old`.
fn in_order<T>(direction: Direction, old: T, new: T) -> [T; 2] {
    match direction {
        Direction::Right | Direction::Down => [old, new],
        Direction::Left | Direction::Up => [new, old],
    }
}

/// A part of a split, in the unit of [`Part::share`].
#[derive(Clone, Copy)]
pub struct Percent(pub u16);

/// Another pane of the same tab.
#[derive(Clone, Copy)]
pub enum Toward {
    Left,
    Right,
    Up,
    Down,
    /// In the order of the layout. After the last one comes the first.
    Next,
    Previous,
    First,
    Last,
    /// The one that had the keys before.
    Before,
}

/// How a pane changes its size.
#[derive(Clone, Copy)]
pub enum Sizing {
    /// It grows on this side.
    Right,
    Left,
    Up,
    Down,
    /// On the side that has a border.
    Taller,
    Shorter,
    Wider,
    Narrower,
}

/// Where a pane is: the place of its project, and its place in there.
enum Place {
    Tab(usize, usize),
    Hidden(usize, usize),
}

impl Place {
    fn project(&self) -> usize {
        match self {
            Place::Tab(at, _) | Place::Hidden(at, _) => *at,
        }
    }
}

/// A Neovim, as its panes have it.
pub struct Neovim {
    pub state: Life,
    pub worker: Option<WorkerId>,
    /// At least one.
    pub panes: Vec<(PaneId, Editor)>,
}

/// See `agent.model` and `agent.context`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Linked {
    pub model: Option<String>,
    pub context: Option<Context>,
}

/// Cheap to copy, because only the projects that change are copied whole.
#[derive(Clone)]
pub struct Model {
    /// Above every ID that was ever used.
    pub next_id: u64,
    pub projects: Vec<Arc<Project>>,
    /// As the person sees the projects of all machines: see [`kea_protocol::state::State::order`].
    pub order: Vec<ProjectKey>,
    /// Those that are fixed to the top of the sidebar.
    pub top: Vec<ProjectKey>,
    /// Those at the bottom of it. A key is in one of the three at most.
    pub bottom: Vec<ProjectKey>,
    /// Those that are folded at the top and in the list.
    pub folded: Vec<ProjectKey>,
    /// What is known of each worker now. It is never saved.
    pub workers: Vec<Worker>,
    /// What programs say that they do. It is never saved: the next server reads it again from what
    /// the workers kept.
    pub statuses: Vec<PaneStatus>,
    /// What the link of the agent in a pane says of it. It goes with the status, and is never saved: the link
    /// says it again. It can be here before the first status of its program.
    pub linked: BTreeMap<PaneId, Linked>,
    pub person: Person,
    /// The pane that had the keys of a tab before the one that has them now. It is never saved.
    pub before: BTreeMap<TabId, PaneId>,
    /// Those that wait for the person, and the last ones that they answered.
    pub questions: Vec<questions::Asked>,
    /// For the person. They have a file of their own.
    pub notifications: Arc<Notifications>,
    /// Without their long texts. `work.json` has them whole, and `tasks.rs` changes both.
    pub tasks: Arc<Vec<Task>>,
    /// What plugins say in the footer. It is never saved: they say it again.
    pub footer: Vec<FooterWord>,
    /// What plugins can show in a pane. It is never saved.
    pub views: Vec<PluginView>,
    /// The other computers of the account, as it last said, also while it cannot be reached.
    pub computers: Vec<Computer>,
    /// The local projects of this machine that somebody removed. Another machine that was away then can still have
    /// something of them: see `guests`.
    pub removed: Vec<ProjectId>,
}

impl Model {
    /// This other computer of the account was there now.
    pub fn saw(&mut self, machine: &MachineId, now: u64) {
        let mut all = self.computers.iter_mut();
        if let Some(one) = all.find(|one| one.machine == *machine) {
            one.seen = Some(now);
        }
    }

    pub fn id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn position(&self, wanted: &ProjectRef) -> Result<usize, Refusal> {
        let is = |project: &Arc<Project>| match wanted {
            ProjectRef::Id(id) => project.id == *id,
            ProjectRef::Name(name) => project.name == *name,
        };
        match self.projects.iter().position(is) {
            Some(at) => Ok(at),
            None => refuse(Reason::NoSuchProject, "there is no such project"),
        }
    }

    pub fn project(&mut self, wanted: &ProjectRef) -> Result<&mut Project, Refusal> {
        let at = self.position(wanted)?;
        Ok(Arc::make_mut(&mut self.projects[at]))
    }

    pub fn new_project(&mut self, name: String, folders: Vec<Text>) -> ProjectId {
        let id = ProjectId(self.id());
        self.free(&name);
        self.projects.push(Arc::new(Project {
            id,
            name,
            folders,
            tabs: Vec::new(),
            hidden: Vec::new(),
            comments: Vec::new(),
            worker: None,
            notes_folder: None,
            orchestrator: None,
            remote_control: None,
            stage: Stage::Active,
            owner: Owner::Here {},
            place: Default::default(),
        }));
        id
    }

    /// Refuses what somebody wants to begin or to change in a project that is put away.
    pub fn is_active(&self, project: ProjectId) -> Result<(), Refusal> {
        let mut all = self.projects.iter();
        match all.find(|one| one.id == project) {
            Some(project) if !project.stage.is_active() => {
                refuse(Reason::Archived, archived(project))
            }
            _ => Ok(()),
        }
    }

    /// See [`Stage::is_away`].
    pub fn is_away(&self, project: ProjectId) -> bool {
        let mut all = self.projects.iter();
        all.any(|one| one.id == project && one.stage.is_away())
    }

    /// Whether something of it is open or runs.
    pub fn is_in_use(&self, project: &Project) -> bool {
        let mut workers = self.workers.iter();
        !project.tabs.is_empty()
            || !project.hidden.is_empty()
            || workers.any(|worker| worker.project == Some(project.id) && worker.has_others())
    }

    /// Puts a project away, or goes on with one that somebody removes. While something of it runs, it is only on its way:
    /// see `archive`.
    pub fn put_away(&mut self, project: &ProjectRef) -> Result<Stage, Refusal> {
        let at = self.position(project)?;
        let project = &self.projects[at];
        let stage = match (project.stage.goes(), self.is_in_use(project)) {
            (false, true) => Stage::Archiving,
            (false, false) => Stage::Archived,
            (true, true) => Stage::Removing,
            (true, false) => Stage::Removed,
        };
        Arc::make_mut(&mut self.projects[at]).stage = stage;
        Ok(stage)
    }

    /// From now on, all of this project goes for good. `archive` ends what runs in it, and `removal` does the rest.
    pub fn removes(&mut self, project: &ProjectRef) -> Result<(), Refusal> {
        let project = self.project(project)?;
        if !project.stage.goes() {
            project.stage = Stage::Removing;
        }
        Ok(())
    }

    /// The key of one here, or a key as it is. Only the order knows whether there is such a project.
    fn key(&self, wanted: &ProjectRef, machine: &MachineId) -> Result<ProjectKey, Refusal> {
        match (self.position(wanted), wanted) {
            (Ok(at), _) => Ok(self.projects[at].key(machine)),
            (Err(_), ProjectRef::Name(key)) => Ok(ProjectKey::from(key.clone())),
            (Err(refusal), ProjectRef::Id(_)) => Err(refusal),
        }
    }

    /// Gives a project another place in the sidebar. `among`: the keys as the person sees them, with those of other
    /// machines, which this one does not know.
    pub fn move_project(
        &mut self,
        (project, to): (&ProjectRef, NewPlace<&ProjectRef>),
        among: Vec<ProjectKey>,
        machine: &MachineId,
    ) -> Result<(), Refusal> {
        let project = self.key(project, machine)?;
        let to = match to {
            NewPlace::Into(section) => NewPlace::Into(section),
            NewPlace::Beside(side, other) => NewPlace::Beside(side, self.key(other, machine)?),
        };
        // Those without a place get the one that the person sees now, so that only one project moves.
        let own = self
            .projects
            .iter()
            .filter(|one| one.owner == Owner::Here {});
        let own: Vec<_> = own.map(|one| one.key(machine)).collect();
        for key in among.into_iter().chain(own) {
            if !self.has_place(&key) {
                self.order.push(key);
            }
        }
        let is_known = match &to {
            NewPlace::Into(_) => true,
            NewPlace::Beside(_, other) => self.has_place(other),
        };
        if !is_known || !self.has_place(&project) {
            return refuse(Reason::NoSuchProject, "there is no such project");
        }
        let stays = match &to {
            NewPlace::Into(Section::List) => false,
            NewPlace::Into(section) => self.place(&project).0 == *section,
            NewPlace::Beside(_, other) => *other == project,
        };
        if stays {
            return Ok(());
        }
        self.forget_place(&project);
        let (section, at) = match to {
            NewPlace::Into(Section::List) => (Section::List, 0),
            NewPlace::Into(section) => (section, self.keys_in(section).len()),
            NewPlace::Beside(side, other) => {
                let (section, at) = self.place(&other);
                match side {
                    Side::Before => (section, at),
                    Side::After => (section, at + 1),
                }
            }
        };
        self.keys_in(section).insert(at, project);
        Ok(())
    }

    /// Where the sidebar has it.
    pub fn place(&self, project: &ProjectKey) -> (Section, usize) {
        project.place([&self.top, &self.order, &self.bottom])
    }

    fn keys_in(&mut self, section: Section) -> &mut Vec<ProjectKey> {
        match section {
            Section::Top => &mut self.top,
            Section::List => &mut self.order,
            Section::Bottom => &mut self.bottom,
        }
    }

    /// Takes a project into the account of the person, or out of it. Its key is another one then, and it stays where
    /// it is in the sidebar. The result is the ID that it had in the account before.
    pub fn keep_in(
        &mut self,
        project: &ProjectRef,
        place: kea_protocol::state::Place,
        machine: &MachineId,
    ) -> Result<Option<String>, Refusal> {
        let project = self.project(project)?;
        let old = project.key(machine);
        let before = std::mem::replace(&mut project.place, place);
        let new = project.key(machine);
        let all = self.top.iter_mut().chain(&mut self.order);
        for key in all.chain(&mut self.bottom).chain(&mut self.folded) {
            if *key == old {
                *key = new.clone();
            }
        }
        Ok(before.id().map(str::to_owned))
    }

    fn has_place(&self, key: &ProjectKey) -> bool {
        [&self.top, &self.order, &self.bottom]
            .iter()
            .any(|keys| keys.contains(key))
    }

    fn forget_place(&mut self, project: &ProjectKey) {
        self.top.retain(|key| key != project);
        self.order.retain(|key| key != project);
        self.bottom.retain(|key| key != project);
    }

    /// The project is gone, so the sidebar knows nothing of it any more.
    pub fn forget_in_sidebar(&mut self, gone: &ProjectKey) {
        self.forget_place(gone);
        self.folded.retain(|key| key != gone);
    }

    /// `among`: as for [`Model::move_project`].
    pub fn fold(
        &mut self,
        project: &ProjectRef,
        is_folded: bool,
        among: &[ProjectKey],
        machine: &MachineId,
    ) -> Result<(), Refusal> {
        let key = self.key(project, machine)?;
        let is_known = self.position(project).is_ok() || among.contains(&key);
        if !is_known && !self.has_place(&key) {
            return refuse(Reason::NoSuchProject, "there is no such project");
        }
        self.folded.retain(|one| *one != key);
        if is_folded {
            self.folded.push(key);
        }
        Ok(())
    }

    /// A place for guests that has this name gets another one: nobody chose it, and often nobody sees it.
    pub fn free(&mut self, name: &str) {
        let has = |project: &Arc<Project>| project.name == name && project.owner != Owner::Here {};
        if let Some(at) = self.projects.iter().position(has) {
            let other = self.numbered(name, |_| true);
            Arc::make_mut(&mut self.projects[at]).name = other;
        }
    }

    /// Where a pane of another machine starts something without a word of a project. For a guest of a project of this
    /// machine (`here`), that is the project itself. For any other, it is the place for its project, made when there
    /// is none. A project that is not local can be here too, and then it is that one.
    pub fn guest_place(&mut self, of: Guest, here: &MachineId) -> ProjectId {
        if of.machine == *here {
            return of.project.id;
        }
        let cloud = of.project.cloud.as_deref();
        let is_same = |project: &&Arc<Project>| cloud.is_some() && project.place.id() == cloud;
        if let Some(found) = self.projects.iter().find(is_same) {
            return found.id;
        }
        let is_theirs = |project: &&Arc<Project>| {
            matches!(&project.owner, Owner::Guest { guest_of }
                if (&guest_of.machine, guest_of.project.id) == (&of.machine, of.project.id))
        };
        if let Some(found) = self.projects.iter().find(is_theirs) {
            return found.id;
        }
        // The project of the same work can be on both machines. The window shows the name in `of`.
        let id = self.new_project(self.numbered(&of.project.name, |_| true), Vec::new());
        let new = self.projects.last_mut().expect("it was just made");
        Arc::make_mut(new).owner = Owner::Guest { guest_of: of };
        id
    }

    /// Takes away this place for guests when it has nothing left. Any other project stays.
    pub fn leave_guest_place(&mut self, id: ProjectId) {
        let is_used = |project: &Project| {
            let mut workers = self.workers.iter();
            !project.is_empty_guest_place()
                || workers.any(|worker| worker.project == Some(id) && worker.has_others())
                // They would go with it, and somebody still waits for them, or did not read the report yet.
                || (self.tasks.iter()).any(|task| task.project == id && tasks::is_wanted(task))
        };
        // One that goes for good has more to delete: see `removal`.
        let is_left =
            |project: &Arc<Project>| project.id == id && !project.stage.goes() && !is_used(project);
        if let Some(at) = self.projects.iter().position(is_left) {
            self.projects.remove(at);
        }
    }

    /// A free name for a project of this folder: that of the folder, with a number when another project has it.
    pub fn name_for(&self, folder: &Path) -> String {
        let name = folder.file_name().unwrap_or(folder.as_os_str());
        let name = name.to_string_lossy();
        let name = name.replace(char::is_control, "\u{fffd}");
        let name = match name.trim() {
            "" => "Folder",
            name => name,
        };
        let name = match name.bytes().all(|b| b.is_ascii_digit()) {
            // Only digits are an ID.
            true => format!("Folder {name}"),
            false => name.to_owned(),
        };
        // A place for guests makes room for it.
        self.numbered(&name, |project| project.owner == Owner::Here {})
    }

    /// This name, with a number when another one of these projects has it.
    /// This name, or one with a number when a project has it.
    pub fn free_name(&self, name: &str) -> String {
        self.numbered(name, |_| true)
    }

    fn numbered(&self, name: &str, counts: impl Fn(&Project) -> bool) -> String {
        // With room for the number.
        let name = &name[..name.floor_char_boundary(LONGEST_NAME - 20)];
        let is_free = |name: &String| {
            let mut projects = self.projects.iter();
            !projects.any(|project| project.name == *name && counts(project))
        };
        let numbered = (2..).map(|number| format!("{name} {number}"));
        let mut names = std::iter::once(name.to_owned()).chain(numbered);
        names.find(is_free).expect("there is always a next number")
    }

    fn new_pane(&mut self, folder: Text, runs: Option<Runs>) -> Pane {
        let id = PaneId(self.id());
        let content = self.content(runs);
        Pane {
            id,
            name: None,
            folder,
            content,
        }
    }

    fn content(&mut self, runs: Option<Runs>) -> Content {
        match runs {
            None => Content::Empty,
            Some(Runs::View(plugin)) => Content::View(View { plugin }),
            Some(Runs::Program {
                command,
                interactive,
                after,
            }) => Content::Terminal(Terminal {
                program: ProgramId(self.id()),
                command,
                interactive,
                state: Life::Starting,
                screen: ScreenState::On,
                after,
            }),
        }
    }

    /// Puts a program into a pane: an empty one, or one where `over` ended. Of two that want
    /// it, only the first one finds it so.
    pub fn fill(
        &mut self,
        id: PaneId,
        runs: Option<Runs>,
        over: Option<ProgramId>,
    ) -> Result<(), Refusal> {
        let (place, pane) = self.find(id)?;
        let is_free = match &pane.content {
            Content::Empty => over.is_none(),
            Content::Terminal(terminal) => is_over(terminal) && over == Some(terminal.program),
            Content::Editor(_) | Content::View(_) | Content::Unknown(_) => false,
        };
        if !is_free {
            let why = format!("pane {} is not empty", id.0);
            return refuse(Reason::NotEmpty, why);
        }
        self.is_active(self.projects[place.project()].id)?;
        let content = self.content(runs);
        let project = Arc::make_mut(&mut self.projects[place.project()]);
        if let Some(pane) = panes_mut(project).into_iter().find(|pane| pane.id == id) {
            pane.content = content;
        }
        Ok(())
    }

    /// The terminal of this pane, when its program ended.
    pub fn over_in(&self, id: PaneId) -> Option<(Terminal, Option<WorkerId>)> {
        let (pane, worker) = self.look(id).ok()?;
        match &pane.content {
            Content::Terminal(terminal) if is_over(terminal) => {
                Some((terminal.clone(), worker.cloned()))
            }
            _ => None,
        }
    }

    /// The panes of a worker where the shell of the user comes now.
    pub fn wait_for_shell(&self, worker: &WorkerId) -> Vec<PaneId> {
        let waits = |pane: &&Pane| {
            matches!(
                &pane.content,
                Content::Terminal(Terminal {
                    after: After::Shell,
                    state: Life::Ended(_),
                    ..
                })
            )
        };
        let all = self.project_of(worker).into_iter();
        all.flat_map(|at| self.panes_in(at).filter(waits).map(|pane| pane.id))
            .collect()
    }

    /// No shell comes into this pane, so it says how its program ended.
    pub fn no_shell(&mut self, id: PaneId) {
        if let Some(terminal) = self.terminal_mut(id)
            && is_over(terminal)
        {
            terminal.after = After::Nothing;
        }
    }

    /// No program started in the place of this one, so it is there again.
    pub fn put_back(&mut self, id: PaneId, over: &Terminal) {
        if let Some(terminal) = self.terminal_mut(id) {
            *terminal = over.clone();
        }
    }

    /// Another program has the pane now, and something that this one started still runs. So it gets a hidden pane,
    /// where a person finds it and can end it. The pane of before can be closed by now.
    pub fn hide_left(
        &mut self,
        project: ProjectId,
        folder: Text,
        over: Terminal,
    ) -> Result<(), Refusal> {
        let at = self.position(&ProjectRef::Id(project))?;
        // A new list of the worker can have brought it back already.
        if self
            .terminals(at)
            .iter()
            .any(|(_, id, _)| *id == over.program)
        {
            return Ok(());
        }
        let mut pane = self.new_pane(folder, None);
        pane.content = Content::Terminal(over);
        let hidden = &mut Arc::make_mut(&mut self.projects[at]).hidden;
        hidden.push(HiddenPane { pane, was: None });
        Ok(())
    }

    /// The program of this pane did not start, so the pane is empty again. One that somebody closed
    /// meanwhile is hidden, and goes: nobody wants it back with nothing in it.
    pub fn empty(&mut self, id: PaneId) -> Result<(), Refusal> {
        match self.find(id)?.0 {
            Place::Hidden(..) => self.remove(id),
            Place::Tab(at, tab_at) => {
                let layout = &mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at].layout;
                if let Some(pane) = pane_mut(layout, id) {
                    pane.content = Content::Empty;
                }
                Ok(())
            }
        }
    }

    pub fn new_tab(
        &mut self,
        project: &ProjectRef,
        name: Option<String>,
        folder: Text,
        runs: Option<Runs>,
    ) -> Result<(TabId, PaneId), Refusal> {
        let at = self.position(project)?;
        self.is_active(self.projects[at].id)?;
        let id = TabId(self.id());
        let pane = self.new_pane(folder, runs);
        let pane_id = pane.id;
        let tab = Tab {
            id,
            name,
            layout: Layout::Pane(pane),
            focus: Some(pane_id),
        };
        Arc::make_mut(&mut self.projects[at]).tabs.push(tab);
        Ok((id, pane_id))
    }

    fn find(&self, id: PaneId) -> Result<(Place, &Pane), Refusal> {
        for (at, project) in self.projects.iter().enumerate() {
            for (tab_at, tab) in project.tabs.iter().enumerate() {
                if let Some(pane) = panes(&tab.layout).into_iter().find(|p| p.id == id) {
                    return Ok((Place::Tab(at, tab_at), pane));
                }
            }
            if let Some(hidden_at) = project.hidden.iter().position(|p| p.pane.id == id) {
                let pane = &project.hidden[hidden_at].pane;
                return Ok((Place::Hidden(at, hidden_at), pane));
            }
        }
        refuse(Reason::NoSuchPane, "there is no such pane")
    }

    /// A pane that a tab shows, and the places of its project and of its tab.
    fn find_shown(&self, id: PaneId) -> Result<(usize, usize, &Pane), Refusal> {
        match self.find(id)? {
            (Place::Tab(at, tab_at), pane) => Ok((at, tab_at, pane)),
            (Place::Hidden(..), _) => refuse(Reason::Hidden, format!("pane {} is hidden", id.0)),
        }
    }

    pub fn project_of_tab(&self, id: TabId) -> Option<usize> {
        self.find_tab(id).ok().map(|(at, _)| at)
    }

    /// The places of the tab's project and of the tab.
    fn find_tab(&self, id: TabId) -> Result<(usize, usize), Refusal> {
        for (at, project) in self.projects.iter().enumerate() {
            if let Some(tab_at) = project.tabs.iter().position(|tab| tab.id == id) {
                return Ok((at, tab_at));
            }
        }
        refuse(Reason::NoSuchTab, "there is no such tab")
    }

    pub fn tab(&mut self, id: TabId) -> Result<&mut Tab, Refusal> {
        let (at, tab_at) = self.find_tab(id)?;
        Ok(&mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at])
    }

    /// `folder`: the one of the pane that is split when `None`.
    pub fn split(
        &mut self,
        pane: PaneId,
        direction: Direction,
        folder: Option<Text>,
        runs: Option<Runs>,
    ) -> Result<PaneId, Refusal> {
        let (at, tab_at, old) = self.find_shown(pane)?;
        self.is_active(self.projects[at].id)?;
        let folder = folder.unwrap_or_else(|| old.folder.clone());
        let new = self.new_pane(folder, runs);
        let id = new.id;
        let layout = &mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at].layout;
        split(layout, pane, direction, new)?;
        Ok(id)
    }

    /// The pane there, or the pane itself at the edge. `count`: so many steps, or which one from the first.
    pub fn toward(&self, pane: PaneId, to: Toward, count: usize) -> Result<PaneId, Refusal> {
        let (at, tab_at, _) = self.find_shown(pane)?;
        let tab = &self.projects[at].tabs[tab_at];
        let mut places = Vec::new();
        place_all(&tab.layout, [0.0, 0.0, 1.0, 1.0], &mut places);
        let ids: Vec<_> = places.iter().map(|(id, _)| *id).collect();
        let here = ids.iter().position(|id| *id == pane).unwrap_or(0);
        let steps = count % ids.len();
        let on_side = |side| {
            let steps = 0..count.min(ids.len());
            steps.fold(pane, |from, _| {
                neighbour(&places, from, side).unwrap_or(from)
            })
        };
        Ok(match to {
            Toward::Left => on_side(Direction::Left),
            Toward::Right => on_side(Direction::Right),
            Toward::Up => on_side(Direction::Up),
            Toward::Down => on_side(Direction::Down),
            Toward::Next => ids[(here + steps) % ids.len()],
            Toward::Previous => ids[(here + ids.len() - steps) % ids.len()],
            Toward::First => ids[count.saturating_sub(1).min(ids.len() - 1)],
            Toward::Last => ids[ids.len() - 1],
            Toward::Before => {
                let before = self.before.get(&tab.id).copied();
                before.filter(|id| ids.contains(id)).unwrap_or(pane)
            }
        })
    }

    /// Two panes of one tab change places.
    pub fn swap(&mut self, one: PaneId, other: PaneId) -> Result<(), Refusal> {
        let (at, tab_at, first) = self.find_shown(one)?;
        let (first, second) = (first.clone(), self.find_shown(other)?.2.clone());
        let layout = &mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at].layout;
        for pane in all_mut(layout) {
            if pane.id == one {
                *pane = second.clone();
            } else if pane.id == other {
                *pane = first.clone();
            }
        }
        Ok(())
    }

    /// Moves a pane to the edge of its tab, over all of it.
    pub fn move_to(&mut self, id: PaneId, edge: Direction) -> Result<(), Refusal> {
        let (at, tab_at, pane) = self.find_shown(id)?;
        let pane = pane.clone();
        let layout = self.projects[at].tabs[tab_at].layout.clone();
        let Some(rest) = without(layout, id) else {
            return Ok(());
        };
        let axis = axis_of(edge);
        let beside = match &rest {
            Layout::Split { axis: own, parts } if *own == axis => parts.len(),
            _ => 1,
        };
        let share = (WHOLE / (beside as u16 + 1)).max(SMALLEST);
        let part = |share, layout| Part { share, layout };
        let rest = part(WHOLE - share, rest);
        let parts = in_order(edge, rest, part(share, Layout::Pane(pane)));
        let layout = &mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at].layout;
        *layout = flat(axis, parts.into());
        Ok(())
    }

    /// Gives the panes of the tab the same space, as far as its splits let them.
    pub fn even(&mut self, pane: PaneId) -> Result<(), Refusal> {
        let (at, tab_at, _) = self.find_shown(pane)?;
        even(&mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at].layout);
        Ok(())
    }

    /// The tab that shows a pane, and its place in the tabs of its project.
    pub fn tab_of(&self, pane: PaneId) -> Result<(&Project, usize), Refusal> {
        let (at, tab_at, _) = self.find_shown(pane)?;
        Ok((&self.projects[at], tab_at))
    }

    /// The pane that has the keys in the tab of this one.
    pub fn has_keys(&self, beside: PaneId) -> Option<PaneId> {
        let (project, at) = self.tab_of(beside).ok()?;
        let tab = &project.tabs[at];
        tab.focus.or_else(|| Some(panes(&tab.layout).first()?.id))
    }

    /// The panes of a tab.
    pub fn panes_of(&self, tab: TabId) -> Result<Vec<PaneId>, Refusal> {
        let (at, tab_at) = self.find_tab(tab)?;
        let panes = panes(&self.projects[at].tabs[tab_at].layout);
        Ok(panes.into_iter().map(|pane| pane.id).collect())
    }

    /// The panes of the tab that shows this one, and none when it is hidden.
    pub fn beside(&self, pane: PaneId) -> Vec<PaneId> {
        let tabs = self.projects.iter().flat_map(|project| &project.tabs);
        let mut tabs = tabs.map(|tab| panes(&tab.layout));
        let found = tabs.find(|panes| panes.iter().any(|one| one.id == pane));
        found.map_or_else(Vec::new, |panes| {
            panes.into_iter().map(|pane| pane.id).collect()
        })
    }

    pub fn hide(&mut self, pane: PaneId) -> Result<(), Refusal> {
        self.take_out(&[(pane, Closed::Hidden)])
    }

    /// Whether its agent does nothing, asks nothing, and has done its task.
    pub fn rests(&self, pane: PaneId) -> bool {
        let statuses = self.shown_statuses();
        let mut own = statuses.iter().filter(|status| status.pane == pane);
        let rests = own.any(|own| match own.reported.status {
            Status::Done | Status::Idle | Status::Error => true,
            Status::Working | Status::Blocked { .. } => false,
        });
        rests && !self.has_open_task(pane)
    }

    pub fn has_open_task(&self, pane: PaneId) -> bool {
        let mut tasks = self.tasks.iter();
        tasks.any(|task| task.pane() == Some(pane) && !tasks::is_done(task))
    }

    /// How many panes do a task that this one gave, apart from those of `with`.
    pub fn helpers_of(&self, pane: PaneId, with: &[PaneId]) -> usize {
        let goes_on = |helper: Option<PaneId>| helper.is_none_or(|one| !with.contains(&one));
        let own = self.tasks.iter().filter(|task| {
            task.giver.pane() == Some(pane) && goes_on(task.pane()) && !tasks::is_done(task)
        });
        // A helper can have several tasks.
        let here: HashSet<_> = own.clone().filter_map(|task| task.pane()).collect();
        let there = own.filter_map(|task| task.does_there.as_ref());
        let there: HashSet<_> = there.map(|does| (&does.machine, does.pane)).collect();
        here.len() + there.len()
    }

    /// Lets panes go: all of them, or none. Gives those whose programs must be
    /// ended first. They stay until then, as [`Life::Ending`].
    pub fn close(&mut self, leaving: &[(PaneId, Closed)]) -> Result<Vec<PaneId>, Refusal> {
        let mut ending = Vec::new();
        for (id, closed) in leaving {
            match closed {
                Closed::Hidden if matches!(self.find(*id)?.0, Place::Hidden(..)) => {}
                Closed::Hidden => self.hide(*id)?,
                Closed::Ended => ending.extend(self.end(*id)?),
            }
        }
        Ok(ending)
    }

    /// Ends a pane, wherever it is. It is given back when its program must be ended first.
    pub fn end(&mut self, id: PaneId) -> Result<Option<PaneId>, Refusal> {
        let (place, pane) = self.find(id)?;
        let at = place.project();
        let state = match &pane.content {
            Content::Empty | Content::View(_) => None,
            Content::Terminal(terminal) => Some(terminal.state),
            // Neovim closed the window before, or the worker forgot the program already.
            Content::Editor(editor) => match editor.state {
                Life::Running { .. } | Life::Ended(_) => None,
                state => Some(state),
            },
            Content::Unknown(_) => return unknown_content(),
        };
        match (state, &self.projects[at].worker) {
            (None | Some(Life::Lost), _) | (_, None) => {
                self.remove(id)?;
                Ok(None)
            }
            (Some(Life::Ending), _) => Ok(Some(id)),
            (Some(_), Some(worker)) => {
                self.usable(worker)?;
                self.set(id, Life::Ending);
                Ok(Some(id))
            }
        }
    }

    /// Takes a pane away, wherever it is.
    pub fn remove(&mut self, id: PaneId) -> Result<(), Refusal> {
        let place = self.find(id)?.0;
        let project = self.projects[place.project()].id;
        match place {
            Place::Tab(..) => self.take_out(&[(id, Closed::Ended)])?,
            Place::Hidden(at, hidden_at) => {
                Arc::make_mut(&mut self.projects[at])
                    .hidden
                    .remove(hidden_at);
            }
        }
        self.leave_guest_place(project);
        Ok(())
    }

    // ---- Editors ----

    /// The Neovim of a project for this folder, when one runs or starts.
    pub fn neovim_for(&self, pane: PaneId, root: Option<&Text>) -> Result<Option<Editor>, Refusal> {
        let at = self.find(pane)?.0.project();
        let mut editors = (self.panes_in(at)).filter_map(|pane| match &pane.content {
            Content::Editor(editor) => Some(editor),
            Content::Empty | Content::Terminal(_) | Content::View(_) | Content::Unknown(_) => None,
        });
        let lives = |editor: &&Editor| match editor.state {
            Life::Starting | Life::Running { .. } => true,
            // It comes back, and opens this file too.
            Life::Restarting { .. } | Life::StartingAgain => true,
            Life::Ended(_) | Life::Ending | Life::Lost => false,
        };
        Ok(editors
            .find(|editor| editor.root.as_ref() == root && lives(editor))
            .cloned())
    }

    /// Where a file opens that needs no pane of its own, for somebody in this pane. `root`: the folder of the
    /// project that the file is in, because its Neovim is the one of that folder.
    pub fn place_for(&self, id: PaneId, root: Option<&Text>) -> Result<GoesTo, Refusal> {
        let (at, tab_at, pane) = self.find_shown(id)?;
        if pane.content == Content::Empty {
            return Ok(GoesTo::Empty);
        }
        let mut editors: Vec<_> = panes(&self.projects[at].tabs[tab_at].layout)
            .into_iter()
            .filter(|pane| {
                matches!(&pane.content, Content::Editor(editor)
                    if editor.root.as_ref() == root && matches!(editor.state, Life::Running { .. }))
            })
            .map(|pane| pane.id)
            .collect();
        // One that nobody typed in comes last.
        editors.sort_by_key(|pane| self.person.turns_since(*pane));
        Ok(editors
            .first()
            .map_or(GoesTo::NewPane, |pane| GoesTo::Editor(*pane)))
    }

    /// Gives an empty pane the folder of the file that opens in it. Somebody can have filled it meanwhile.
    pub fn still_empty(&mut self, id: PaneId, folder: Text) -> Result<PaneId, Refusal> {
        self.fill(id, None, None)?;
        let (at, tab_at, _) = self.find_shown(id)?;
        let layout = &mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at].layout;
        if let Some(pane) = pane_mut(layout, id) {
            pane.folder = folder;
        }
        Ok(id)
    }

    /// The folders of the pane's project.
    pub fn folders_of(&self, pane: PaneId) -> Result<Vec<Text>, Refusal> {
        Ok(self.projects[self.find(pane)?.0.project()].folders.clone())
    }

    pub fn folders(&self, project: &ProjectRef) -> Result<Vec<Text>, Refusal> {
        Ok(self.projects[self.position(project)?].folders.clone())
    }

    /// The files in the editor panes, the last one that somebody typed in first.
    pub fn open_files(&self) -> Vec<Text> {
        let panes = (0..self.projects.len()).flat_map(|at| self.panes_in(at));
        let shown = panes.filter_map(|pane| match &pane.content {
            Content::Editor(editor) => Some(&editor.file),
            Content::Empty | Content::Terminal(_) | Content::View(_) | Content::Unknown(_) => None,
        });
        self.person.files().chain(shown).cloned().collect()
    }

    /// Makes an empty pane an editor. `like`: the Neovim that runs already, or `None` for a new one.
    pub fn put_editor(
        &mut self,
        id: PaneId,
        like: Option<Editor>,
        (command, root): (Text, Option<Text>),
        file: Text,
        at: Option<At>,
    ) -> Result<(), Refusal> {
        let window = Window::Opening {
            line: at.map(|(line, _)| line),
            column: at.map(|(_, column)| column),
        };
        let editor = match like {
            Some(like) => Editor {
                file,
                unsaved: false,
                help: false,
                review: None,
                window,
                ..like
            },
            None => Editor {
                program: ProgramId(self.id()),
                command,
                root,
                state: Life::Starting,
                file,
                unsaved: false,
                help: false,
                review: None,
                window,
            },
        };
        let place = self.find(id)?.0;
        let project = Arc::make_mut(&mut self.projects[place.project()]);
        if let Some(pane) = panes_mut(project).into_iter().find(|pane| pane.id == id) {
            pane.content = Content::Editor(editor);
        }
        self.person.goes_to(id);
        Ok(())
    }

    /// Takes away the pane of a file that did not open. The last one of a Neovim that still runs is
    /// hidden: nobody else can reach what is in it.
    pub fn give_up(&mut self, id: PaneId) -> Result<Closed, Refusal> {
        let (place, pane) = self.find(id)?;
        let is_last = match &pane.content {
            Content::Editor(editor) => self.sharing(place.project(), editor.program) == 1,
            Content::Empty | Content::Terminal(_) | Content::View(_) | Content::Unknown(_) => false,
        };
        match is_last && self.runs_editor(id) {
            true => self.hide(id).map(|()| Closed::Hidden),
            false => self.remove(id).map(|()| Closed::Ended),
        }
    }

    /// Whether a pane has a Neovim that runs.
    pub fn runs_editor(&self, id: PaneId) -> bool {
        let runs = |pane: &Pane| matches!(&pane.content, Content::Editor(e) if matches!(e.state, Life::Running { .. }));
        self.find(id).is_ok_and(|(_, pane)| runs(pane))
    }

    /// The pane whose terminal has this process as its program.
    pub fn pane_of_process(&self, process: u32) -> Option<PaneId> {
        let is_it = |pane: &&Pane| matches!(&pane.content, Content::Terminal(t) if t.state == Life::Running { pid: process });
        let mut projects = 0..self.projects.len();
        projects.find_map(|at| self.panes_in(at).find(is_it).map(|pane| pane.id))
    }

    /// The agent in this terminal, when the person did not talk to it last.
    pub fn newly_talks_to(&self, worker: &WorkerId, program: ProgramId) -> Option<PaneId> {
        let agent = self
            .statuses
            .iter()
            .map(|status| status.pane)
            .find(|pane| {
                let found = self.look(*pane);
                found.is_ok_and(|(pane, of)| {
                    of == Some(worker)
                        && matches!(&pane.content, Content::Terminal(t) if t.program == program)
                })
            })?;
        (self.person.talked_to() != Some(agent)).then_some(agent)
    }

    /// The agent that the person means when they name none: the one that they talked to last, or the only one.
    pub fn agent_meant(&self) -> Option<PaneId> {
        let agents: Vec<_> = self
            .agents()
            .iter()
            .map(|agent| agent.status.pane)
            .collect();
        let last = self.person.talked_to().filter(|pane| agents.contains(pane));
        last.or(match agents[..] {
            [only] => Some(only),
            _ => None,
        })
    }

    /// The process of a program that no pane has.
    pub fn process_of_other(&self, worker: &WorkerId, program: ProgramId) -> Option<u32> {
        let worker = self.workers.iter().find(|known| known.id == *worker)?;
        worker.others.iter().find_map(|other| match other {
            Listed::Program(other) if other.program == program => Some(other.pid),
            _ => None,
        })
    }

    fn is_editor(&self, id: PaneId) -> bool {
        self.find(id)
            .is_ok_and(|(_, pane)| matches!(pane.content, Content::Editor(_)))
    }

    /// Refuses a hidden pane.
    pub fn is_shown(&self, id: PaneId) -> Result<(), Refusal> {
        self.find_shown(id).map(drop)
    }

    /// The panes of a Neovim, whatever worker it has. Not there: no pane has it.
    pub fn neovim(&self, program: ProgramId) -> Option<Neovim> {
        let all = (0..self.projects.len()).flat_map(|at| self.panes_in(at));
        let of_it = |pane: &Pane| match &pane.content {
            Content::Editor(editor) if editor.program == program => Some((pane.id, editor.clone())),
            _ => None,
        };
        let panes: Vec<_> = all.filter_map(of_it).collect();
        let (first, editor) = panes.first()?;
        let project = &self.projects[self.find(*first).ok()?.0.project()];
        Some(Neovim {
            state: editor.state,
            worker: project.worker.clone(),
            panes,
        })
    }

    /// Every Neovim that is in this state.
    pub fn neovims_that(&self, are: impl Fn(Life) -> bool) -> Vec<ProgramId> {
        let all = (0..self.projects.len()).flat_map(|at| self.panes_in(at));
        let programs = all.filter_map(|pane| match &pane.content {
            Content::Editor(editor) if are(editor.state) => Some(editor.program),
            _ => None,
        });
        programs.collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// A Neovim that runs is to restart, and its panes open again at these places. `process`: the one that somebody asked
    /// for these. False: it does not run any more, such as when somebody else restarts it.
    pub fn restarts(
        &mut self,
        program: ProgramId,
        process: u32,
        places: &BTreeMap<PaneId, At>,
    ) -> bool {
        let Some(Neovim {
            state: Life::Running { pid },
            panes,
            ..
        }) = self.neovim(program)
        else {
            return false;
        };
        if pid != process {
            return false;
        }
        for (id, _) in &panes {
            self.change_editor(*id, |editor| {
                let at = places.get(id);
                if editor.window == Window::Open {
                    editor.window = Window::Opening {
                        line: at.map(|(line, _)| *line),
                        column: at.map(|(_, column)| *column),
                    };
                }
            });
        }
        self.set(panes[0].0, Life::Restarting { pid });
        true
    }

    /// The restart did not work: the old one stays, or no new one started.
    pub fn restarts_not(&mut self, program: ProgramId) {
        match self.neovim(program) {
            Some(Neovim {
                state: Life::Restarting { pid },
                panes,
                ..
            }) => {
                self.set(panes[0].0, Life::Running { pid });
            }
            Some(Neovim {
                state: Life::StartingAgain,
                panes,
                ..
            }) => {
                self.set(panes[0].0, Life::Lost);
            }
            _ => {}
        }
    }

    /// Every Neovim that runs.
    pub fn neovims(&self) -> BTreeSet<(WorkerId, ProgramId)> {
        let mut found = BTreeSet::new();
        for (at, project) in self.projects.iter().enumerate() {
            let Some(worker) = &project.worker else {
                continue;
            };
            for pane in self.panes_in(at) {
                // One that is to restart must first say what it has.
                if let Content::Editor(editor) = &pane.content
                    && let Life::Running { .. } | Life::Restarting { .. } = editor.state
                {
                    found.insert((worker.clone(), editor.program));
                }
            }
        }
        found
    }

    /// The Neovim that runs for the deepest folder around a file.
    pub fn neovim_around(&self, file: &Path) -> Option<(WorkerId, ProgramId)> {
        let folder = |(worker, program): &(WorkerId, ProgramId)| {
            let (_, editor) = self.editors(worker, *program).into_iter().next()?;
            let folder = PathBuf::from(OsString::from(editor.root?));
            file.starts_with(&folder)
                .then(|| folder.components().count())
        };
        let around = (self.neovims().into_iter()).filter_map(|one| Some((folder(&one)?, one)));
        around.max_by_key(|(depth, _)| *depth).map(|(_, one)| one)
    }

    /// The panes of a Neovim.
    pub fn editors(&self, worker: &WorkerId, program: ProgramId) -> Vec<(PaneId, Editor)> {
        let panes = self.project_of(worker).map(|at| self.panes_in(at));
        let editors = panes
            .into_iter()
            .flatten()
            .filter_map(|pane| match &pane.content {
                Content::Editor(editor) if editor.program == program => {
                    Some((pane.id, editor.clone()))
                }
                _ => None,
            });
        editors.collect()
    }

    /// Takes over what a Neovim says that its windows show. A pane goes with its last window.
    pub fn editors_show(
        &mut self,
        worker: &WorkerId,
        program: ProgramId,
        shown: BTreeMap<PaneId, (person::Shown, bool)>,
    ) {
        // One without windows is ending, and says so by its end.
        if shown.is_empty() {
            return;
        }
        for (id, editor) in self.editors(worker, program) {
            // What the next one opens is settled.
            if let Life::Restarting { .. } | Life::StartingAgain = editor.state {
                continue;
            }
            match (shown.get(&id), editor.window) {
                (Some((shown, unsaved)), _) => {
                    self.change_editor(id, |editor| {
                        editor.window = Window::Open;
                        editor.unsaved = *unsaved;
                        editor.help = shown.is_help;
                        editor.review.clone_from(&shown.review);
                        if let Some(file) = &shown.file {
                            editor.file = file.clone();
                        }
                    });
                    self.person.has(id, shown.clone());
                }
                (None, Window::Open) => drop(self.remove(id)),
                (None, Window::Opening { .. }) => {}
            }
        }
    }

    fn change_editor(&mut self, id: PaneId, change: impl FnOnce(&mut Editor)) {
        let Ok((place, _)) = self.find(id) else {
            return;
        };
        let project = Arc::make_mut(&mut self.projects[place.project()]);
        for pane in panes_mut(project) {
            if let Content::Editor(editor) = &mut pane.content
                && pane.id == id
            {
                return change(editor);
            }
        }
    }

    /// How many panes have a window of this Neovim.
    fn sharing(&self, at: usize, program: ProgramId) -> usize {
        let of_it =
            |pane: &&Pane| matches!(&pane.content, Content::Editor(e) if e.program == program);
        self.panes_in(at).filter(of_it).count()
    }

    fn panes_in(&self, at: usize) -> impl Iterator<Item = &Pane> {
        let project = &self.projects[at];
        let shown = project.tabs.iter().flat_map(|tab| panes(&tab.layout));
        shown.chain(project.hidden.iter().map(|hidden| &hidden.pane))
    }

    /// Takes away the pane of a program, or all of them when it is a Neovim.
    fn remove_all(&mut self, id: PaneId) {
        let Ok((place, pane)) = self.find(id) else {
            return;
        };
        let all = match &pane.content {
            Content::Editor(editor) => {
                let program = editor.program;
                let of_it = |pane: &&Pane| matches!(&pane.content, Content::Editor(e) if e.program == program);
                (self.panes_in(place.project()).filter(of_it))
                    .map(|pane| pane.id)
                    .collect()
            }
            Content::Empty | Content::Terminal(_) | Content::View(_) | Content::Unknown(_) => {
                vec![id]
            }
        };
        for id in all {
            // It was just found.
            let _ = self.remove(id);
        }
    }

    // ---- Programs and workers ----

    /// The pane that a command means.
    pub fn resolve(&self, pane: &PaneRef) -> Result<PaneId, Refusal> {
        let (id, worker) = match pane {
            PaneRef::Id(id) => return Ok(*id),
            PaneRef::Own(id, worker) => (*id, worker),
        };
        let Some(at) = self.project_of(worker) else {
            let why = "this program runs in a pane of another Kea, or of one that lost its state";
            return refuse(Reason::OtherKea, why);
        };
        match self.find(id) {
            Ok((place, _)) if place.project() == at => Ok(id),
            _ => refuse(
                Reason::NoSuchPane,
                "the pane that this program was started in is gone",
            ),
        }
    }

    /// The pane with this name: in the project of this worker, or else the only one that has it.
    pub fn named(&self, name: &str, from: Option<&WorkerId>) -> Result<PaneId, Refusal> {
        let name_folded = folded(name);
        let mut found = Vec::new();
        for (at, project) in self.projects.iter().enumerate() {
            let is_it = |pane: &&Pane| {
                (pane.name.as_ref()).is_some_and(|name| folded(name.as_str()) == name_folded)
            };
            if let Some(pane) = self.panes_in(at).find(is_it) {
                if from.is_some() && project.worker.as_ref() == from {
                    return Ok(pane.id);
                }
                found.push((pane.id, project));
            }
        }
        match found[..] {
            [] => refuse(Reason::NoSuchPane, format!("no pane has the name '{name}'")),
            [(only, _)] => Ok(only),
            _ => {
                let all =
                    found
                        .iter()
                        .map(|(PaneId(pane), project)| match Hears::caller_of(project) {
                            true => format!("pane {pane} of '{}'", project.name),
                            false => format!("pane {pane}"),
                        });
                let all = all.collect::<Vec<_>>().join(", ");
                let why =
                    format!("more than one pane has the name '{name}': {all}. Say its number");
                refuse(Reason::InvalidParams, why)
            }
        }
    }

    /// `None` takes the name away.
    pub fn name(&mut self, id: PaneId, name: Option<Label>) -> Result<(), Refusal> {
        let at = self.find(id)?.0.project();
        let project = Arc::make_mut(&mut self.projects[at]);
        if let Some(pane) = panes_mut(project).into_iter().find(|pane| pane.id == id) {
            pane.name = name;
        }
        Ok(())
    }

    /// The pane, its program, and the worker of its project.
    pub fn look(&self, id: PaneId) -> Result<(&Pane, Option<&WorkerId>), Refusal> {
        let (place, pane) = self.find(id)?;
        Ok((pane, self.projects[place.project()].worker.as_ref()))
    }

    /// The place of the project that has this worker.
    fn project_of(&self, worker: &WorkerId) -> Option<usize> {
        (self.projects.iter()).position(|project| project.worker.as_ref() == Some(worker))
    }

    /// Whether the worker can be asked, as far as the server knows.
    pub fn usable(&self, id: &WorkerId) -> Result<(), Refusal> {
        let found = self.workers.iter().find(|worker| worker.id == *id);
        let why = match found.map(|worker| worker.state) {
            Some(
                WorkerState::Connecting | WorkerState::Running { .. } | WorkerState::Orphan { .. },
            ) => return Ok(()),
            Some(WorkerState::Silent) => {
                let why = "the worker that holds the programs of this project does not answer";
                return refuse(Reason::NoAnswer, why);
            }
            Some(WorkerState::Foreign) => "the worker of this project does not talk to this server",
            Some(WorkerState::TooOld { .. }) => {
                "the worker of this project is too old for this server"
            }
            Some(WorkerState::TooNew { .. }) => {
                "this server is too old for the worker of this project"
            }
            None => "the worker of this project is gone",
        };
        refuse(Reason::NoWorker, why)
    }

    /// The server starts the program of this pane. In a restart, the next server must know that it is one.
    fn starts(&mut self, pane: PaneId) {
        let restarts = |pane: &Pane| matches!(&pane.content, Content::Editor(editor) if editor.state == Life::StartingAgain);
        if !self.find(pane).is_ok_and(|(_, pane)| restarts(pane)) {
            self.set(pane, Life::Starting);
        }
    }

    /// Gives a pane whose program will start the worker for it: the one of the project, or a new
    /// one with this ID.
    pub fn worker_for(&mut self, pane: PaneId, new: WorkerId) -> Result<WorkerId, Refusal> {
        let at = self.find(pane)?.0.project();
        if let Some(worker) = &self.projects[at].worker {
            self.usable(worker)?;
            let worker = worker.clone();
            self.starts(pane);
            return Ok(worker);
        }
        self.starts(pane);
        let project = Arc::make_mut(&mut self.projects[at]);
        project.worker = Some(new.clone());
        self.workers.push(Worker {
            id: new.clone(),
            project: Some(project.id),
            state: WorkerState::Connecting,
            others: Vec::new(),
            left_out: 0,
        });
        Ok(new)
    }

    /// What a server that starts knows: the workers of its projects, and these that have a folder.
    pub fn look_for(&mut self, folders: impl IntoIterator<Item = WorkerId>) {
        for at in 0..self.projects.len() {
            // Only a server that died between two steps leaves programs without a worker.
            if self.projects[at].worker.is_none() {
                self.lose(at);
            }
        }
        let connecting = |id, project| Worker {
            id,
            project,
            state: WorkerState::Connecting,
            others: Vec::new(),
            left_out: 0,
        };
        self.workers = (self.projects.iter())
            .filter_map(|project| Some(connecting(project.worker.clone()?, Some(project.id))))
            .collect();
        for id in folders {
            if self.workers.iter().all(|known| known.id != id) {
                self.workers.push(connecting(id, None));
            }
        }
    }

    pub fn worker_is(&mut self, id: &WorkerId, state: WorkerState) {
        if let Some(worker) = self.workers.iter_mut().find(|worker| worker.id == *id) {
            worker.state = state;
        }
    }

    /// Takes over what a worker says that it has. It is the truth for what runs. Gives the
    /// programs that somebody wanted to end. `is_new`: this server just started the worker, so its first
    /// program is still to come.
    pub fn worker_has(
        &mut self,
        id: &WorkerId,
        pid: u32,
        listed: Vec<Listed>,
        is_new: bool,
    ) -> Vec<ProgramId> {
        let project = self.project_of(id);
        // Of a silent worker, the start was refused, and nothing comes any more.
        let is_awaited = is_new
            && (self.workers.iter())
                .any(|worker| worker.id == *id && worker.state == WorkerState::Connecting);
        let mut others = listed;
        let mut ending = Vec::new();
        for (pane, program, state) in project.map_or_else(Vec::new, |at| self.terminals(at)) {
            let place = others
                .iter()
                .position(|other| id_of(other) == Some(program));
            match (place.map(|place| others.remove(place)), state) {
                (Some(_), Life::Ending) => ending.push(program),
                // Whoever restarts it goes on with that.
                (Some(_), Life::Restarting { .. }) => {}
                (Some(Listed::Program(found)), _) => {
                    self.set(pane, life_of(&found));
                    if let Life::Ended(exit) = life_of(&found)
                        && self.neovim_ended(pane, exit)
                    {
                        ending.push(program);
                    }
                }
                // It is there, and this server cannot read more about it.
                (Some(Listed::Unreadable { .. }), _) => {}
                (None, Life::Starting) if is_awaited => {}
                (None, state) => self.lose_one(pane, state),
            }
        }
        // A state from before can know fewer of them.
        if let Some(ProgramId(highest)) = others.iter().filter_map(id_of).max()
            && project.is_some()
        {
            self.next_id = self.next_id.max(highest + 1);
        }
        if let Some(at) = project {
            others = self.adopt(at, others);
        }
        let of_the_rest: usize = (self.workers.iter())
            .filter(|worker| worker.id != *id)
            .map(|worker| room_of(&worker.others))
            .sum();
        let mut room = OTHERS_OF_ONE.min(OTHERS_OF_ALL.saturating_sub(of_the_rest));
        let all = others.len();
        others.retain(|other| {
            let left = room.checked_sub(room_of(other));
            room = left.unwrap_or(room);
            left.is_some()
        });
        if let Some(worker) = self.workers.iter_mut().find(|worker| worker.id == *id) {
            worker.state = match project {
                Some(_) => WorkerState::Running { pid },
                None => WorkerState::Orphan { pid },
            };
            worker.left_out = all - others.len();
            worker.others = others;
        }
        ending
    }

    /// Gives each program in a terminal that no pane has a hidden one, so that it can be shown and
    /// ended like any other. It is there after a crash with a disk that took nothing. Gives back
    /// those that cannot have one.
    fn adopt(&mut self, at: usize, unknown: Vec<Listed>) -> Vec<Listed> {
        if unknown.is_empty() {
            return unknown;
        }
        let mut ids = self.ids();
        // The state must still fit in a message.
        let mut room = file::MAX_STATE.saturating_sub(file::encode(0, self).len());
        let mut rest = Vec::new();
        for entry in unknown {
            let Listed::Program(found) = &entry else {
                rest.push(entry);
                continue;
            };
            let pane = Pane {
                id: PaneId(self.next_id),
                name: None,
                folder: found.folder.clone(),
                content: Content::Terminal(Terminal {
                    program: found.program,
                    command: found.command.clone(),
                    interactive: false,
                    state: life_of(found),
                    screen: ScreenState::On,
                    after: After::Nothing,
                }),
            };
            let left = room.checked_sub(size_of_json(&pane));
            let has_terminal = matches!(found.kind, Kind::Terminal { .. });
            let (true, Some(left), Ok(()), true) = (
                has_terminal,
                left,
                check_folder(&pane.folder),
                ids.insert(found.program.0),
            ) else {
                rest.push(entry);
                continue;
            };
            room = left;
            self.id();
            let hidden = &mut Arc::make_mut(&mut self.projects[at]).hidden;
            hidden.push(HiddenPane { pane, was: None });
        }
        rest
    }

    /// Every ID that is in use.
    fn ids(&self) -> HashSet<u64> {
        let mut ids = HashSet::new();
        for (at, project) in self.projects.iter().enumerate() {
            ids.insert(project.id.0);
            ids.extend(project.tabs.iter().map(|tab| tab.id.0));
            let shown = project.tabs.iter().flat_map(|tab| panes(&tab.layout));
            let all = shown.chain(project.hidden.iter().map(|hidden| &hidden.pane));
            ids.extend(all.map(|pane| pane.id.0));
            let programs = self.terminals(at).into_iter();
            ids.extend(programs.map(|(_, program, _)| program.0));
        }
        ids
    }

    pub fn program_started(&mut self, worker: &WorkerId, program: ProgramId, pid: u32) {
        if let Some((pane, Life::Starting | Life::Lost | Life::StartingAgain)) =
            self.terminal(worker, program)
        {
            self.set(pane, Life::Running { pid });
        }
    }

    /// `true`: nobody needs what is left of it, so the worker can forget it.
    pub fn program_ended(&mut self, worker: &WorkerId, program: ProgramId, exit: Exit) -> bool {
        match self.terminal(worker, program) {
            Some((_, Life::Ending | Life::Restarting { .. })) => {}
            Some((pane, _)) => {
                self.set(pane, Life::Ended(exit));
                return self.neovim_ended(pane, exit);
            }
            None => {
                let worker = self.workers.iter_mut().find(|known| known.id == *worker);
                for other in worker.into_iter().flat_map(|worker| &mut worker.others) {
                    if let Listed::Program(other) = other
                        && other.program == program
                    {
                        other.state = ProgramState::Ended(exit);
                    }
                }
            }
        }
        false
    }

    /// `true`: it is a Neovim, and then the worker forgets it at once. Until then the system still has
    /// its process ID, and another Neovim believes that it runs and says nothing about its swap file.
    ///
    /// One that somebody left, as with `:q` in its last window, takes its panes along. After any other
    /// end they stay, because then there can be unsaved text in swap files.
    fn neovim_ended(&mut self, pane: PaneId, exit: Exit) -> bool {
        let is_neovim = self.is_editor(pane);
        if is_neovim && exit == Exit::Code(0) {
            self.set(pane, Life::Ending);
        }
        is_neovim
    }

    /// A program says what it does, or that it has no status any more.
    pub fn program_reports(
        &mut self,
        worker: &WorkerId,
        program: ProgramId,
        reported: Option<Reported>,
    ) {
        let Some((pane, state)) = self.terminal(worker, program) else {
            return;
        };
        let old = self.statuses.iter().position(|status| status.pane == pane);
        // The end of a program can come before the last that it said.
        match (reported.filter(|_| has_status(state)), old) {
            (Some(reported), Some(at)) => self.statuses[at].reported = reported,
            (Some(reported), None) => self.statuses.push(PaneStatus { pane, reported }),
            (None, Some(at)) => {
                self.statuses.remove(at);
                self.linked.remove(&pane);
            }
            (None, None) => {}
        }
    }

    /// Whether something runs in this pane.
    pub fn runs(&self, pane: PaneId) -> bool {
        self.find(pane).is_ok_and(|(_, pane)| match &pane.content {
            Content::Terminal(terminal) => has_status(terminal.state),
            Content::Editor(editor) => !matches!(editor.state, Life::Ended(_) | Life::Lost),
            Content::Empty | Content::View(_) | Content::Unknown(_) => false,
        })
    }

    /// Every terminal where something runs, with its pane.
    pub fn terminals_that_run(&self) -> Vec<(PaneId, Terminal)> {
        let all = (0..self.projects.len()).flat_map(|at| self.panes_in(at));
        let all = all.filter_map(|pane| match &pane.content {
            Content::Terminal(terminal) if has_status(terminal.state) => {
                Some((pane.id, terminal.clone()))
            }
            _ => None,
        });
        all.collect()
    }

    /// The process of a program that runs in a terminal, and whether it is a shell that somebody types into.
    pub fn process(&self, worker: &WorkerId, program: ProgramId) -> Option<(u32, bool)> {
        let (pane, Life::Running { pid }) = self.terminal(worker, program)? else {
            return None;
        };
        match &self.look(pane).ok()?.0.content {
            Content::Terminal(terminal) => Some((pid, terminal.interactive)),
            _ => None,
        }
    }

    /// Every program that a pane has.
    pub fn lives(&self) -> BTreeMap<ProgramId, Life> {
        let all = (0..self.projects.len()).flat_map(|at| self.terminals(at));
        all.map(|(_, program, state)| (program, state)).collect()
    }

    /// Every terminal, with its project and its pane.
    pub fn all_terminals(&self) -> Vec<(ProjectId, PaneId, Terminal)> {
        let all = (0..self.projects.len()).flat_map(|at| {
            let project = self.projects[at].id;
            self.panes_in(at).map(move |pane| (project, pane))
        });
        all.filter_map(|(project, pane)| match &pane.content {
            Content::Terminal(terminal) => Some((project, pane.id, terminal.clone())),
            _ => None,
        })
        .collect()
    }

    pub fn name_of_project(&self, id: ProjectId) -> Option<String> {
        let project = self.projects.iter().find(|project| project.id == id);
        project.map(|project| project.name.clone())
    }

    /// The project that this worker holds.
    pub fn has_worker(&self, worker: &WorkerId) -> Option<ProjectId> {
        Some(self.projects[self.project_of(worker)?].id)
    }

    /// What was in the projects that have no worker now: the terminals with their panes, and each Neovim. The third list
    /// has the terminals of the other projects where nothing runs. `only`: of this project.
    pub fn without_worker(
        &self,
        only: Option<ProjectId>,
    ) -> (Terminals, BTreeSet<ProgramId>, Terminals) {
        let (mut terminals, mut neovims) = (Vec::new(), BTreeSet::new());
        let is_meant = |at: &usize| only.is_none_or(|only| self.projects[*at].id == only);
        let projects = (0..self.projects.len()).filter(is_meant);
        let all = projects
            .clone()
            .filter(|at| self.projects[*at].worker.is_none());
        for pane in all.flat_map(|at| self.panes_in(at)) {
            match &pane.content {
                Content::Terminal(terminal) if is_over(terminal) => {
                    terminals.push((pane.id, terminal.clone()));
                }
                Content::Editor(editor) if matches!(editor.state, Life::Ended(_) | Life::Lost) => {
                    neovims.insert(editor.program);
                }
                _ => {}
            }
        }
        let others = projects.filter(|at| self.projects[*at].worker.is_some());
        let others = others.flat_map(|at| self.panes_in(at));
        let over = others.filter_map(|pane| match &pane.content {
            Content::Terminal(terminal) if is_over(terminal) => Some((pane.id, terminal.clone())),
            _ => None,
        });
        (terminals, neovims, over.collect())
    }

    /// A Neovim that is gone is to start again, and to open its files. False: it is not gone.
    pub fn opens_again(&mut self, program: ProgramId) -> bool {
        let Some(found) = self.neovim(program) else {
            return false;
        };
        if !matches!(found.state, Life::Ended(_) | Life::Lost) {
            return false;
        }
        for (id, _) in &found.panes {
            self.change_editor(*id, |editor| {
                if editor.window == Window::Open {
                    editor.window = Window::Opening {
                        line: None,
                        column: None,
                    };
                }
            });
        }
        self.set(found.panes[0].0, Life::StartingAgain);
        true
    }

    /// The program that runs in the terminal of this pane.
    pub fn program_in(&self, pane: PaneId) -> Option<ProgramId> {
        match &self.find(pane).ok()?.1.content {
            Content::Terminal(terminal) if has_status(terminal.state) => Some(terminal.program),
            _ => None,
        }
    }

    /// The same for a task of this project, which can go to other computers.
    pub fn who_for(&self, pane: PaneId, of: ProjectId) -> Option<Who> {
        let who = self.who_in(pane)?;
        let project = &self.projects[self.find(pane).ok()?.0.project()];
        Some(Who {
            is_private: project.id != of && project.place.is_local(),
            ..who
        })
    }

    /// As the sidebar shows it. `None`: the pane is gone.
    pub fn who_in(&self, pane: PaneId) -> Option<Who> {
        let (place, found) = self.find(pane).ok()?;
        let project = &self.projects[place.project()];
        let tab = match place {
            Place::Tab(_, tab) => Some(&project.tabs[tab]),
            Place::Hidden(..) => None,
        };
        let of_tab = tab.filter(|tab| panes(&tab.layout).len() == 1);
        let of_tab = of_tab.and_then(|tab| tab.name.as_deref());
        // That of a tab can be longer.
        let of_tab = of_tab.map(|name| name.chars().take(Label::LONGEST).collect::<String>());
        let leads = (project.orchestrator == Some(pane)).then(|| LEAD.to_owned());
        let mut names = [of_tab, leads].into_iter().flatten();
        let says = self.statuses.iter().find(|says| says.pane == pane);
        Some(Who {
            name: (found.name.clone())
                .or_else(|| names.find_map(|name| name.trim().to_owned().try_into().ok())),
            app: says.and_then(|says| Some(messages::short_app(says.reported.app.as_deref()?))),
            is_private: false,
        })
    }

    pub fn name_of(&self, pane: PaneId) -> Option<Label> {
        self.find(pane).ok()?.1.name.clone()
    }

    /// A status goes with its program.
    pub fn forget_statuses(&mut self) {
        let mut statuses = std::mem::take(&mut self.statuses);
        statuses.retain(|status| match self.find(status.pane) {
            Ok((_, pane)) => {
                matches!(&pane.content, Content::Terminal(terminal) if has_status(terminal.state))
            }
            Err(_) => false,
        });
        self.statuses = statuses;
        let mut linked = std::mem::take(&mut self.linked);
        linked.retain(|pane, _| self.runs(*pane));
        self.linked = linked;
    }

    /// What is known of the person goes with the panes.
    pub fn forget_panes(&mut self) {
        let mut person = std::mem::take(&mut self.person);
        person.keep_only(|pane| self.is_editor(pane));
        self.person = person;
    }

    /// A pane that is gone, or that has no place for an agent any more, leads nothing.
    pub fn forget_orchestrators(&mut self) {
        for project in &mut self.projects {
            let can = |id| project.panes().any(|pane| pane.id == id && can_lead(pane));
            if project.orchestrator.is_some_and(|id| !can(id)) {
                Arc::make_mut(project).orchestrator = None;
            }
        }
    }

    /// Makes a pane the orchestrator of its project, in the place of the one before, or takes that from it. Gives the
    /// one before.
    pub fn orchestrates(&mut self, id: PaneId, is_on: bool) -> Result<Option<PaneId>, Refusal> {
        let (place, pane) = self.find(id)?;
        let at = place.project();
        let project = &self.projects[at];
        let before = project.orchestrator;
        let why = match (is_on, &project.owner) {
            (true, Owner::Guest { guest_of }) => format!(
                "pane {} helps a project of {}, and its orchestrator is there",
                id.0, guest_of.host
            ),
            (true, _) if !can_lead(pane) => {
                format!("pane {} has no agent, but a file or a view", id.0)
            }
            (false, _) if before != Some(id) => {
                format!("pane {} is not the orchestrator of its project", id.0)
            }
            _ => {
                Arc::make_mut(&mut self.projects[at]).orchestrator = is_on.then_some(id);
                return Ok(before);
            }
        };
        refuse(Reason::InvalidParams, why)
    }

    /// What plugins say goes with its project.
    pub fn forget_words(&mut self) {
        let mut words = std::mem::take(&mut self.footer);
        words.retain(|word| self.can_say(word));
        self.footer = words;
    }

    /// Whether the project of a word is still there.
    pub fn can_say(&self, word: &FooterWord) -> bool {
        let is_there = |id| self.position(&ProjectRef::Id(id)).is_ok();
        word.project.is_none_or(is_there)
    }

    /// The view that a pane has, and its project. An error for each other pane.
    pub fn view_in(&self, pane: PaneId) -> Result<(&View, &Project), Refusal> {
        let (place, pane) = self.find(pane)?;
        match &pane.content {
            Content::View(view) => Ok((view, &self.projects[place.project()])),
            _ => refuse(Reason::InvalidParams, "this pane has no view of a plugin"),
        }
    }

    /// The editor that agents see.
    pub fn seen(&self) -> Option<Seen> {
        self.seen_where(|_| true)
    }

    /// The same for an agent that hears it without a question: only the editors of the project of its pane.
    pub fn seen_from(&self, agent: PaneId) -> Option<Seen> {
        let project = |pane| self.find(pane).ok().map(|(place, _)| place.project());
        let own = project(agent)?;
        self.seen_where(|editor| project(editor) == Some(own))
    }

    /// The place of the project that has this pane.
    pub fn project_with(&self, pane: PaneId) -> Result<usize, Refusal> {
        Ok(self.find(pane)?.0.project())
    }

    /// The same in the project at this place.
    pub fn seen_in(&self, project: usize) -> Result<Seen, Refusal> {
        let is_there = |pane| self.project_with(pane).ok() == Some(project);
        let seen = self.seen_where(is_there);
        seen.ok_or_else(|| Refusal::new(Reason::NoEditor, "this project has no editor with a file"))
    }

    fn seen_where(&self, counts: impl Fn(PaneId) -> bool) -> Option<Seen> {
        let can_see = |pane| counts(pane) && self.is_shown(pane).is_ok() && self.runs_editor(pane);
        let seen = self.person.sees(can_see)?;
        let folder = match &self.find(seen.pane).ok()?.1.content {
            Content::Editor(editor) => editor.root.clone(),
            _ => None,
        };
        Some(Seen { folder, ..seen })
    }

    /// The panes that have a status, in the order of the projects and tabs.
    pub fn agents(&self) -> Vec<Agent> {
        let mut agents = Vec::new();
        let projects = || self.projects.iter().map(|project| &**project);
        let statuses = self.shown_statuses();
        for project in &self.projects {
            let shown = (project.tabs.iter()).flat_map(|tab| {
                panes(&tab.layout)
                    .into_iter()
                    .map(|pane| (Some(tab.id), pane))
            });
            let hidden = project.hidden.iter().map(|hidden| (None, &hidden.pane));
            for (tab, pane) in shown.chain(hidden) {
                let status = statuses.iter().find(|status| status.pane == pane.id);
                agents.extend(status.map(|status| Agent {
                    project: project.id,
                    name: project.name.clone(),
                    pane_name: pane.name.clone(),
                    tab,
                    role: AgentRole::of(pane.id, projects(), &self.tasks),
                    status: status.clone(),
                }));
            }
        }
        agents
    }

    /// Whether the program of a pane says itself what it does.
    pub fn says_status(&self, pane: PaneId) -> bool {
        self.statuses.iter().any(|status| status.pane == pane)
    }

    /// Every program that runs and has a screen.
    pub fn running(&self) -> Vec<(WorkerId, ProgramId)> {
        let mut running = Vec::new();
        for (at, project) in self.projects.iter().enumerate() {
            let Some(worker) = &project.worker else {
                continue;
            };
            let programs = self.terminals(at).into_iter();
            let programs = programs.filter(|(_, program, state)| {
                has_status(*state) && self.takes(worker, *program).is_some()
            });
            running.extend(programs.map(|(_, program, _)| (worker.clone(), program)));
        }
        running
    }

    /// The idle shell that was to end with its pane got something to do. So it goes on, hidden.
    pub fn keep(&mut self, worker: &WorkerId, program: ProgramId, pid: u32) {
        if let Some((pane, Life::Ending)) = self.terminal(worker, program) {
            self.set(pane, Life::Running { pid });
            // It can be hidden by now.
            let _ = self.hide(pane);
        }
    }

    /// The program ended while its pane was [`Life::Ending`], which was taken back only then.
    pub fn missed_end(&mut self, worker: &WorkerId, program: ProgramId) {
        if let Some((_, Life::Running { .. })) = self.terminal(worker, program) {
            self.program_ended(worker, program, Exit::Unknown);
        }
    }

    /// The worker has nothing of this program any more, so its pane goes.
    pub fn program_forgotten(&mut self, worker: &WorkerId, program: ProgramId) {
        if let Some((pane, state)) = self.terminal(worker, program) {
            if let Life::Restarting { .. } = state {
                return self.set(pane, Life::StartingAgain);
            }
            // The pane of a Neovim that did not end by itself says so until somebody closes it.
            if !(matches!(state, Life::Ended(_)) && self.is_editor(pane)) {
                self.remove_all(pane);
            }
            return;
        }
        if let Some(worker) = self.workers.iter_mut().find(|known| known.id == *worker) {
            let before = worker.others.len();
            (worker.others).retain(|other| id_of(other) != Some(program));
            if worker.others.len() == before {
                worker.left_out = worker.left_out.saturating_sub(1);
            }
        }
    }

    /// The worker has no programs, so it ends. The next program gets a new one.
    pub fn worker_released(&mut self, id: &WorkerId) {
        if let Some(at) = self.project_of(id) {
            // Of a worker before this one: nothing of them is left to end.
            for (pane, _, state) in self.terminals(at) {
                if state == Life::Ending {
                    self.lose_one(pane, state);
                }
            }
            Arc::make_mut(&mut self.projects[at]).worker = None;
        }
        self.workers.retain(|worker| worker.id != *id);
    }

    /// The worker is gone, and its programs with it.
    pub fn worker_gone(&mut self, id: &WorkerId) {
        if let Some(at) = self.project_of(id) {
            self.lose(at);
        }
        self.worker_released(id);
    }

    fn lose(&mut self, at: usize) {
        for (pane, _, state) in self.terminals(at) {
            self.lose_one(pane, state);
        }
    }

    fn lose_one(&mut self, pane: PaneId, state: Life) {
        match state {
            Life::Starting | Life::Running { .. } => self.set(pane, Life::Lost),
            // Nothing is left to end.
            Life::Ending => self.remove_all(pane),
            Life::Restarting { .. } => self.set(pane, Life::StartingAgain),
            // Nobody starts one any more, and a pane that waits for it takes no Enter.
            Life::Ended(_) => self.no_shell(pane),
            Life::Lost | Life::StartingAgain => {}
        }
    }

    /// Every program of a project, with its pane. A Neovim has the first of its panes.
    fn terminals(&self, at: usize) -> Vec<(PaneId, ProgramId, Life)> {
        let mut neovims = HashSet::new();
        self.panes_in(at)
            .filter_map(|pane| match &pane.content {
                Content::Terminal(terminal) => Some((pane.id, terminal.program, terminal.state)),
                Content::Editor(editor) => (neovims.insert(editor.program.0)).then_some((
                    pane.id,
                    editor.program,
                    editor.state,
                )),
                Content::Empty | Content::View(_) | Content::Unknown(_) => None,
            })
            .collect()
    }

    fn terminal(&self, worker: &WorkerId, program: ProgramId) -> Option<(PaneId, Life)> {
        let all = self.terminals(self.project_of(worker)?);
        let found = all.into_iter().find(|(_, id, _)| *id == program);
        found.map(|(pane, _, state)| (pane, state))
    }

    /// Changes what the server does with the screen of a program. `None`: no pane has it.
    pub fn screen(
        &mut self,
        worker: &WorkerId,
        program: ProgramId,
        event: Event,
    ) -> Option<(PaneId, ScreenState)> {
        let (pane, _) = self.terminal(worker, program)?;
        let terminal = self.terminal_mut(pane)?;
        terminal.screen = deaths::next(terminal.screen, event);
        Some((pane, terminal.screen))
    }

    /// What a new screen of this program takes. `None`: no pane has it, or its screen is off.
    pub fn takes(&self, worker: &WorkerId, program: ProgramId) -> Option<Takes> {
        let (pane, _) = self.terminal(worker, program)?;
        match &self.find(pane).ok()?.1.content {
            Content::Terminal(terminal) => deaths::takes(terminal.screen),
            Content::Empty | Content::Editor(_) | Content::View(_) | Content::Unknown(_) => None,
        }
    }

    /// The state of the program in a pane. A Neovim has it in each of its panes.
    fn set(&mut self, id: PaneId, state: Life) {
        let Ok((place, pane)) = self.find(id) else {
            return;
        };
        let at = place.project();
        match &pane.content {
            Content::Terminal(_) => {
                if let Some(terminal) = self.terminal_mut(id) {
                    terminal.state = state;
                }
            }
            Content::Editor(editor) => {
                let program = editor.program;
                let is_over = matches!(
                    state,
                    Life::StartingAgain | Life::Ending | Life::Ended(_) | Life::Lost
                );
                if is_over && self.notifications.offers(program) {
                    Arc::make_mut(&mut self.notifications).ended(program);
                }
                for pane in panes_mut(Arc::make_mut(&mut self.projects[at])) {
                    if let Content::Editor(editor) = &mut pane.content
                        && editor.program == program
                    {
                        editor.state = state;
                    }
                }
            }
            Content::Empty | Content::View(_) | Content::Unknown(_) => {}
        }
    }

    fn terminal_mut(&mut self, id: PaneId) -> Option<&mut Terminal> {
        let (place, _) = self.find(id).ok()?;
        let project = Arc::make_mut(&mut self.projects[place.project()]);
        let pane = match place {
            Place::Tab(_, tab_at) => pane_mut(&mut project.tabs[tab_at].layout, id),
            Place::Hidden(_, hidden_at) => {
                (project.hidden.get_mut(hidden_at)).map(|hidden| &mut hidden.pane)
            }
        };
        match &mut pane?.content {
            Content::Terminal(terminal) => Some(terminal),
            Content::Empty | Content::Editor(_) | Content::View(_) | Content::Unknown(_) => None,
        }
    }

    /// Takes panes out of their tabs. A tab goes with its last pane.
    fn take_out(&mut self, leaving: &[(PaneId, Closed)]) -> Result<(), Refusal> {
        for (id, closed) in leaving {
            let (at, tab_at, pane) = self.find_shown(*id)?;
            let pane = pane.clone();
            let project = Arc::make_mut(&mut self.projects[at]);
            let tab = project.tabs.remove(tab_at);
            let was = place(&tab, *id);
            if let Some(layout) = without(tab.layout, *id) {
                let focus = match tab.focus == Some(*id) {
                    true => was.as_ref().map(nearest),
                    false => tab.focus,
                };
                let tab = Tab {
                    layout,
                    focus,
                    ..tab
                };
                project.tabs.insert(tab_at, tab);
            }
            match closed {
                Closed::Ended => {}
                Closed::Hidden => project.hidden.push(HiddenPane { pane, was }),
            }
        }
        Ok(())
    }

    /// Brings a hidden pane back: beside a pane of its project, or else where it was, or else in a
    /// new tab. Gives the tab that it is in.
    pub fn show(
        &mut self,
        pane: PaneId,
        beside: Option<(PaneId, Direction)>,
    ) -> Result<TabId, Refusal> {
        let (Place::Hidden(at, hidden_at), _) = self.find(pane)? else {
            return refuse(Reason::NotHidden, "the pane is already in a tab");
        };
        let Some((beside, direction)) = beside else {
            let project = Arc::make_mut(&mut self.projects[at]);
            let HiddenPane { pane, was } = project.hidden.remove(hidden_at);
            if let Some(was) = was
                && let Some(tab_at) = project.tabs.iter().position(|tab| tab.id == was.tab)
            {
                let tab = project.tabs.remove(tab_at);
                let layout = put_back(tab.layout, pane, &was);
                project.tabs.insert(tab_at, Tab { layout, ..tab });
                came_back(&mut project.hidden[hidden_at..], was.tab);
                return Ok(was.tab);
            }
            let id = TabId(self.id());
            let project = Arc::make_mut(&mut self.projects[at]);
            project.tabs.push(Tab {
                id,
                name: None,
                focus: Some(pane.id),
                layout: Layout::Pane(pane),
            });
            return Ok(id);
        };
        let (beside_at, tab_at, _) = self.find_shown(beside)?;
        // What runs in a pane belongs to its project.
        if beside_at != at {
            let why = "the two panes are in different projects";
            return refuse(Reason::InvalidParams, why);
        }
        let project = Arc::make_mut(&mut self.projects[at]);
        let hidden = project.hidden.remove(hidden_at);
        let from = hidden.was.map(|was| was.tab);
        let tab = &mut project.tabs[tab_at];
        split(&mut tab.layout, beside, direction, hidden.pane)?;
        let tab = tab.id;
        // Only then can its space be in the shares of those that hid after it.
        if from == Some(tab) {
            came_back(&mut project.hidden[hidden_at..], tab);
        }
        Ok(tab)
    }

    /// Forgets where the hidden panes were, for a state that is too large with it.
    pub fn forget_places(&mut self) {
        for project in &mut self.projects {
            if project.hidden.iter().any(|hidden| hidden.was.is_some()) {
                let hidden = &mut Arc::make_mut(project).hidden;
                hidden.iter_mut().for_each(|hidden| hidden.was = None);
            }
        }
    }

    /// Moves a border of a pane. Gives how far.
    pub fn resize(
        &mut self,
        pane: PaneId,
        sizing: Sizing,
        by: Percent,
    ) -> Result<Percent, Refusal> {
        let rows = [
            (Toward::Down, Direction::Down, Direction::Up),
            (Toward::Up, Direction::Up, Direction::Down),
        ];
        let columns = [
            (Toward::Right, Direction::Right, Direction::Left),
            (Toward::Left, Direction::Left, Direction::Right),
        ];
        let (sides, is_larger) = match sizing {
            Sizing::Right => return self.grow(pane, Direction::Right, by),
            Sizing::Left => return self.grow(pane, Direction::Left, by),
            Sizing::Up => return self.grow(pane, Direction::Up, by),
            Sizing::Down => return self.grow(pane, Direction::Down, by),
            Sizing::Taller => (rows, true),
            Sizing::Shorter => (rows, false),
            Sizing::Wider => (columns, true),
            Sizing::Narrower => (columns, false),
        };
        for (to, side, back) in sides {
            let beside = self.toward(pane, to, 1)?;
            if beside != pane {
                let (at, tab_at, _) = self.find_shown(pane)?;
                let whole = around(&self.projects[at].tabs[tab_at].layout, pane, side);
                let by = (f32::from(by.0) / whole.unwrap_or(1.0)).round();
                let by = Percent(by.min(f32::from(WHOLE)) as u16);
                return match is_larger {
                    true => self.grow(pane, side, by),
                    false => self.grow(beside, back, by),
                };
            }
        }
        refuse(Reason::NoRoom, "the pane has all of that space already")
    }

    fn grow(
        &mut self,
        pane: PaneId,
        direction: Direction,
        by: Percent,
    ) -> Result<Percent, Refusal> {
        let (at, tab_at, _) = self.find_shown(pane)?;
        let layout = &mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at].layout;
        match resize(layout, pane, direction, by.0) {
            None => refuse(Reason::NoRoom, "the pane is at that edge of its tab"),
            Some(0) => refuse(Reason::NoRoom, "what is on that side is at its smallest"),
            Some(moved) => Ok(Percent(moved)),
        }
    }

    /// Gives the keys of its tab to a pane.
    pub fn focus(&mut self, pane: PaneId) -> Result<(), Refusal> {
        let (at, tab_at, _) = self.find_shown(pane)?;
        let tab = &mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at];
        if let Some(before) = tab.focus.replace(pane).filter(|before| *before != pane) {
            self.before.insert(tab.id, before);
        }
        if self.is_editor(pane) {
            self.person.goes_to(pane);
        }
        Ok(())
    }

    /// All rules for the state.
    pub fn check(&self) -> Result<(), Refusal> {
        if self.next_id > HIGHEST {
            return refuse(Reason::NoRoom, "the server has no new IDs left");
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut workers = HashSet::new();
        let mut is_new = |id: u64| id < self.next_id && ids.insert(id);
        // Else another machine would delete what a new one started there.
        if !self.removed.iter().all(|id| is_new(id.0)) {
            return refuse(
                Reason::System,
                "a number of a removed project is used again",
            );
        }
        for project in &self.projects {
            check_name(&project.name)?;
            if project.name.bytes().all(|b| b.is_ascii_digit()) {
                return refuse(
                    Reason::InvalidParams,
                    "a project's name cannot be only digits, because that is an ID",
                );
            }
            if !names.insert(&project.name) {
                let mut all = self.projects.iter().filter(|one| one.name == project.name);
                let why = match all.find(|one| !one.stage.is_active()) {
                    Some(other) => format!("another project has this name: {}", archived(other)),
                    None => "another project has this name".to_owned(),
                };
                return refuse(Reason::NameTaken, why);
            }
            if let Some(folder) = &project.notes_folder {
                check_folder(folder)?;
            }
            let mut folders = HashSet::new();
            for folder in &project.folders {
                check_folder(folder)?;
                if !folders.insert(PathBuf::from(std::ffi::OsString::from(folder.clone()))) {
                    return refuse(Reason::InvalidParams, "the project has this folder twice");
                }
            }
            let mut fine = is_new(project.id.0);
            let mut neovims = HashSet::new();
            for tab in &project.tabs {
                if let Some(name) = &tab.name {
                    check_name(name)?;
                }
                check_layout(&tab.layout, DEEPEST)?;
                if panes(&tab.layout).len() > MOST_PANES {
                    return refuse(Reason::NoRoom, "a tab has at most 256 panes");
                }
                fine &= is_new(tab.id.0);
                if tab.focus.is_some_and(|focus| !has(&tab.layout, focus)) {
                    return refuse(
                        Reason::System,
                        "a tab gives its keys to a pane that it does not have",
                    );
                }
            }
            let mut labels = HashSet::new();
            let shown = project.tabs.iter().flat_map(|tab| panes(&tab.layout));
            for pane in shown.chain(project.hidden.iter().map(|hidden| &hidden.pane)) {
                check_folder(&pane.folder)?;
                if let Some(name) = &pane.name
                    && !labels.insert(folded(name.as_str()))
                {
                    let why = "another pane of this project has this name";
                    return refuse(Reason::NameTaken, why);
                }
                if let Content::Unknown(_) = pane.content {
                    return unknown_content();
                }
                fine &= is_new(pane.id.0);
                match &pane.content {
                    Content::Terminal(terminal) => fine &= is_new(terminal.program.0),
                    // The panes of one Neovim have the same.
                    Content::Editor(editor) if neovims.insert(editor.program) => {
                        fine &= is_new(editor.program.0);
                    }
                    Content::Empty
                    | Content::Editor(_)
                    | Content::View(_)
                    | Content::Unknown(_) => {}
                }
            }
            fine &= (project.worker.as_ref()).is_none_or(|worker| workers.insert(worker));
            if !fine {
                return refuse(Reason::System, "an ID is there twice, or was never given");
            }
        }
        Ok(())
    }
}

/// Why nothing goes on in this project, and what to do.
fn archived(project: &Project) -> String {
    let name = &project.name;
    if project.stage.goes() {
        return format!(
            "the project {name:?} is being removed. What is left of it: kea project remove {name:?} --delete-all-data"
        );
    }
    format!("the project {name:?} is archived. To bring it back: kea project unarchive {name:?}")
}

/// Which pane takes a file that needs none of its own.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GoesTo {
    NewPane,
    /// The empty one that somebody is in.
    Empty,
    Editor(PaneId),
    NewTab,
}

/// What closing a pane did.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// The pane is gone.
    Ended,
    /// The pane is in no tab any more, and what runs in it goes on.
    Hidden,
}

/// Whether the program can still say what it does.
fn has_status(state: Life) -> bool {
    match state {
        Life::Starting | Life::Running { .. } | Life::Ending => true,
        // Only a Neovim restarts, and it has none.
        Life::Ended(_) | Life::Lost | Life::Restarting { .. } | Life::StartingAgain => false,
    }
}

/// Whether an agent can be in it, also one that starts later.
fn can_lead(pane: &Pane) -> bool {
    matches!(pane.content, Content::Terminal(_) | Content::Empty)
}

/// Its program ended, or went with its worker, so another one can have the pane.
fn is_over(terminal: &Terminal) -> bool {
    matches!(terminal.state, Life::Ended(_) | Life::Lost)
}

fn life_of(found: &Program) -> Life {
    match found.state {
        ProgramState::Running => Life::Running { pid: found.pid },
        ProgramState::Ended(exit) => Life::Ended(exit),
    }
}

fn size_of_json(pane: &Pane) -> usize {
    // With room for what is around it.
    serde_json::to_vec(pane).map_or(usize::MAX, |json| json.len() + 32)
}

fn unknown_content<T>() -> Result<T, Refusal> {
    refuse(Reason::System, "this Kea does not know what is in a pane")
}

fn check_name(name: &str) -> Result<(), Refusal> {
    if name.trim().is_empty() || name.len() > LONGEST_NAME || name.chars().any(char::is_control) {
        let why = "a name has 1 to 200 bytes, more than spaces, and no control characters";
        return refuse(Reason::InvalidParams, why);
    }
    Ok(())
}

/// It does not look at the disk: a network folder that does not answer would stop the server.
fn check_folder(folder: &Text) -> Result<(), Refusal> {
    let folder = std::ffi::OsString::from(folder.clone());
    if !Path::new(&folder).is_absolute() || folder.as_bytes().len() > LONGEST_PATH {
        let why = "a folder is an absolute path of at most 4096 bytes";
        return refuse(Reason::InvalidParams, why);
    }
    Ok(())
}

/// `deeper`: how many splits inside each other are still allowed.
fn check_layout(layout: &Layout, deeper: usize) -> Result<(), Refusal> {
    let Layout::Split { axis, parts } = layout else {
        return Ok(());
    };
    if deeper == 0 {
        return refuse(
            Reason::NoRoom,
            "the tab has too many splits inside each other",
        );
    }
    let whole: u32 = parts.iter().map(|part| u32::from(part.share)).sum();
    let same =
        |part: &Part| matches!(&part.layout, Layout::Split { axis: inner, .. } if inner == axis);
    if parts.len() < 2
        || whole != u32::from(WHOLE)
        || parts.iter().any(|part| part.share == 0 || same(part))
    {
        return refuse(Reason::System, "the layout of a tab makes no sense");
    }
    (parts.iter()).try_for_each(|part| check_layout(&part.layout, deeper - 1))
}

pub fn panes(layout: &Layout) -> Vec<&Pane> {
    match layout {
        Layout::Pane(pane) => vec![pane],
        Layout::Split { parts, .. } => (parts.iter()).flat_map(|p| panes(&p.layout)).collect(),
    }
}

/// Every pane of a project.
fn all_mut(layout: &mut Layout) -> Vec<&mut Pane> {
    fn of<'a>(layout: &'a mut Layout, all: &mut Vec<&'a mut Pane>) {
        match layout {
            Layout::Pane(pane) => all.push(pane),
            Layout::Split { parts, .. } => {
                parts.iter_mut().for_each(|part| of(&mut part.layout, all));
            }
        }
    }
    let mut all = Vec::new();
    of(layout, &mut all);
    all
}

fn panes_mut(project: &mut Project) -> Vec<&mut Pane> {
    let tabs = project.tabs.iter_mut();
    let mut all: Vec<_> = tabs.flat_map(|tab| all_mut(&mut tab.layout)).collect();
    all.extend(project.hidden.iter_mut().map(|hidden| &mut hidden.pane));
    all
}

fn pane_mut(layout: &mut Layout, id: PaneId) -> Option<&mut Pane> {
    match layout {
        Layout::Pane(pane) => (pane.id == id).then_some(pane),
        Layout::Split { parts, .. } => {
            (parts.iter_mut()).find_map(|part| pane_mut(&mut part.layout, id))
        }
    }
}

/// An entry as the server takes it over. One with an ID that no server gave makes no sense.
pub fn readable(listed: Listed) -> Listed {
    match id_of(&listed) {
        Some(ProgramId(id)) if id > HIGHEST_LISTED => Listed::Unreadable { program: None },
        _ => listed,
    }
}

/// How much of a message this takes.
fn room_of(value: &impl serde::Serialize) -> usize {
    // One more for the comma.
    serde_json::to_vec(value).map_or(0, |json| json.len() + 1)
}

fn id_of(listed: &Listed) -> Option<ProgramId> {
    match listed {
        Listed::Program(program) => Some(program.program),
        Listed::Unreadable { program } => *program,
    }
}

fn has(layout: &Layout, id: PaneId) -> bool {
    panes(layout).iter().any(|pane| pane.id == id)
}

fn is_pane(layout: &Layout, id: PaneId) -> bool {
    matches!(layout, Layout::Pane(pane) if pane.id == id)
}

/// Puts `new` beside the pane `old`, which gives it half of its space.
fn split(layout: &mut Layout, old: PaneId, direction: Direction, new: Pane) -> Result<(), Refusal> {
    let is_old = |layout: &Layout| is_pane(layout, old);
    if is_old(layout) {
        let part = |layout| Part {
            share: WHOLE / 2,
            layout,
        };
        let axis = axis_of(direction);
        // Only to take the pane out: the next line replaces it.
        let nothing = Layout::Split {
            axis,
            parts: Vec::new(),
        };
        let before = std::mem::replace(layout, nothing);
        let parts = in_order(direction, part(before), part(Layout::Pane(new))).into();
        *layout = Layout::Split { axis, parts };
        return Ok(());
    }
    let Layout::Split { axis, parts } = layout else {
        return Ok(());
    };
    let beside = parts.iter().position(|part| is_old(&part.layout));
    match beside {
        Some(at) if *axis == axis_of(direction) => {
            let before = parts.remove(at);
            let share = before.share / 2;
            if share < SMALLEST {
                return refuse(Reason::NoRoom, "the pane is too small to split");
            }
            let half = Part {
                share: before.share - share,
                layout: before.layout,
            };
            let layout = Layout::Pane(new);
            parts.splice(at..at, in_order(direction, half, Part { share, layout }));
            Ok(())
        }
        _ => match parts.iter_mut().find(|part| has(&part.layout, old)) {
            Some(part) => split(&mut part.layout, old, direction, new),
            None => Ok(()),
        },
    }
}

type Rect = [f32; 4];

/// Where each pane is in its tab, as parts of 1: left, top, right, and bottom.
fn place_all(layout: &Layout, area: Rect, to: &mut Vec<(PaneId, Rect)>) {
    let (axis, parts) = match layout {
        Layout::Pane(pane) => return to.push((pane.id, area)),
        Layout::Split { axis, parts } => (*axis as usize, parts),
    };
    let size = area[axis + 2] - area[axis];
    let mut from = area[axis];
    for part in parts {
        let mut own = area;
        own[axis] = from;
        from += size * f32::from(part.share) / f32::from(WHOLE);
        own[axis + 2] = from;
        place_all(&part.layout, own, to);
    }
}

/// The pane on this side: of those that touch it there, the one beside most of it, and then the first. The window has the
/// same rule (`kea-app/src/layout.rs`).
fn neighbour(places: &[(PaneId, Rect)], from: PaneId, side: Direction) -> Option<PaneId> {
    let (_, here) = places.iter().find(|(id, _)| *id == from)?;
    let axis = axis_of(side) as usize;
    let across = 1 - axis;
    let beside = places.iter().filter_map(|(id, there)| {
        let [before, after] = in_order(side, here, there);
        let both = here[across + 2].min(there[across + 2]) - here[across].max(there[across]);
        let touches = (before[axis + 2] - after[axis]).abs() < 0.0001 && both > 0.0001;
        (*id != from && touches).then_some((*id, both))
    });
    let most = beside.reduce(|most, next| if next.1 > most.1 { next } else { most });
    most.map(|(id, _)| id)
}

/// How much of the tab the split has whose border is the nearest on that side of the pane.
fn around(layout: &Layout, pane: PaneId, side: Direction) -> Option<f32> {
    let Layout::Split { axis, parts } = layout else {
        return None;
    };
    let at = parts.iter().position(|part| has(&part.layout, pane))?;
    let is_along = *axis == axis_of(side);
    if let Some(inner) = around(&parts[at].layout, pane, side) {
        let own = f32::from(parts[at].share) / f32::from(WHOLE);
        return Some(if is_along { inner * own } else { inner });
    }
    let last = in_order(side, parts.len() - 1, 0)[0];
    (is_along && at != last).then_some(1.0)
}

/// Each part of a split gets space for the panes that it has along the axis of the split.
fn even(layout: &mut Layout) {
    fn count(layout: &Layout, along: Axis) -> usize {
        match layout {
            Layout::Pane(_) => 1,
            Layout::Split { axis, parts } => {
                let counts = parts.iter().map(|part| count(&part.layout, along));
                match *axis == along {
                    true => counts.sum(),
                    false => counts.max().unwrap_or(1),
                }
            }
        }
    }
    let Layout::Split { axis, parts } = layout else {
        return;
    };
    let counts: Vec<_> = parts
        .iter()
        .map(|part| count(&part.layout, *axis))
        .collect();
    let all: usize = counts.iter().sum();
    let mut left = WHOLE;
    for (part, count) in parts.iter_mut().zip(counts) {
        part.share = (usize::from(WHOLE) * count / all) as u16;
        left -= part.share;
        even(&mut part.layout);
    }
    parts[0].share += left;
}

/// Moves the nearest border on that side of the pane, and says by how much. The part behind the
/// border keeps [`SMALLEST`]. `None`: there is no border, only the edge of the tab.
fn resize(layout: &mut Layout, pane: PaneId, direction: Direction, by: u16) -> Option<u16> {
    let Layout::Split { axis, parts } = layout else {
        return None;
    };
    let at = parts.iter().position(|part| has(&part.layout, pane))?;
    if let Some(moved) = resize(&mut parts[at].layout, pane, direction, by) {
        return Some(moved);
    }
    if *axis != axis_of(direction) {
        return None;
    }
    let behind = match direction {
        Direction::Right | Direction::Down => at + 1,
        Direction::Left | Direction::Up => at.checked_sub(1)?,
    };
    let gives = parts.get_mut(behind)?;
    let moved = by.min(gives.share.saturating_sub(SMALLEST));
    gives.share -= moved;
    parts[at].share += moved;
    Some(moved)
}

/// The layout without a pane, whose space goes to the one before it, or else after it. `None`:
/// nothing is left.
fn without(layout: Layout, gone: PaneId) -> Option<Layout> {
    let (axis, parts) = match layout {
        Layout::Pane(pane) => return (pane.id != gone).then_some(Layout::Pane(pane)),
        Layout::Split { axis, parts } => (axis, parts),
    };
    let mut kept: Vec<Part> = Vec::new();
    let mut free = 0;
    for Part { share, layout } in parts {
        match (without(layout, gone), kept.last_mut()) {
            (Some(layout), _) => {
                let share = share + std::mem::take(&mut free);
                kept.push(Part { share, layout });
            }
            (None, Some(before)) => before.share += share,
            (None, None) => free = share,
        }
    }
    if kept.len() < 2 {
        return kept.pop().map(|part| part.layout);
    }
    Some(flat(axis, kept))
}

/// A split of parts that can have a split along the same axis: the parts of that one come up.
fn flat(axis: Axis, parts: Vec<Part>) -> Layout {
    let parts = parts.into_iter().flat_map(|part| match part.layout {
        Layout::Split { axis: inner, parts } if inner == axis => scaled(parts, part.share),
        layout => vec![Part { layout, ..part }],
    });
    let mut parts: Vec<Part> = parts.collect();
    // A very small split can have more parts than space: then the largest part gives some. Each
    // part gets its turn once, so this ends also when there is not enough for all.
    for at in 0..parts.len() {
        if parts[at].share > 0 {
            continue;
        }
        let largest = parts.iter_mut().max_by_key(|part| part.share);
        if let Some(largest) = largest.filter(|part| part.share > 1) {
            largest.share -= 1;
            parts[at].share = 1;
        }
    }
    Layout::Split { axis, parts }
}

/// The pane that gets the focus of one that left: the one next to it, in the part that got its space.
fn nearest(was: &Was) -> PaneId {
    let [first, last] = was.beside;
    match was.direction {
        Direction::Right | Direction::Down => last,
        Direction::Left | Direction::Up => first,
    }
}

/// A pane came back into this tab, and these hid after it.
fn came_back(later: &mut [HiddenPane], tab: TabId) {
    let places = later.iter_mut().filter_map(|hidden| hidden.was.as_mut());
    for was in places.filter(|was| was.tab == tab) {
        was.stale = true;
    }
}

/// Where a pane is in its tab. `None`: it is alone, and the tab goes with it.
fn place(tab: &Tab, pane: PaneId) -> Option<Was> {
    let mut layout = &tab.layout;
    loop {
        let Layout::Split { axis, parts } = layout else {
            return None;
        };
        let at = parts.iter().position(|part| has(&part.layout, pane))?;
        if let Layout::Split { .. } = parts[at].layout {
            layout = &parts[at].layout;
            continue;
        }
        // The one that gets its space: see `without`.
        let (beside, direction) = match (at.checked_sub(1), axis) {
            (Some(before), Axis::Row) => (before, Direction::Right),
            (Some(before), Axis::Column) => (before, Direction::Down),
            (None, Axis::Row) => (1, Direction::Left),
            (None, Axis::Column) => (1, Direction::Up),
        };
        let beside = parts.get(beside)?;
        let own = u32::from(parts[at].share);
        let both = own + u32::from(beside.share);
        let panes = panes(&beside.layout);
        return Some(Was {
            tab: tab.id,
            beside: [panes.first()?.id, panes.last()?.id],
            direction,
            share: ((own * u32::from(WHOLE) + both / 2) / both) as u16,
            stale: false,
        });
    }
}

/// The layout with a pane back where it was. When nothing is left of what was beside it, it goes
/// to the edge of the tab on the same side.
///
/// It gets its old share when that still means the same, and leaves no part too small. Or else it
/// gets an equal part of the split, from the parts that are larger than that.
fn put_back(layout: Layout, pane: Pane, was: &Was) -> Layout {
    let id = pane.id;
    if !was.stale && was.beside.iter().all(|beside| has(&layout, *beside)) {
        // It can come from a file that somebody changed.
        let share = was.share.clamp(1, WHOLE - 1);
        let mut back = put_beside(layout.clone(), pane.clone(), was, share);
        let parts = parts_with(&mut back, id);
        if parts.is_some_and(|parts| parts.iter().all(|part| part.share >= SMALLEST)) {
            return back;
        }
    }
    // First nearly nothing, so that the one beside it does not give more than the others.
    let mut back = put_beside(layout, pane, was, 1);
    if let Some(parts) = parts_with(&mut back, id) {
        give_equal(parts, id);
    }
    back
}

/// Gives a pane an equal part of its split. Each larger part gives by how much larger it is, so
/// none gets smaller than an equal part, and a small one stays as it is.
fn give_equal(parts: &mut [Part], pane: PaneId) {
    let whole: u32 = parts.iter().map(|part| u32::from(part.share)).sum();
    let equal = (whole / parts.len() as u32) as u16;
    let mut missing = 0;
    for part in parts.iter_mut().filter(|part| is_pane(&part.layout, pane)) {
        missing = u32::from(equal.saturating_sub(part.share));
        part.share += missing as u16;
    }
    let more = |part: &Part| u32::from(part.share.saturating_sub(equal));
    let mut rest: u32 = parts.iter().map(more).sum();
    for part in parts.iter_mut().filter(|part| part.share > equal) {
        let has = more(part);
        let gives = has * missing / rest;
        part.share -= gives as u16;
        missing -= gives;
        rest -= has;
    }
}

/// The layout with a pane on its old side of what was beside it, with this share of both.
fn put_beside(layout: Layout, pane: Pane, was: &Was, share: u16) -> Layout {
    let layout_of = |beside: Layout| {
        let beside = Part {
            share: WHOLE - share,
            layout: beside,
        };
        let layout = Layout::Pane(pane);
        let parts = in_order(was.direction, beside, Part { share, layout });
        flat(axis_of(was.direction), parts.into())
    };
    change_around(layout, &was.beside, layout_of)
}

/// The parts of the split that has this pane as one of them.
fn parts_with(layout: &mut Layout, pane: PaneId) -> Option<&mut Vec<Part>> {
    let Layout::Split { parts, .. } = layout else {
        return None;
    };
    let at = parts.iter().position(|part| has(&part.layout, pane))?;
    match is_pane(&parts[at].layout, pane) {
        true => Some(parts),
        false => parts_with(&mut parts[at].layout, pane),
    }
}

/// Changes the smallest part of a layout that has all of these panes that are still there. That
/// can be some parts of a split together, when a split of their own came up into it.
fn change_around(layout: Layout, ids: &[PaneId], change: impl FnOnce(Layout) -> Layout) -> Layout {
    let (axis, mut parts) = match layout {
        Layout::Pane(_) => return change(layout),
        Layout::Split { axis, parts } => (axis, parts),
    };
    let has_one = |part: &Part| ids.iter().any(|id| has(&part.layout, *id));
    let first = parts.iter().position(has_one).unwrap_or(0);
    let last = parts.iter().rposition(has_one).unwrap_or(parts.len() - 1);
    if first == last {
        let Part { share, layout } = parts.remove(first);
        let layout = change_around(layout, ids, change);
        parts.insert(first, Part { share, layout });
    } else if last - first + 1 == parts.len() {
        return change(Layout::Split { axis, parts });
    } else {
        let some: Vec<Part> = parts.drain(first..=last).collect();
        let share = some.iter().map(|part| part.share).sum();
        let parts_of_it = scaled(some, WHOLE);
        let layout = change(Layout::Split {
            axis,
            parts: parts_of_it,
        });
        parts.insert(first, Part { share, layout });
    }
    flat(axis, parts)
}

/// The parts of a split, which together get `whole`.
fn scaled(mut parts: Vec<Part>, whole: u16) -> Vec<Part> {
    let before: u32 = parts.iter().map(|part| u32::from(part.share)).sum();
    let mut left = whole;
    for part in &mut parts {
        let share = u32::from(part.share) * u32::from(whole) / before.max(1);
        part.share = share as u16;
        left -= part.share;
    }
    // What the rounding left goes to the smallest ones.
    for _ in 0..left {
        if let Some(smallest) = parts.iter_mut().min_by_key(|part| part.share) {
            smallest.share += 1;
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    fn pane(id: u64) -> Layout {
        Layout::Pane(Pane {
            id: PaneId(id),
            name: None,
            folder: Text::Utf8("/".to_owned()),
            content: Content::Empty,
        })
    }

    fn halves(axis: Axis, layouts: [Layout; 2]) -> Layout {
        let parts = layouts.map(|layout| Part {
            share: WHOLE / 2,
            layout,
        });
        let parts = parts.into();
        Layout::Split { axis, parts }
    }

    /// Nothing that a command can make hides on close yet, so this gives the answers itself.
    #[test]
    fn a_closed_tab_leaves_the_panes_that_hide() {
        let side = halves(Axis::Column, [pane(4), pane(5)]);
        let tab = |id, layout| Tab {
            id: TabId(id),
            name: None,
            layout,
            focus: None,
        };
        let mut model = Model {
            next_id: 8,
            projects: vec![Arc::new(Project {
                id: ProjectId(1),
                name: "shop".to_owned(),
                folders: Vec::new(),
                tabs: vec![tab(2, halves(Axis::Row, [pane(3), side])), tab(6, pane(7))],
                hidden: Vec::new(),
                comments: Vec::new(),
                worker: None,
                notes_folder: None,
                orchestrator: None,
                remote_control: None,
                stage: Stage::Active,
                owner: Owner::Here {},
                place: Default::default(),
            })],
            order: Vec::new(),
            top: Vec::new(),
            bottom: Vec::new(),
            folded: Vec::new(),
            workers: Vec::new(),
            statuses: Vec::new(),
            linked: BTreeMap::new(),
            person: Person::default(),
            before: BTreeMap::new(),
            questions: Vec::new(),
            notifications: Arc::default(),
            tasks: Arc::default(),
            footer: Vec::new(),
            views: Vec::new(),
            computers: Vec::new(),
            removed: Vec::new(),
        };
        let answers = [
            (PaneId(3), Closed::Hidden),
            (PaneId(4), Closed::Ended),
            (PaneId(5), Closed::Hidden),
        ];
        assert!(model.take_out(&answers).is_ok() && model.check().is_ok());
        let project = &model.projects[0];
        let hidden: Vec<_> = project
            .hidden
            .iter()
            .map(|hidden| hidden.pane.id.0)
            .collect();
        assert_eq!(hidden, [3, 5]);
        assert_eq!(project.tabs, [tab(6, pane(7))]);
    }

    /// A window that sees a lost program does not ask for its screen again.
    #[test]
    fn the_first_program_of_a_new_worker_is_not_lost_before_it_comes() {
        for (state, is_new, expected) in [
            (WorkerState::Connecting, true, Life::Starting),
            (WorkerState::Silent, true, Life::Lost),
            (WorkerState::Connecting, false, Life::Lost),
        ] {
            let mut model = Model {
                next_id: 1,
                projects: Vec::new(),
                order: Vec::new(),
                top: Vec::new(),
                bottom: Vec::new(),
                folded: Vec::new(),
                workers: Vec::new(),
                statuses: Vec::new(),
                linked: BTreeMap::new(),
                person: Person::default(),
                before: BTreeMap::new(),
                questions: Vec::new(),
                notifications: Arc::default(),
                tasks: Arc::default(),
                footer: Vec::new(),
                views: Vec::new(),
                computers: Vec::new(),
                removed: Vec::new(),
            };
            let shop = ProjectRef::Id(model.new_project("shop".to_owned(), Vec::new()));
            let runs = Runs::Program {
                command: Text::Utf8("sh".to_owned()),
                interactive: true,
                after: After::Nothing,
            };
            let folder = Text::Utf8("/".to_owned());
            let (_, pane) = model.new_tab(&shop, None, folder, Some(runs)).ok().unwrap();
            let id = WorkerId::try_from("0123abcd".to_owned()).ok().unwrap();
            let worker = model.worker_for(pane, id).ok().unwrap();
            model.worker_is(&worker, state);
            model.worker_has(&worker, 7, Vec::new(), is_new);
            let (_, _, life) = model.terminals(0)[0];
            assert_eq!(life, expected, "{state:?}, {is_new}");
        }
    }

    /// Such as when the computer goes off between the end of an agent and its shell: else the pane waits for ever.
    #[test]
    fn no_shell_is_awaited_from_a_worker_that_is_gone() {
        let mut model = Model {
            next_id: 1,
            projects: Vec::new(),
            order: Vec::new(),
            top: Vec::new(),
            bottom: Vec::new(),
            folded: Vec::new(),
            workers: Vec::new(),
            statuses: Vec::new(),
            linked: BTreeMap::new(),
            person: Person::default(),
            before: BTreeMap::new(),
            questions: Vec::new(),
            notifications: Arc::default(),
            tasks: Arc::default(),
            footer: Vec::new(),
            views: Vec::new(),
            computers: Vec::new(),
            removed: Vec::new(),
        };
        let shop = ProjectRef::Id(model.new_project("shop".to_owned(), Vec::new()));
        let runs = Runs::Program {
            command: Text::Utf8("claude".to_owned()),
            interactive: false,
            after: After::Shell,
        };
        let folder = Text::Utf8("/".to_owned());
        let (_, pane) = model.new_tab(&shop, None, folder, Some(runs)).ok().unwrap();
        let id = WorkerId::try_from("0123abcd".to_owned()).ok().unwrap();
        let worker = model.worker_for(pane, id).ok().unwrap();
        let (_, program, _) = model.terminals(0)[0];
        model.program_ended(&worker, program, Exit::Code(0));
        assert_eq!(model.wait_for_shell(&worker), [pane]);
        model.worker_gone(&worker);
        let (over, _) = model.over_in(pane).unwrap();
        assert_eq!(
            (over.state, over.after),
            (Life::Ended(Exit::Code(0)), After::Nothing)
        );
    }

    /// Such a tab must still be allowed, or its panes could not be closed.
    #[test]
    fn a_close_leaves_a_share_for_each_of_many_small_parts() {
        let parts = (1..=6000).map(|n| Part {
            share: if n == 1 { WHOLE - 5999 } else { 1 },
            layout: pane(10 + n),
        });
        let parts = parts.collect();
        let axis = Axis::Row;
        let side = halves(Axis::Column, [pane(10), Layout::Split { axis, parts }]);
        let layout = without(halves(Axis::Row, [pane(9), side]), PaneId(10)).unwrap();
        assert_eq!(panes(&layout).len(), 6001);
        assert!(check_layout(&layout, DEEPEST).is_ok());
    }

    /// No command gets there, because a tab has far fewer panes. It must end all the same: a loop
    /// here stops the whole server.
    #[test]
    fn a_close_ends_also_with_more_parts_than_space() {
        // Closing the first pane of a side brings its 6,000 parts up into the outer split.
        let side = |first: u64| {
            let parts = (1..=6000).map(|n| Part {
                share: 1,
                layout: pane(first + n),
            });
            let parts = parts.collect();
            let axis = Axis::Row;
            halves(Axis::Column, [pane(first), Layout::Split { axis, parts }])
        };
        let layout = halves(Axis::Row, [side(10_000), side(20_000)]);
        let (tell, done) = mpsc::channel();
        std::thread::spawn(move || {
            let layout = without(layout, PaneId(10_000)).unwrap();
            let layout = without(layout, PaneId(20_000)).unwrap();
            tell.send(panes(&layout).len())
        });
        let left = done.recv_timeout(Duration::from_secs(60));
        assert_eq!(left.expect("it never ends"), 12_000);
    }
}
