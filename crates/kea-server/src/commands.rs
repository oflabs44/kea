//! The commands of the server itself.

use std::ffi::OsString;
use std::path::PathBuf;

use kea_protocol::rpc::Reason;
use kea_protocol::state::{Direction, PaneId, Project, ProjectId, TabId};
use kea_protocol::text::Text;

use crate::core::Draft;
use crate::model::{Closed, Percent, ProjectRef, Refusal, refuse};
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
    all.add("folder.add", "Add a folder to a project", folder_add);
    all.add(
        "folder.remove",
        "Take a folder out of a project. It stays on the disk, and panes in it stay open",
        folder_remove,
    );
    all.add("tab.new", "Open a tab with one pane", tab_new);
    all.add("tab.rename", "Rename a tab", tab_rename);
    all.add(
        "tab.close",
        "Close a tab. Panes where nothing runs end, and the others are hidden and go on",
        tab_close,
    );
    all.add("pane.split", "Open a pane beside another one", pane_split);
    all.add(
        "pane.close",
        "Close a pane. It ends when nothing runs in it, or else it is hidden and goes on. \
         A tab goes with its last pane",
        pane_close,
    );
    all.add(
        "pane.hide",
        "Take a pane out of its tab. What runs in it goes on. A tab goes with its last pane",
        pane_hide,
    );
    all.add(
        "pane.show",
        "Bring a hidden pane back to where it was, or beside another pane",
        pane_show,
    );
    all.add(
        "pane.end",
        "End a pane and what runs in it, also a hidden one. A tab goes with its last pane",
        pane_end,
    );
    all.add(
        "pane.resize",
        "Make a pane larger on one side. To make it smaller, enlarge the one beside it",
        pane_resize,
    );
    all
}

choices! {
    Direction { Right = "right", Left = "left", Up = "up", Down = "down" }
    Closed { Ended = "ended", Hidden = "hidden" }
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

    struct FolderAdd {
        /// The project
        project: ProjectRef,
        /// The folder. The server does not check that it exists
        folder: Text,
    }

    struct FolderRemove {
        /// The project
        project: ProjectRef,
        /// The folder
        folder: Text,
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

    struct TabRename {
        /// The tab
        tab: TabId,
        /// Its new name. Other tabs can have the same
        name: String,
    }

    struct TabClose {
        /// The tab
        tab: TabId,
    }

    struct ClosedTab {
        /// The panes that ended
        ended: Vec<PaneId>,
        /// The panes that are hidden now, because something runs in them
        hidden: Vec<PaneId>,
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

    struct PaneHide {
        /// The pane
        pane: PaneId,
    }

    struct PaneShow {
        /// The hidden pane
        pane: PaneId,
        /// A pane of the same project, which gives half of its space. Without it: where the pane was, or a new tab when that tab is gone
        beside: Option<PaneId>,
        /// On which side of `beside`. Without it: right
        direction: Option<Direction>,
    }

    struct ShownPane {
        /// The tab that the pane is in now
        tab: TabId,
    }

    struct PaneEnd {
        /// The pane
        pane: PaneId,
    }

    struct PaneResize {
        /// The pane
        pane: PaneId,
        /// The side where it grows. The nearest border there moves
        direction: Direction,
        /// How far, in percent of the split that the border is in, such as 5 or 2.5. It stops when 1 percent is left behind the border
        by: Percent,
    }

    struct Resized {
        /// How far the border moved, in percent. Less than `by` when it stopped early
        moved: Percent,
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
        return refuse(
            Reason::NotEmpty,
            "the project still has panes, in tabs or hidden",
        );
    }
    draft.model.projects.remove(at);
    Ok(Nothing {})
}

fn folder_add(draft: &mut Draft, args: FolderAdd) -> Result<Nothing, Refusal> {
    let project = draft.model.project(&args.project)?;
    project.folders.push(args.folder);
    Ok(Nothing {})
}

fn folder_remove(draft: &mut Draft, args: FolderRemove) -> Result<Nothing, Refusal> {
    let project = draft.model.project(&args.project)?;
    // As paths, so that a `/` at the end makes no difference.
    let path = |folder: &Text| PathBuf::from(OsString::from(folder.clone()));
    let wanted = path(&args.folder);
    let Some(at) = project.folders.iter().position(|f| path(f) == wanted) else {
        return refuse(
            Reason::InvalidParams,
            "the project does not have this folder",
        );
    };
    project.folders.remove(at);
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

fn tab_rename(draft: &mut Draft, args: TabRename) -> Result<Nothing, Refusal> {
    draft.model.tab(args.tab)?.name = Some(args.name);
    Ok(Nothing {})
}

fn tab_close(draft: &mut Draft, args: TabClose) -> Result<ClosedTab, Refusal> {
    let closed = draft.model.close_tab(args.tab)?;
    let (ended, hidden): (Vec<_>, Vec<_>) =
        (closed.into_iter()).partition(|(_, closed)| *closed == Closed::Ended);
    let ids = |panes: Vec<(PaneId, Closed)>| panes.into_iter().map(|(id, _)| id).collect();
    Ok(ClosedTab {
        ended: ids(ended),
        hidden: ids(hidden),
    })
}

fn pane_split(draft: &mut Draft, args: PaneSplit) -> Result<NewPane, Refusal> {
    let pane = (draft.model).split(args.pane, args.direction, args.folder)?;
    Ok(NewPane { pane })
}

fn pane_close(draft: &mut Draft, args: PaneClose) -> Result<ClosedPane, Refusal> {
    let closed = draft.model.close(args.pane)?;
    Ok(ClosedPane { closed })
}

fn pane_hide(draft: &mut Draft, args: PaneHide) -> Result<Nothing, Refusal> {
    draft.model.hide(args.pane)?;
    Ok(Nothing {})
}

fn pane_show(draft: &mut Draft, args: PaneShow) -> Result<ShownPane, Refusal> {
    let beside = match (args.beside, args.direction) {
        (Some(beside), direction) => Some((beside, direction.unwrap_or(Direction::Right))),
        (None, None) => None,
        (None, Some(_)) => {
            return refuse(Reason::InvalidParams, "`direction` needs `beside`");
        }
    };
    let tab = draft.model.show(args.pane, beside)?;
    Ok(ShownPane { tab })
}

fn pane_end(draft: &mut Draft, args: PaneEnd) -> Result<Nothing, Refusal> {
    draft.model.end(args.pane)?;
    Ok(Nothing {})
}

fn pane_resize(draft: &mut Draft, args: PaneResize) -> Result<Resized, Refusal> {
    let moved = (draft.model).resize(args.pane, args.direction, args.by)?;
    Ok(Resized { moved })
}
