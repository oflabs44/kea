//! What the editors said last, also after its card went away: the list "Notifications", and the sign for it in the footer.

use std::collections::VecDeque;

use kea_client::{PaneId, ProgramId};
use kea_nvim::talk::{Level, Note, Notes};

use crate::machine::On;

/// So many are in the list.
const MOST: usize = 50;

/// What the person had of a note. A card shows it (`Shown`) until its time is over or another tab comes (`Away`), and
/// then the list does (`Seen`). Who opens the card reads all of it, so that is `Seen` too. An offer is `Shown` again
/// with its pane, until the person takes it or closes it (`Closed`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Shown,
    Away,
    Seen,
    Closed,
}

pub struct Notice {
    pub pane: On<PaneId>,
    /// The Neovim that said it.
    pub program: ProgramId,
    pub note: Note,
    /// In seconds since 1970.
    pub came: u64,
    state: State,
}

/// The newest at the end.
#[derive(Default)]
pub struct Notices(VecDeque<Notice>);

impl Notices {
    /// These are all that a pane has now.
    pub fn take(&mut self, pane: On<PaneId>, program: ProgramId, notes: &Notes, time: u64) {
        for note in notes.0.iter().filter(|note| note.level > Level::Progress) {
            // After a restart of the server, the numbers begin again.
            let known = self.0.iter_mut().find(|one| {
                (one.pane.machine, one.program) == (pane.machine, program)
                    && (one.note.number, &one.note.says) == (note.number, &note.says)
            });
            let Some(one) = known else {
                self.0.push_back(Notice {
                    pane,
                    program,
                    note: note.clone(),
                    came: time,
                    state: State::Shown,
                });
                continue;
            };
            // The pane that had it can be gone.
            one.pane = pane;
            if one.note.times != note.times {
                (one.note.times, one.came, one.state) = (note.times, time, State::Shown);
            } else if note.offer.is_some() && one.state != State::Closed {
                one.state = State::Shown;
            }
        }
        // The server takes an offer back when it has no sense any more.
        self.0.retain(|one| {
            let is_there = || notes.0.iter().any(|note| note.number == one.note.number);
            (one.pane, one.program) != (pane, program) || one.note.offer.is_none() || is_there()
        });
        let over = self.0.len().saturating_sub(MOST);
        self.0.drain(..over);
    }

    /// `shows`: whether the card of this pane has the note with this number now.
    pub fn look(&mut self, shows: impl Fn(On<PaneId>, u64) -> bool) {
        for one in &mut self.0 {
            if one.state == State::Shown && !shows(one.pane, one.note.number) {
                one.state = State::Away;
            }
        }
    }

    /// The person opened the list.
    pub fn listed(&mut self) {
        let away = self.0.iter_mut().filter(|one| one.state == State::Away);
        away.for_each(|one| one.state = State::Seen);
    }

    /// The person reads the note with this number, or all of this pane. An offer stays there.
    pub fn read(&mut self, pane: On<PaneId>, number: Option<u64>) {
        let own = self.0.iter_mut().filter(|one| one.pane == pane);
        let read = own.filter(|one| number.is_none_or(|number| number == one.note.number));
        let read = read.filter(|one| one.note.offer.is_none());
        read.for_each(|one| one.state = State::Seen);
    }

    /// The person closed the note with this number, or took its offer.
    pub fn close(&mut self, pane: On<PaneId>, number: u64) {
        let own = self.0.iter_mut().filter(|one| one.pane == pane);
        let closed = own.filter(|one| one.note.number == number);
        closed.for_each(|one| one.state = State::Closed);
    }

    /// The numbers of the closed ones of a pane.
    pub fn closed(&self, pane: On<PaneId>, program: ProgramId) -> Vec<u64> {
        let own = (self.0.iter()).filter(|one| (one.pane, one.program) == (pane, program));
        let closed = own.filter(|one| one.state == State::Closed);
        closed.map(|one| one.note.number).collect()
    }

    /// The newest first.
    pub fn all(&self) -> impl Iterator<Item = &Notice> {
        self.0.iter().rev()
    }
}

impl Notice {
    /// It went away before anybody saw it, and it is more than plain words such as "Saved".
    pub fn is_missed(&self) -> bool {
        let matters = self.note.offer.is_some() || self.note.level >= Level::Warning;
        self.state == State::Away && matters
    }
}
