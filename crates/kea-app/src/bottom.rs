//! The projects that the person fixed to the bottom of the sidebar, and where each one stands now. As long as an agent
//! of it works, it stands with the others, at the end of the list. The server keeps only that they are fixed: what
//! agents do on all computers, and where the person is, this window knows.

use kea_client::{ProgramStatus, ProjectId, ProjectKey};

use crate::machine::{Machine, On};
use crate::sidebar::{Block, Standing, blocks};
use crate::team::{Teams, panes};

/// So long no agent of it works before it goes back, in seconds: between two turns it stays up.
pub const REST: f64 = 60.0;

#[derive(Default)]
pub struct Bottom {
    /// The one there that is open: only while the person is in it.
    pub open: Option<On<ProjectId>>,
    all: Vec<(ProjectKey, Is)>,
    /// This window has heard of its server.
    is_known: bool,
    /// The person put one back since the last look.
    was_put: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Is {
    Down,
    /// The person put it at the bottom while an agent of it worked. It stays there until that rests.
    Put,
    Up,
    /// Still up, but no agent of it works, and the person is elsewhere.
    GoesBack {
        until: f64,
    },
}

impl Is {
    fn is_up(self) -> bool {
        match self {
            Is::Up | Is::GoesBack { .. } => true,
            Is::Down | Is::Put => false,
        }
    }
}

impl Bottom {
    fn is_up(&self, project: &ProjectKey) -> bool {
        let mut all = self.all.iter();
        all.any(|(key, is)| key == project && is.is_up())
    }

    /// The person puts it back, whatever it does.
    pub fn put(&mut self, project: &ProjectKey) {
        self.was_put |= self.is_up(project);
        // It is as new there.
        self.all.retain(|(key, _)| key != project);
    }

    /// Gives whether one stands somewhere else now, and when to look again. `front`: the project of the shown tab.
    /// `is_held`: no row moves by itself, as the person is at them.
    pub fn look(
        &mut self,
        machines: &[Machine],
        front: Option<&ProjectKey>,
        is_held: bool,
        now: f64,
    ) -> (bool, Option<f64>) {
        let mut moved = std::mem::take(&mut self.was_put);
        let Some(own) = machines.first().and_then(|own| own.server.last()) else {
            return (moved, None);
        };
        let is_new_window = !std::mem::replace(&mut self.is_known, true);
        self.all.retain(|(key, _)| own.bottom.contains(key));
        if own.bottom.is_empty() {
            return (moved, None);
        }
        let teams = Teams::new(machines);
        let blocks = blocks(machines);
        let works = |block: &Block| {
            let mut all = (block.members.iter()).flat_map(|(at, _, one)| panes(*at, one));
            all.any(|agent| teams.status(agent.id()) == Some(ProgramStatus::Working))
        };
        let mut next: Option<f64> = None;
        for key in &own.bottom {
            let block = blocks
                .iter()
                .find(|block| block.key().as_ref() == Some(key));
            let works = block.is_some_and(works);
            let at = self.all.iter().position(|(one, _)| one == key);
            let at = at.unwrap_or_else(|| {
                let is = match works && !is_new_window {
                    true => Is::Put,
                    false => Is::Down,
                };
                self.all.push((key.clone(), is));
                self.all.len() - 1
            });
            let is = &mut self.all[at].1;
            let after = match *is {
                Is::Down if works && !is_held => Is::Up,
                Is::Put if !works => Is::Down,
                Is::Up | Is::GoesBack { .. } if works || front == Some(key) => Is::Up,
                Is::Up => Is::GoesBack { until: now + REST },
                Is::GoesBack { until } if until <= now && !is_held => Is::Down,
                stays => stays,
            };
            moved |= is.is_up() != after.is_up();
            *is = after;
            if let Is::GoesBack { until } = after
                && until > now
            {
                next = Some(next.map_or(until, |next| next.min(until)));
            }
        }
        (moved, next)
    }

    /// Where a block stands that is fixed to the bottom.
    pub fn stands(&self, block: &Block) -> Standing {
        match block.key().is_some_and(|key| self.is_up(&key)) {
            true => Standing::Up,
            false => Standing::Bottom,
        }
    }
}
