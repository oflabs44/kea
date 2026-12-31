//! What the server knows of the person at the window: which editors they are in, and what is selected there.
//! Only which panes these are is saved, so that agents see the same editor after a restart.
//!
//! The rule is from Kea v1 (`src/editor_state.rs`): the last editor pane with a file is the one that agents
//! see, also while a terminal has the keys. An editor that somebody opens or goes to is the last one, also when
//! a command does it.

use std::collections::BTreeMap;

use kea_protocol::state::{PaneId, Seen, Selection, Spot};
use kea_protocol::text::Text;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    /// The editor panes that somebody opened or went to. The last one is at the end.
    went_to: Vec<PaneId>,
    /// The agent that had the keys last.
    talked_to: Option<PaneId>,
    /// What each editor pane shows, as its Neovim said it last. The next server hears it from there again.
    #[serde(skip)]
    shown: BTreeMap<PaneId, Shown>,
}

/// What a window of Neovim shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// `None`: something else than a file.
    pub file: Option<Text>,
    /// A page of the help. Its pane has the name, but nobody works on it, so an agent does not see it.
    pub is_help: bool,
    /// Which file of a review it is, for the header.
    pub review: Option<String>,
    pub cursor: Option<Spot>,
    pub selection: Option<Selection>,
}

impl Person {
    /// Whether what is saved of both is the same.
    pub fn is_saved_as(&self, other: &Person) -> bool {
        self.went_to == other.went_to && self.talked_to == other.talked_to
    }

    pub fn is_in(&self, pane: PaneId) -> bool {
        self.went_to.last() == Some(&pane)
    }

    /// To how many other editor panes somebody went after this one. One that nobody went to comes after all.
    pub fn turns_since(&self, pane: PaneId) -> usize {
        let mut panes = self.went_to.iter().rev();
        panes.position(|other| *other == pane).unwrap_or(usize::MAX)
    }

    pub fn goes_to(&mut self, pane: PaneId) {
        self.went_to.retain(|before| *before != pane);
        self.went_to.push(pane);
    }

    pub fn talked_to(&self) -> Option<PaneId> {
        self.talked_to
    }

    pub fn talks_to(&mut self, agent: PaneId) {
        self.talked_to = Some(agent);
    }

    pub fn has(&mut self, pane: PaneId, shown: Shown) {
        self.shown.insert(pane, shown);
    }

    pub fn keep_only(&mut self, is_there: impl Fn(PaneId) -> bool) {
        self.went_to.retain(|pane| is_there(*pane));
        self.shown.retain(|pane, _| is_there(*pane));
    }

    /// The files of the editor panes, the last one that somebody went to first.
    pub fn files(&self) -> impl Iterator<Item = &Text> {
        let panes = self.went_to.iter().rev();
        let shown = panes.filter_map(|pane| self.shown.get(pane));
        let own = shown.filter(|shown| !shown.is_help);
        own.filter_map(|shown| shown.file.as_ref())
    }

    /// The editor that agents see, without its folder. `can_see`: the pane is in a tab, and its Neovim runs.
    pub fn sees(&self, can_see: impl Fn(PaneId) -> bool) -> Option<Seen> {
        // The others after them, the newest first: an older Kea did not save where somebody went.
        let panes = self.went_to.iter().rev().chain(self.shown.keys().rev());
        panes.filter(|pane| can_see(**pane)).find_map(|pane| {
            let Shown {
                file,
                cursor,
                selection,
                ..
            } = self.shown.get(pane).filter(|shown| !shown.is_help)?;
            Some(Seen {
                pane: *pane,
                file: file.clone()?,
                folder: None,
                cursor: *cursor,
                selection: *selection,
            })
        })
    }
}
