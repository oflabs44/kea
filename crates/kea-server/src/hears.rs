//! What a connection hears of. A window that knows this computer only from the account of the person hears nothing of
//! the local projects here: neither in what it is told, nor in what it asks for. One rule says it for all requests, and
//! refuses what it does not know, so a new command tells nothing by mistake. A caller with the level `message` gets no
//! such project in a list either, but it can still send to a pane that it knows. Like the levels, a guard against mistakes,
//! and no wall: see "It is no lock" in the protocol.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kea_protocol::client::{Ask, Kind, PaneName, PickSource};

use kea_protocol::hello::MachineId;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{PaneId, Project, ProjectId, QuestionId, TabId};
use kea_protocol::text::Text;
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::core::Core;
use crate::model::{Model, PaneRef, ProjectRef, Refusal, refuse};
use crate::plugin::view;
use crate::registry::{Argument, Object};

/// A disk that needs longer does not answer.
const ANSWERS: Duration = Duration::from_secs(1);

/// One that does not answer keeps its thread, so there are not more than these.
static PLACES: Semaphore = Semaphore::const_new(64);

tokio::task_local! {
    /// Of the connection that called the command which runs now.
    pub static HEARS: Hears;
}

#[derive(Clone, PartialEq, Eq)]
pub enum Hears {
    All,
    /// Only of what [`Project::is_shown_to`] this computer.
    Account(Option<MachineId>),
}

/// The folders of all projects, for paths that somebody asks for or gets in a list. None for who hears of all.
#[derive(Default)]
pub struct HeardFolders(Vec<Folder>);

struct Folder {
    path: PathBuf,
    project: ProjectId,
    is_heard_of: bool,
}

/// What a request of an account window names.
#[derive(Default)]
pub struct Named {
    projects: Vec<ProjectId>,
    files: Vec<(HeardFolders, PathBuf)>,
}

impl Named {
    /// Refuses a file that is only of hidden projects. The first part of the run of a command, so that a network drive
    /// that is gone stops only this command.
    pub async fn look_on_disk(&mut self) -> Result<(), Refusal> {
        let files = std::mem::take(&mut self.files);
        if files.is_empty() {
            return Ok(());
        }
        let looked = async {
            let place = PLACES.acquire().await;
            let look = move || {
                let _place = place;
                (files.iter()).any(|(folders, file)| folders.hide_on_disk(file))
            };
            spawn_blocking(look).await
        };
        match timeout(ANSWERS, looked).await {
            Ok(Ok(false)) => Ok(()),
            Ok(Ok(true)) => not_here(),
            Ok(Err(_)) => refuse(Reason::System, "looking at the file failed"),
            Err(_) => {
                let why = "a disk does not answer, so Kea cannot tell whether this file is of a local project";
                refuse(Reason::NoAnswer, why)
            }
        }
    }
}

impl HeardFolders {
    /// For the caller of the command that runs now.
    pub fn for_caller(model: &Model) -> HeardFolders {
        Hears::caller().folders(model)
    }

    /// The project with the nearest folder above a path decides. Two can have the same one.
    fn nearest(&self, path: &Path) -> impl Iterator<Item = &Folder> {
        let depth = |folder: &Folder| folder.path.components().count();
        let above = move |folder: &&Folder| path.starts_with(&folder.path);
        let nearest = self.0.iter().filter(above).map(depth).max();
        let all = self.0.iter().filter(above);
        all.filter(move |folder| Some(depth(folder)) == nearest)
    }

    /// Whether this path is only of projects that the caller does not hear of.
    pub fn hide(&self, path: &Path) -> bool {
        let mut nearest = self.nearest(path).peekable();
        nearest.peek().is_some() && nearest.all(|folder| !folder.is_heard_of)
    }

    /// The same, also when `..` or a link on the disk leads there. It reads the disk.
    pub fn hide_on_disk(&self, path: &Path) -> bool {
        if self.0.is_empty() {
            return false;
        }
        // Of one that is not there, as far as the disk has it: an editor would make it.
        let real = |path: &Path| {
            let found = path.ancestors().find_map(|up| {
                let rest = path.strip_prefix(up).ok()?;
                Some(up.canonicalize().ok()?.join(rest))
            });
            found.unwrap_or_else(|| path.to_owned())
        };
        let folders = self.0.iter().map(|folder| Folder {
            path: real(&folder.path),
            ..*folder
        });
        self.hide(path) || HeardFolders(folders.collect()).hide(&real(path))
    }

    /// Those that a list leaves out.
    pub fn hidden(&self) -> Vec<PathBuf> {
        let hidden = self.0.iter().filter(|folder| self.hide(&folder.path));
        hidden.map(|folder| folder.path.clone()).collect()
    }
}

impl Hears {
    pub fn caller() -> Hears {
        HEARS.try_with(Hears::clone).unwrap_or(Hears::All)
    }

    pub fn folders(&self, model: &Model) -> HeardFolders {
        if *self == Hears::All {
            return HeardFolders::default();
        }
        let all = model.projects.iter().flat_map(|project| {
            let folders = project.folders.iter().chain(&project.notes_folder);
            folders.map(|folder| Folder {
                path: PathBuf::from(OsString::from(folder.clone())),
                project: project.id,
                is_heard_of: self.of(project),
            })
        });
        HeardFolders(all.collect())
    }

    pub fn of(&self, project: &Project) -> bool {
        match self {
            Hears::All => true,
            Hears::Account(to) => project.is_shown_to(to.as_ref()),
        }
    }

    /// Whether the caller of this command does. What the server does by itself hears of all.
    pub fn caller_of(project: &Project) -> bool {
        HEARS.try_with(|hears| hears.of(project)).unwrap_or(true)
    }

    /// Lets `hide` take out what the caller of this command does not hear of. It gets the computer of the caller.
    pub fn caller_hides(hide: impl FnOnce(Option<&MachineId>)) {
        let _ = HEARS.try_with(|hears| match hears {
            Hears::All => {}
            Hears::Account(to) => hide(to.as_ref()),
        });
    }

    /// Whether what is open must end, because its pane is now in a project that is hidden.
    pub fn hides_pane(&self, core: &Core, pane: &PaneName) -> bool {
        *self != Hears::All
            && self
                .pane(core, pane.clone(), &mut Named::default())
                .is_err()
    }

    /// Whether it is a pane of a project that this one hears of. One that ended is none, so the two cannot be told apart.
    fn has_pane(&self, model: &Model, pane: u64) -> bool {
        let project = model.project_with(PaneId(pane));
        project.is_ok_and(|at| self.of(&model.projects[at]))
    }

    /// Whether the caller of this command may name this pane to a plugin.
    pub fn caller_has_pane(core: &Core, pane: u64) -> bool {
        let hears = Hears::caller();
        hears == Hears::All || core.look(|model| hears.has_pane(model, pane))
    }

    /// What a plugin says to the caller of this command, as JSON: without each object whose `pane` is of a project that
    /// the caller does not hear of. `None`: all of it can go out.
    pub fn caller_gets_less(core: &Core, json: &str) -> Option<String> {
        let hears = Hears::caller();
        if hears == Hears::All {
            return None;
        }
        // A text that is no JSON, such as a patch, names no pane.
        let mut value = serde_json::from_str(json).ok()?;
        core.look(|model| {
            leave_out(&mut value, &|pane| !hears.has_pane(model, pane)).then(|| value.to_string())
        })
    }

    /// The same for a picker. One whose question is gone goes on until the client closes it.
    pub fn hides_pick(&self, core: &Core, of: &(PickSource, Option<ProjectId>)) -> bool {
        let (source, project) = of;
        let pane = match source {
            PickSource::Question(id) => core.look(|model| model.pane_that_asks(*id)).ok(),
            PickSource::List(pane) | PickSource::ChangedAt(pane) => Some(*pane),
            _ => None,
        };
        pane.is_some_and(|pane| self.hides_pane(core, &PaneName::Id(pane)))
            || *self != Hears::All
                && project.is_some_and(|project| !self.has(core, project, &mut Named::default()))
    }

    /// Whether the connection may ask this. What is hidden is refused as what is not there. Gives what it names, for
    /// [`Named::look_on_disk`] and [`Hears::still`].
    pub fn allow(&self, core: &Core, ask: &Ask) -> Result<Named, Refusal> {
        let mut named = Named::default();
        if *self != Hears::All {
            // Also what says why it is refused.
            HEARS.sync_scope(self.clone(), || {
                self.allow_for_account(core, ask, &mut named)
            })?;
        }
        Ok(named)
    }

    /// Whether the answer of a command can still go out: none of what it named is hidden by now. Not [`Hears::allow`]
    /// again, because what a command named can be gone by its own doing.
    pub fn still(&self, core: &Core, named: &Named) -> Result<(), Refusal> {
        let is_hidden = |model: &Model| {
            let mut all = model.projects.iter();
            all.any(|project| named.projects.contains(&project.id) && !self.of(project))
        };
        match core.look(is_hidden) {
            true => refuse(Reason::NoSuchProject, "there is no such project"),
            false => Ok(()),
        }
    }

    fn allow_for_account(&self, core: &Core, ask: &Ask, named: &mut Named) -> Result<(), Refusal> {
        match ask {
            // They say nothing of a project, or go on with what this connection opened.
            Ask::SubscribeAccount { .. }
            | Ask::Caller(_)
            | Ask::ListCommands {}
            | Ask::DescribeCommand { .. }
            | Ask::Lend(_)
            | Ask::Join { .. }
            | Ask::Earlier { .. }
            | Ask::Image { .. }
            | Ask::SendDrop { .. }
            | Ask::Unknown => Ok(()),
            // `links::piece` looks at its file, on the disk.
            Ask::LinkPiece { .. } => Ok(()),
            Ask::GetState {} | Ask::Subscribe { .. } => not_here(),
            // The machines of the settings here, and each question tries to reach them.
            Ask::Connections { .. } | Ask::Peek { .. } | Ask::Connect { .. } => not_here(),
            Ask::Attach { pane, .. }
            | Ask::AttachEditor { pane, .. }
            | Ask::BeginDrop { pane, .. } => self.pane(core, pane.clone(), named),
            Ask::OpenPick {
                source, project, ..
            } => {
                match source {
                    PickSource::Question(id) => self.question(core, *id, named)?,
                    PickSource::List(pane) | PickSource::ChangedAt(pane) => {
                        self.pane(core, PaneName::Id(*pane), named)?
                    }
                    _ => {}
                }
                match project {
                    Some(project) => self.project(core, &ProjectRef::Id(*project), named),
                    None => Ok(()),
                }
            }
            Ask::CallCommand { command, args } => self.command(core, command, args, named),
        }
    }

    /// Each project, tab, pane, task, question, and notification that it names must be one to hear of, and a command
    /// that names none is only one of these.
    fn command(
        &self,
        core: &Core,
        command: &str,
        args: &Object,
        named: &mut Named,
    ) -> Result<(), Refusal> {
        let mut names_one = false;
        for field in core.describe(command)?.args {
            let Some(value) = args.get(&field.name).filter(|value| !value.is_null()) else {
                continue;
            };
            let kind = match field.kind {
                Kind::List(kind) => *kind,
                kind => kind,
            };
            let values = match value {
                Value::Array(values) => &values[..],
                one => std::slice::from_ref(one),
            };
            for value in values {
                names_one |= self.names(core, command, &field.name, &kind, value, named)?;
            }
        }
        let is_open = match command {
            // It leaves out what this connection does not hear of.
            "task.list" => true,
            // The names of folders on the disk, which a new project needs.
            "pick.folders" => true,
            // Their files are looked at in `names`.
            "pick.preview" | "pick.colours" | "project.open" => true,
            // Else it makes one that this window never shows.
            "project.new" => args.get("local") != Some(&Value::Bool(true)),
            // No project has one, and the person chose it.
            _ if view::is_of_an_account(command, args) => true,
            _ => false,
        };
        match names_one || is_open {
            true => Ok(()),
            false => not_here(),
        }
    }

    /// Whether this value names something of a project.
    fn names(
        &self,
        core: &Core,
        command: &str,
        field: &str,
        kind: &Kind,
        value: &Value,
        named: &mut Named,
    ) -> Result<bool, Refusal> {
        let group = command.split('.').next().unwrap_or_default();
        match (kind, group, field) {
            (Kind::Project, ..) => {
                if let Some(project) = ProjectRef::read(value.clone()) {
                    self.project(core, &project, named)?;
                }
            }
            (Kind::Tab, ..) => {
                if let Some(tab) = TabId::read(value.clone()) {
                    let is_hidden = |model: &Model| {
                        (model.project_of_tab(tab)).is_some_and(|at| !self.at(model, at, named))
                    };
                    if core.look(is_hidden) {
                        return refuse(Reason::NoSuchTab, "there is no such tab");
                    }
                }
            }
            (Kind::Pane, ..) => match value.as_str() {
                Some(name) => self.pane(core, PaneName::Text(name.to_owned()), named)?,
                None => {
                    if let Some(PaneRef::Id(id)) = PaneRef::read(value.clone()) {
                        self.pane(core, PaneName::Id(id), named)?;
                    }
                }
            },
            (Kind::Number, _, "task") | (Kind::Number, "task", "other") => {
                let project = core.look(|model| {
                    let saved = core.messages.read(model);
                    let task = saved
                        .tasks
                        .iter()
                        .find(|task| Some(task.id) == value.as_u64());
                    task.map(|task| task.project)
                });
                if project.is_some_and(|project| !self.has(core, project, named)) {
                    let why = format!("there is no task {value}");
                    return refuse(Reason::InvalidParams, why);
                }
            }
            (Kind::Number, "pick", "question") => {
                if let Some(id) = value.as_u64() {
                    self.question(core, QuestionId(id), named)?;
                }
            }
            (Kind::Number, "notify", "notification" | "notifications") => {
                let is_hidden = |model: &Model| {
                    let mut all = model.notifications.list.iter();
                    let one = all.find(|one| Some(one.id) == value.as_u64());
                    one.is_some_and(|one| {
                        let project = one
                            .project
                            .and_then(|id| model.position(&ProjectRef::Id(id)).ok());
                        !project.is_some_and(|at| self.at(model, at, named))
                    })
                };
                if core.look(is_hidden) {
                    let why = format!("there is no notification {value}");
                    return refuse(Reason::InvalidParams, why);
                }
            }
            (Kind::Path, "pick" | "project" | "editor", _) | (Kind::Path, "pane", "file")
                if !matches!(command, "pick.folders" | "project.new") =>
            {
                if let Some(path) = Text::read(value.clone()) {
                    self.path(core, path, named)?;
                }
                return Ok(false);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn at(&self, model: &Model, at: usize, named: &mut Named) -> bool {
        named.projects.push(model.projects[at].id);
        self.of(&model.projects[at])
    }

    fn has(&self, core: &Core, project: ProjectId, named: &mut Named) -> bool {
        self.project(core, &ProjectRef::Id(project), named).is_ok()
    }

    fn project(&self, core: &Core, project: &ProjectRef, named: &mut Named) -> Result<(), Refusal> {
        core.look(
            |model| match self.at(model, model.position(project)?, named) {
                true => Ok(()),
                false => refuse(Reason::NoSuchProject, "there is no such project"),
            },
        )
    }

    /// One that is not there is for the command to refuse: it can be in a list of what was there.
    fn pane(&self, core: &Core, pane: PaneName, named: &mut Named) -> Result<(), Refusal> {
        let id = match core.numbered(pane)? {
            PaneName::Id(id) => Some(id),
            // `7`, or `7@` and the worker.
            PaneName::Text(text) => {
                let number = text.split('@').next().unwrap_or_default();
                number.parse().ok().map(PaneId)
            }
        };
        let is_hidden = |model: &Model| {
            let project = id.and_then(|id| model.project_with(id).ok());
            project.is_some_and(|at| !self.at(model, at, named))
        };
        match core.look(is_hidden) {
            true => refuse(Reason::NoSuchPane, "there is no such pane"),
            false => Ok(()),
        }
    }

    fn question(&self, core: &Core, id: QuestionId, named: &mut Named) -> Result<(), Refusal> {
        let pane = core.look(|model| model.pane_that_asks(id))?;
        self.pane(core, PaneName::Id(pane), named)
    }

    /// [`Named::look_on_disk`] refuses one that is only of hidden projects.
    fn path(&self, core: &Core, path: Text, named: &mut Named) -> Result<(), Refusal> {
        let path = PathBuf::from(OsString::from(path));
        let folders = core.look(|model| self.folders(model));
        let heard_of = folders.nearest(&path).filter(|folder| folder.is_heard_of);
        (named.projects).extend(heard_of.map(|folder| folder.project));
        named.files.push((folders, path));
        Ok(())
    }
}

/// Takes out each object whose `pane` is one of these, with all that it says. Gives whether there was one.
fn leave_out(value: &mut Value, is_hidden: &impl Fn(u64) -> bool) -> bool {
    let hides = |value: &Value| {
        let pane = value.get("pane").and_then(Value::as_u64);
        pane.is_some_and(is_hidden)
    };
    if hides(value) {
        *value = Value::Null;
        return true;
    }
    let mut did = false;
    match value {
        Value::Array(all) => {
            let before = all.len();
            all.retain(|one| !hides(one));
            did |= all.len() < before;
            for one in all {
                did |= leave_out(one, is_hidden);
            }
        }
        Value::Object(all) => {
            for one in all.values_mut() {
                did |= leave_out(one, is_hidden);
            }
        }
        _ => {}
    }
    did
}

pub fn not_here<T>() -> Result<T, Refusal> {
    let why = "a window that knows this computer only from the account hears nothing of its local projects, so it \
               cannot ask this";
    refuse(Reason::NotAllowed, why)
}
