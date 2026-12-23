//! The state, and the one way to change it.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kea_protocol::client::{Called, Changed, Command};
use kea_protocol::hello::MachineId;
use kea_protocol::rpc::Reason;
use kea_protocol::state::{Position, Project, ProjectId, State};
use kea_protocol::text::Text;
use tokio::sync::watch;

use crate::commands;
use crate::file::{self, Loaded, MAX_STATE, Saver};
use crate::model::{HIGHEST, Model, Refusal, refuse};
use crate::registry::{Object, Registry};

/// What a command works on: a copy of the state, which becomes the state when it is done.
pub struct Draft {
    pub model: Model,
    /// The home folder of the server.
    pub home: Text,
}

pub struct Core {
    pub machine: MachineId,
    registry: Registry,
    home: Text,
    run: String,
    /// Never held over an `.await`.
    current: Mutex<Current>,
    revision: watch::Sender<u64>,
    saver: Saver,
}

struct Current {
    revision: u64,
    model: Model,
    /// The revision that changed each project last.
    changed: BTreeMap<ProjectId, u64>,
}

/// What a command did to the state.
enum Effect {
    Nothing,
    Changed,
}

impl Core {
    pub fn new(loaded: Loaded, folder: &Path, home: PathBuf) -> io::Result<Core> {
        let Loaded {
            machine,
            revision,
            model,
        } = loaded;
        Ok(Core {
            saver: Saver::start(folder, revision)?,
            machine,
            registry: commands::all(),
            home: home.into_os_string().into(),
            run: file::random()?,
            revision: watch::Sender::new(revision),
            current: Mutex::new(Current {
                revision,
                changed: model.projects.iter().map(|p| (p.id, revision)).collect(),
                model,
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
        self.registry.list()
    }

    pub fn describe(&self, command: &str) -> Result<&Command, Refusal> {
        self.registry.describe(command)
    }

    /// Runs a command, and waits until its change is on disk or cannot be written. One that changed
    /// nothing waits for nothing.
    pub async fn call(&self, command: &str, args: Object) -> Result<Called, Refusal> {
        let (revision, effect, result) = self.change(command, args)?;
        let mut progress = self.saver.progress.clone();
        let saved = match effect {
            Effect::Changed => match progress.wait_for(|p| p.tried >= revision).await {
                Ok(progress) => progress.saved >= revision,
                // The thread that writes is gone.
                Err(_) => false,
            },
            // The last write that ended, whoever it was for.
            Effect::Nothing => {
                let progress = progress.borrow();
                progress.saved >= progress.tried
            }
        };
        Ok(Called {
            revision,
            saved,
            result,
        })
    }

    /// The only place that changes the state.
    fn change(&self, command: &str, args: Object) -> Result<(u64, Effect, Object), Refusal> {
        let mut current = self.current();
        let mut draft = Draft {
            model: current.model.clone(),
            home: self.home.clone(),
        };
        let result = self.registry.run(command, &mut draft, args)?;
        let mut model = draft.model;
        if model.projects == current.model.projects {
            return Ok((current.revision, Effect::Nothing, result));
        }
        model.check()?;
        if current.revision >= HIGHEST {
            return refuse(Reason::NoRoom, "the server has no new revisions left");
        }
        let revision = current.revision + 1;
        let mut bytes = file::encode(&self.machine, revision, &model);
        if bytes.len() > MAX_STATE {
            // They are only hints, and hiding a pane must not be refused for one.
            model.forget_places();
            bytes = file::encode(&self.machine, revision, &model);
        }
        if bytes.len() > MAX_STATE {
            return refuse(Reason::NoRoom, "the server has too many projects and panes");
        }
        let changed = (model.projects.iter())
            .map(|new| {
                let old = current.model.projects.iter().find(|old| old.id == new.id);
                let same = old.is_some_and(|old| old == new);
                let before = current.changed.get(&new.id).filter(|_| same);
                (new.id, before.copied().unwrap_or(revision))
            })
            .collect();
        *current = Current {
            revision,
            model,
            changed,
        };
        // Under the lock, so that an older state never takes the place of a newer one.
        self.saver.save(revision, bytes);
        self.revision.send_replace(revision);
        Ok((revision, Effect::Changed, result))
    }

    pub fn state(&self) -> State {
        let current = self.current();
        State {
            machine: self.machine.clone(),
            position: self.position(current.revision),
            projects: copy(&current.model.projects),
        }
    }

    /// Wakes up with each new revision.
    pub fn revisions(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    /// What a client needs that saw `after` last. Everything, when it saw nothing of this run.
    pub fn since(&self, after: Option<&Position>) -> Changed {
        let current = self.current();
        let after = after.filter(|p| p.run == self.run && p.revision <= current.revision);
        let is_new = |project: &&Arc<Project>| match after {
            None => true,
            Some(after) => current.changed.get(&project.id) > Some(&after.revision),
        };
        let projects = &current.model.projects;
        Changed {
            position: self.position(current.revision),
            projects: projects.iter().map(|project| project.id).collect(),
            changed: copy(projects.iter().filter(is_new)),
        }
    }
}

fn copy<'a>(projects: impl IntoIterator<Item = &'a Arc<Project>>) -> Vec<Project> {
    projects.into_iter().map(|p| (**p).clone()).collect()
}
