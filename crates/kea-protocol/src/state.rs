//! The model: what a server keeps and every client can read. `docs/architecture.md`, section 2,
//! says what each word means. The rules are in `kea-server`, which makes every change.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hello::MachineId;
use crate::text::Text;

/// IDs of one server never meet: a project, a tab, and a pane never have the same number, and a
/// number is never used again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TabId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PaneId(pub u64);

/// The whole state at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub machine: MachineId,
    #[serde(flatten)]
    pub position: Position,
    pub projects: Vec<Project>,
}

/// A moment in the life of a server. Two are only comparable within one `run`: a crash can lose
/// the last revisions, and their numbers then come again for something else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    /// Random for each start of the server. Only compare it.
    pub run: String,
    /// Each change raises it.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub folders: Vec<Text>,
    pub tabs: Vec<Tab>,
    /// Panes that no tab shows. What runs in them goes on.
    pub hidden: Vec<HiddenPane>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenPane {
    #[serde(flatten)]
    pub pane: Pane,
    /// Where it was, for the way back. Only a hint: all that it names can be gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<Was>,
}

/// The place that a pane left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Was {
    pub tab: TabId,
    /// The first and the last pane of the part that was beside it, and that got its space. The
    /// same one twice when that part was a single pane.
    pub beside: [PaneId; 2],
    /// On which side of them it was.
    pub direction: Direction,
    /// How much of the space of both was its own, in 1/10,000.
    pub share: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Right,
    Left,
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    pub name: Option<String>,
    pub layout: Layout,
}

/// How the panes of a tab share its space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Pane(Pane),
    /// At least two parts, and none is a split along the same axis.
    Split {
        axis: Axis,
        parts: Vec<Part>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// From left to right.
    Row,
    /// From top to bottom.
    Column,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// In 1/10,000 of the split. All of them together are the whole.
    pub share: u16,
    pub layout: Layout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pane {
    pub id: PaneId,
    pub folder: Text,
    pub content: Content,
}

/// What is in a pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    /// Nothing runs in it.
    Empty,
    /// From a newer server, as it came. A client shows the pane in its place, without what is in
    /// it. A server never has one.
    #[serde(untagged)]
    Unknown(Value),
}
