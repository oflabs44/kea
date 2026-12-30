//! The state of a server as a client keeps it.

use kea_protocol::client::Changed;
use kea_protocol::state::{
    Computer, FooterWord, Notification, PaneStatus, PluginView, Position, Project, ProjectKey,
    Question, Seen, Task, Worker,
};

use crate::Error;

/// Two changes as one, by the rule in `docs/protocol.md`, "Events": it says what is, and not each
/// step. It is never larger than the state.
pub fn join(before: Changed, after: Changed) -> Changed {
    let Changed {
        position,
        projects,
        order,
        top,
        bottom,
        folded,
        mut changed,
        workers,
        statuses,
        seen,
        questions,
        notifications,
        tasks,
        footer,
        views,
        computers,
    } = after;
    for old in before.changed {
        if projects.contains(&old.id) && changed.iter().all(|new| new.id != old.id) {
            changed.push(old);
        }
    }
    Changed {
        position,
        projects,
        order,
        top,
        bottom,
        folded,
        changed,
        workers,
        statuses,
        seen,
        questions,
        notifications: notifications.or(before.notifications),
        tasks: tasks.or(before.tasks),
        footer,
        views,
        computers,
    }
}

/// A copy of the projects, workers, and statuses of a server, which each [`Changed`] brings up to
/// date. The rule is in `docs/protocol.md`, "Events".
#[derive(Default)]
pub struct StateCopy {
    position: Option<Position>,
    projects: Vec<Project>,
    order: Vec<ProjectKey>,
    top: Vec<ProjectKey>,
    bottom: Vec<ProjectKey>,
    folded: Vec<ProjectKey>,
    workers: Vec<Worker>,
    statuses: Vec<PaneStatus>,
    seen: Option<Seen>,
    questions: Vec<Question>,
    notifications: Vec<Notification>,
    tasks: Vec<Task>,
    footer: Vec<FooterWord>,
    views: Vec<PluginView>,
    computers: Vec<Computer>,
}

impl StateCopy {
    /// Give it to [`crate::Connection::subscribe`] to get what is newer. `None`: nothing came yet.
    pub fn position(&self) -> Option<&Position> {
        self.position.as_ref()
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    /// The order of the sidebar.
    pub fn order(&self) -> &[ProjectKey] {
        &self.order
    }

    /// The projects that are fixed to its top.
    pub fn top(&self) -> &[ProjectKey] {
        &self.top
    }

    /// The projects at the bottom of it.
    pub fn bottom(&self) -> &[ProjectKey] {
        &self.bottom
    }

    /// Those that the person folded.
    pub fn folded(&self) -> &[ProjectKey] {
        &self.folded
    }

    pub fn workers(&self) -> &[Worker] {
        &self.workers
    }

    pub fn statuses(&self) -> &[PaneStatus] {
        &self.statuses
    }

    /// The editor that agents see.
    pub fn seen(&self) -> Option<&Seen> {
        self.seen.as_ref()
    }

    /// Those that wait for the person.
    pub fn questions(&self) -> &[Question] {
        &self.questions
    }

    /// The oldest first.
    pub fn notifications(&self) -> &[Notification] {
        &self.notifications
    }

    /// The oldest first, without their long texts.
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// What plugins say in the footer.
    pub fn footer(&self) -> &[FooterWord] {
        &self.footer
    }

    /// What the plugins that run can show in a pane.
    pub fn views(&self) -> &[PluginView] {
        &self.views
    }

    /// The other computers of the account.
    pub fn computers(&self) -> &[Computer] {
        &self.computers
    }

    /// An error leaves the copy as it was. Then only everything again helps.
    pub fn apply(&mut self, changed: Changed) -> Result<(), Error> {
        let Changed {
            position,
            projects,
            order,
            top,
            bottom,
            folded,
            changed,
            workers,
            statuses,
            seen,
            questions,
            notifications,
            tasks,
            footer,
            views,
            computers,
        } = changed;
        // The new ones come first, so they win.
        let find = |id| changed.iter().chain(&self.projects).find(|p| p.id == id);
        let projects: Option<Vec<_>> = projects.into_iter().map(|id| find(id).cloned()).collect();
        let Some(projects) = projects else {
            let why = "it names a project that it did not send";
            return Err(Error::Lost(why.to_owned()));
        };
        self.position = Some(position);
        self.projects = projects;
        self.order = order;
        self.top = top;
        self.bottom = bottom;
        self.folded = folded;
        self.workers = workers;
        self.statuses = statuses;
        self.seen = seen.map(|seen| *seen);
        self.questions = questions;
        self.footer = footer;
        self.views = views;
        self.computers = computers;
        if let Some(notifications) = notifications {
            self.notifications = notifications;
        }
        if let Some(tasks) = tasks {
            self.tasks = tasks;
        }
        Ok(())
    }
}
