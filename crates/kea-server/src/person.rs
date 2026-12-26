//! What the server knows of the person at the window: which editors had their keys, and what is selected
//! there. Only which panes had the keys is saved, so that agents see the same editor after a restart.
//!
//! The rule is from Kea v1 (`src/editor_state.rs`): the last editor pane with a file is the one that agents
//! see, also while a terminal has the keys.

use std::collections::BTreeMap;

use kea_protocol::state::{PaneId, Seen, Selection, Spot};
use kea_protocol::text::Text;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    /// The editor panes that had the keys. The last one is at the end.
    typed_in: Vec<PaneId>,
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
    pub cursor: Option<Spot>,
    pub selection: Option<Selection>,
}

impl Person {
    /// Whether what is saved of both is the same.
    pub fn is_saved_as(&self, other: &Person) -> bool {
        self.typed_in == other.typed_in && self.talked_to == other.talked_to
    }

    pub fn is_in(&self, pane: PaneId) -> bool {
        self.typed_in.last() == Some(&pane)
    }

    /// How many other editor panes had the keys after this one. One that never had them comes after all.
    pub fn turns_since(&self, pane: PaneId) -> usize {
        let mut panes = self.typed_in.iter().rev();
        panes.position(|other| *other == pane).unwrap_or(usize::MAX)
    }

    pub fn types_in(&mut self, pane: PaneId) {
        self.typed_in.retain(|before| *before != pane);
        self.typed_in.push(pane);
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
        self.typed_in.retain(|pane| is_there(*pane));
        self.shown.retain(|pane, _| is_there(*pane));
    }

    /// The files of the editor panes, the last one that had the keys first.
    pub fn files(&self) -> impl Iterator<Item = &Text> {
        let panes = self.typed_in.iter().rev();
        panes.filter_map(|pane| self.shown.get(pane)?.file.as_ref())
    }

    /// The editor that agents see, without its folder. `can_see`: the pane is in a tab, and its Neovim runs.
    pub fn sees(&self, can_see: impl Fn(PaneId) -> bool) -> Option<Seen> {
        let panes = self.typed_in.iter().rev().filter(|pane| can_see(**pane));
        panes.into_iter().find_map(|pane| {
            let Shown {
                file,
                cursor,
                selection,
            } = self.shown.get(pane)?;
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
