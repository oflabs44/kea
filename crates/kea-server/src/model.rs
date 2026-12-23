//! The projects with their tabs and panes, and the rules for them.
//!
//! A command changes a copy. [`Model::check`] then says if the copy may become the state, and it
//! also checks what was on disk. So a rule is in one place, and a refused command changes nothing.

use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kea_protocol::rpc::Reason;
use kea_protocol::state::{
    Axis, Content, Layout, Pane, PaneId, Part, Project, ProjectId, Tab, TabId,
};
use kea_protocol::text::Text;

/// The whole of a split.
const WHOLE: u16 = 10_000;
/// The smallest part that a new split makes: 1 percent.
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

/// Why a command is not done.
#[derive(Debug)]
pub struct Refusal {
    pub reason: Reason,
    pub why: String,
}

pub fn refuse<T>(reason: Reason, why: impl Into<String>) -> Result<T, Refusal> {
    let why = why.into();
    Err(Refusal { reason, why })
}

/// Which project a command means.
pub enum ProjectRef {
    Id(ProjectId),
    Name(String),
}

/// Where a new pane goes, seen from the one that is split.
#[derive(Clone, Copy)]
pub enum Direction {
    Right,
    Left,
    Up,
    Down,
}

impl Direction {
    fn axis(self) -> Axis {
        match self {
            Direction::Right | Direction::Left => Axis::Row,
            Direction::Up | Direction::Down => Axis::Column,
        }
    }

    /// The two in the order of the split.
    fn order<T>(self, old: T, new: T) -> [T; 2] {
        match self {
            Direction::Right | Direction::Down => [old, new],
            Direction::Left | Direction::Up => [new, old],
        }
    }
}

/// Cheap to copy, because only the projects that change are copied whole.
#[derive(Clone)]
pub struct Model {
    /// Above every ID that was ever used.
    pub next_id: u64,
    pub projects: Vec<Arc<Project>>,
}

impl Model {
    fn id(&mut self) -> u64 {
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
        self.projects.push(Arc::new(Project {
            id,
            name,
            folders,
            tabs: Vec::new(),
            hidden: Vec::new(),
        }));
        id
    }

    fn new_pane(&mut self, folder: Text) -> Pane {
        Pane {
            id: PaneId(self.id()),
            folder,
            content: Content::Empty,
        }
    }

    pub fn new_tab(
        &mut self,
        project: &ProjectRef,
        name: Option<String>,
        folder: Text,
    ) -> Result<(TabId, PaneId), Refusal> {
        let at = self.position(project)?;
        let id = TabId(self.id());
        let pane = self.new_pane(folder);
        let pane_id = pane.id;
        let layout = Layout::Pane(pane);
        Arc::make_mut(&mut self.projects[at])
            .tabs
            .push(Tab { id, name, layout });
        Ok((id, pane_id))
    }

    /// The pane, and the places of its project and of its tab.
    fn find(&self, pane: PaneId) -> Result<(usize, usize, &Pane), Refusal> {
        for (at, project) in self.projects.iter().enumerate() {
            for (tab_at, tab) in project.tabs.iter().enumerate() {
                if let Some(pane) = panes(&tab.layout).into_iter().find(|p| p.id == pane) {
                    return Ok((at, tab_at, pane));
                }
            }
        }
        refuse(Reason::NoSuchPane, "no tab shows a pane with this ID")
    }

    /// `folder`: the one of the pane that is split when `None`.
    pub fn split(
        &mut self,
        pane: PaneId,
        direction: Direction,
        folder: Option<Text>,
    ) -> Result<PaneId, Refusal> {
        let (at, tab_at, old) = self.find(pane)?;
        let folder = folder.unwrap_or_else(|| old.folder.clone());
        let new = self.new_pane(folder);
        let id = new.id;
        let layout = &mut Arc::make_mut(&mut self.projects[at]).tabs[tab_at].layout;
        split(layout, pane, direction, new)?;
        Ok(id)
    }

    /// Closes a pane by the rule for what is in it.
    pub fn close(&mut self, pane: PaneId) -> Result<Closed, Refusal> {
        let (at, tab_at, old) = self.find(pane)?;
        let closed = match old.content {
            Content::Empty => Closed::Ended,
            Content::Unknown(_) => return unknown_content(),
        };
        let tabs = &mut Arc::make_mut(&mut self.projects[at]).tabs;
        let tab = tabs.remove(tab_at);
        // A tab goes with its last pane.
        if let Some(layout) = without(tab.layout, pane) {
            tabs.insert(tab_at, Tab { layout, ..tab });
        }
        Ok(closed)
    }

    /// All rules for the state.
    pub fn check(&self) -> Result<(), Refusal> {
        if self.next_id > HIGHEST {
            return refuse(Reason::NoRoom, "the server has no new IDs left");
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut is_new = |id: u64| id < self.next_id && ids.insert(id);
        for project in &self.projects {
            check_name(&project.name)?;
            if project.name.bytes().all(|b| b.is_ascii_digit()) {
                return refuse(
                    Reason::InvalidParams,
                    "a project's name cannot be only digits, because that is an ID",
                );
            }
            if !names.insert(&project.name) {
                return refuse(Reason::NameTaken, "another project has this name");
            }
            let mut folders = HashSet::new();
            for folder in &project.folders {
                check_folder(folder)?;
                if !folders.insert(PathBuf::from(std::ffi::OsString::from(folder.clone()))) {
                    return refuse(Reason::InvalidParams, "the project has this folder twice");
                }
            }
            let mut fine = is_new(project.id.0);
            for tab in &project.tabs {
                if let Some(name) = &tab.name {
                    check_name(name)?;
                }
                check_layout(&tab.layout, DEEPEST)?;
                if panes(&tab.layout).len() > MOST_PANES {
                    return refuse(Reason::NoRoom, "a tab has at most 256 panes");
                }
                fine &= is_new(tab.id.0);
            }
            let shown = project.tabs.iter().flat_map(|tab| panes(&tab.layout));
            for pane in shown.chain(&project.hidden) {
                check_folder(&pane.folder)?;
                if let Content::Unknown(_) = pane.content {
                    return unknown_content();
                }
                fine &= is_new(pane.id.0);
            }
            if !fine {
                return refuse(Reason::System, "an ID is there twice, or was never given");
            }
        }
        Ok(())
    }
}

/// What closing a pane did.
#[derive(Clone, Copy)]
pub enum Closed {
    /// The pane is gone.
    Ended,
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

/// Puts `new` beside the pane `old`, which gives it half of its space.
fn split(layout: &mut Layout, old: PaneId, direction: Direction, new: Pane) -> Result<(), Refusal> {
    let is_old = |layout: &Layout| matches!(layout, Layout::Pane(pane) if pane.id == old);
    if is_old(layout) {
        let part = |layout| Part {
            share: WHOLE / 2,
            layout,
        };
        let axis = direction.axis();
        // Only to take the pane out: the next line replaces it.
        let nothing = Layout::Split {
            axis,
            parts: Vec::new(),
        };
        let before = std::mem::replace(layout, nothing);
        let parts = direction
            .order(part(before), part(Layout::Pane(new)))
            .into();
        *layout = Layout::Split { axis, parts };
        return Ok(());
    }
    let Layout::Split { axis, parts } = layout else {
        return Ok(());
    };
    let beside = parts.iter().position(|part| is_old(&part.layout));
    match beside {
        Some(at) if *axis == direction.axis() => {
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
            parts.splice(at..at, direction.order(half, Part { share, layout }));
            Ok(())
        }
        _ => {
            let has = |part: &&mut Part| panes(&part.layout).iter().any(|pane| pane.id == old);
            match parts.iter_mut().find(has) {
                Some(part) => split(&mut part.layout, old, direction, new),
                None => Ok(()),
            }
        }
    }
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
    // A part that lost its own split can now have one along this axis: its parts come up.
    let parts = kept.into_iter().flat_map(|part| match part.layout {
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
    Some(Layout::Split { axis, parts })
}

/// The parts of a split, which together get `whole` in place of [`WHOLE`].
fn scaled(mut parts: Vec<Part>, whole: u16) -> Vec<Part> {
    let mut left = whole;
    for part in &mut parts {
        let share = u32::from(part.share) * u32::from(whole) / u32::from(WHOLE);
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
