//! The commands of the server itself.

use kea_protocol::rpc::Reason;
use kea_protocol::state::{PaneId, Project, ProjectId, TabId};
use kea_protocol::text::Text;

use crate::core::Draft;
use crate::model::{Closed, Direction, ProjectRef, Refusal, refuse};
use crate::registry::{Registry, choices, fields};

pub fn all() -> Registry {
    let mut all = Registry::default();
    all.add("project.new", "Make a project", project_new);
    all.add("project.list", "Show every project", project_list);
    all.add(
        "project.show",
        "Show a project with its tabs and panes",
        project_show,
    );
    all.add("project.rename", "Rename a project", project_rename);
    all.add(
        "project.remove",
        "Remove a project that has no panes. Its folders stay on the disk",
        project_remove,
    );
    all.add("tab.new", "Open a tab with one pane", tab_new);
    all.add("pane.split", "Open a pane beside another one", pane_split);
    all.add(
        "pane.close",
        "Close a pane. It ends when nothing runs in it. A tab goes with its last pane",
        pane_close,
    );
    all
}

choices! {
    Direction { Right = "right", Left = "left", Up = "up", Down = "down" }
    Closed { Ended = "ended" }
}

fields! {
    struct Nothing {}

    struct ProjectNew {
        /// Its name. No other project has it, and it is not only digits
        name: String,
        /// Its first folder
        folder: Option<Text>,
    }

    struct NewProject {
        /// The new project
        project: ProjectId,
    }

    struct Projects {
        /// Every project, in order
        projects: Vec<Project>,
    }

    struct ProjectShow {
        /// The project
        project: ProjectRef,
    }

    struct ShownProject {
        /// The project, with everything in it
        project: Project,
    }

    struct ProjectRename {
        /// The project
        project: ProjectRef,
        /// Its new name
        name: String,
    }

    struct ProjectRemove {
        /// The project
        project: ProjectRef,
    }

    struct TabNew {
        /// The project of the tab
        project: ProjectRef,
        /// The name of the tab
        name: Option<String>,
        /// The folder of its pane. Without it: the first folder of the project, or else the home folder of the server
        folder: Option<Text>,
    }

    struct NewTab {
        /// The new tab
        tab: TabId,
        /// The pane in it
        pane: PaneId,
    }

    struct PaneSplit {
        /// The pane that gives half of its space
        pane: PaneId,
        /// Where the new pane goes
        direction: Direction,
        /// The folder of the new pane. Without it: the one of the pane that is split
        folder: Option<Text>,
    }

    struct NewPane {
        /// The new pane
        pane: PaneId,
    }

    struct PaneClose {
        /// The pane
        pane: PaneId,
    }

    struct ClosedPane {
        /// What became of the pane
        closed: Closed,
    }
}

fn project_new(draft: &mut Draft, args: ProjectNew) -> Result<NewProject, Refusal> {
    let folders = args.folder.into_iter().collect();
    let project = draft.model.new_project(args.name, folders);
    Ok(NewProject { project })
}

fn project_list(draft: &mut Draft, _: Nothing) -> Result<Projects, Refusal> {
    let projects = (draft.model.projects.iter())
        .map(|p| (**p).clone())
        .collect();
    Ok(Projects { projects })
}

fn project_show(draft: &mut Draft, args: ProjectShow) -> Result<ShownProject, Refusal> {
    let at = draft.model.position(&args.project)?;
    let project = (*draft.model.projects[at]).clone();
    Ok(ShownProject { project })
}

fn project_rename(draft: &mut Draft, args: ProjectRename) -> Result<Nothing, Refusal> {
    draft.model.project(&args.project)?.name = args.name;
    Ok(Nothing {})
}

fn project_remove(draft: &mut Draft, args: ProjectRemove) -> Result<Nothing, Refusal> {
    let at = draft.model.position(&args.project)?;
    let project = &draft.model.projects[at];
    if !project.tabs.is_empty() || !project.hidden.is_empty() {
        return refuse(Reason::NotEmpty, "the project still has panes");
    }
    draft.model.projects.remove(at);
    Ok(Nothing {})
}

fn tab_new(draft: &mut Draft, args: TabNew) -> Result<NewTab, Refusal> {
    let folder = match args.folder {
        Some(folder) => folder,
        None => {
            let project = draft.model.project(&args.project)?;
            (project.folders.first().cloned()).unwrap_or_else(|| draft.home.clone())
        }
    };
    let (tab, pane) = draft.model.new_tab(&args.project, args.name, folder)?;
    Ok(NewTab { tab, pane })
}

fn pane_split(draft: &mut Draft, args: PaneSplit) -> Result<NewPane, Refusal> {
    let pane = (draft.model).split(args.pane, args.direction, args.folder)?;
    Ok(NewPane { pane })
}

fn pane_close(draft: &mut Draft, args: PaneClose) -> Result<ClosedPane, Refusal> {
    let closed = draft.model.close(args.pane)?;
    Ok(ClosedPane { closed })
}
